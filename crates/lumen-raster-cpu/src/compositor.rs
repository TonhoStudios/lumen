#![forbid(unsafe_code)]

//! Deterministic tile-based dirty-region compositor implementing [`PaintBackend`].
//!
//! Tiles are anchored to the page, not to the viewport: a tile covers the same part of the
//! page whatever the scroll offset ([`DisplayList::page_origin`]), and its hash describes
//! what it holds in page coordinates. When a frame only scrolls, the tiles whose content did
//! not change are copied to their new place in the viewport and only the newly exposed ones,
//! and those whose content moved relative to the page (such as fixed elements), are
//! painted again.

use lumen_display::{Affine, Color, DisplayItem, DisplayList, Framebuffer, PaintBackend, Rect};
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};

mod layers;

use crate::raster::{paint_items_region, validate_display_list_limits};
use layers::Layers;

/// Edge length in pixels for each compositor tile (`64x64`).
pub const TILE_SIZE: u32 = 64;

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;
/// Maximum number of explicit damage rectangles tracked before collapsing to full damage.
const MAX_PENDING_DAMAGE_RECTS: usize = 64;

/// Per-frame compositor statistics tracking cached vs re-rasterized tiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CompositorStats {
    pub total_tiles: usize,
    pub dirty_tiles: usize,
    pub cached_tiles: usize,
}

/// The tiles a frame covers: the page tiles from `first` (in tile units) on, `cols` by
/// `rows`, seen from the viewport at `origin`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct TileGrid {
    origin: (i32, i32),
    first: (i64, i64),
    cols: usize,
    rows: usize,
}

impl TileGrid {
    fn of(list: &DisplayList) -> Self {
        let tile = i64::from(TILE_SIZE);
        let (ox, oy) = (i64::from(list.page_origin.0), i64::from(list.page_origin.1));
        let first = (ox.div_euclid(tile), oy.div_euclid(tile));
        let span = |origin: i64, first: i64, len: u32| -> usize {
            if len == 0 {
                return 0;
            }
            let last = (origin + i64::from(len) - 1).div_euclid(tile);
            usize::try_from(last - first + 1).unwrap_or(0)
        };
        Self {
            origin: list.page_origin,
            first,
            cols: span(ox, first.0, list.width),
            rows: span(oy, first.1, list.height),
        }
    }

    fn len(&self) -> usize {
        self.cols.saturating_mul(self.rows)
    }

    /// How far the first column and row start before the viewport's left and top edges.
    fn offset(&self) -> (u32, u32) {
        let tile = i64::from(TILE_SIZE);
        let off = |origin: i32, first: i64| -> u32 {
            u32::try_from(i64::from(origin) - first * tile).unwrap_or(0)
        };
        (
            off(self.origin.0, self.first.0),
            off(self.origin.1, self.first.1),
        )
    }

    /// The viewport pixels of tile `(col, row)`, clipped to a `width` by `height` viewport.
    fn viewport_rect(
        &self,
        col: usize,
        row: usize,
        width: u32,
        height: u32,
    ) -> (u32, u32, u32, u32) {
        let (off_x, off_y) = self.offset();
        let span = |index: usize, off: u32, len: u32| -> (u32, u32) {
            let start = (index as i64) * i64::from(TILE_SIZE) - i64::from(off);
            let end = start + i64::from(TILE_SIZE);
            let clamp = |v: i64| u32::try_from(v.clamp(0, i64::from(len))).unwrap_or(0);
            (clamp(start), clamp(end))
        };
        let (x0, x1) = span(col, off_x, width);
        let (y0, y1) = span(row, off_y, height);
        (x0, y0, x1, y1)
    }

    /// The index in `self` of the page tile at `(col, row)` of `other`.
    fn index_of(&self, other: &Self, col: usize, row: usize) -> Option<usize> {
        let kx = other.first.0 + col as i64 - self.first.0;
        let ky = other.first.1 + row as i64 - self.first.1;
        let col = usize::try_from(kx).ok().filter(|&c| c < self.cols)?;
        let row = usize::try_from(ky).ok().filter(|&r| r < self.rows)?;
        Some(row * self.cols + col)
    }
}

/// Retained tile compositor implementing [`PaintBackend`] with deterministic dirty-tile detection.
#[derive(Debug, Clone, Default)]
pub struct TileCompositor {
    cached_fb: Option<Framebuffer>,
    grid: TileGrid,
    tile_hashes: Vec<u64>,
    last_stats: CompositorStats,
    pending_damage: Vec<Rect>,
    full_damage: bool,
}

impl TileCompositor {
    /// Creates a new empty tile compositor with no retained framebuffer.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns statistics recorded during the most recent `paint` call.
    #[must_use]
    pub const fn last_stats(&self) -> CompositorStats {
        self.last_stats
    }

    /// Records an explicit dirty region in framebuffer coordinates.
    ///
    /// Empty or non-finite rectangles are ignored. If more than
    /// `MAX_PENDING_DAMAGE_RECTS` rectangles accumulate before the next paint,
    /// tracking collapses to a full-frame damage marker.
    pub fn mark_dirty_rect(&mut self, rect: Rect) {
        if self.full_damage {
            return;
        }
        if !rect.x.is_finite()
            || !rect.y.is_finite()
            || !rect.width.is_finite()
            || !rect.height.is_finite()
            || rect.width <= 0.0
            || rect.height <= 0.0
        {
            return;
        }
        if self.pending_damage.len() >= MAX_PENDING_DAMAGE_RECTS {
            self.pending_damage.clear();
            self.full_damage = true;
            return;
        }
        self.pending_damage.push(rect);
    }

    /// Marks the entire framebuffer dirty for the next paint without discarding
    /// the retained allocation.
    pub fn mark_all_dirty(&mut self) {
        self.pending_damage.clear();
        self.full_damage = true;
    }

    /// Returns explicit damage rectangles queued for the next paint.
    #[must_use]
    pub fn pending_damage(&self) -> &[Rect] {
        &self.pending_damage
    }

    /// Returns `true` when explicit damage is queued for the next paint.
    #[must_use]
    pub fn has_pending_damage(&self) -> bool {
        self.full_damage || !self.pending_damage.is_empty()
    }

    /// Clears cached tile hashes and retained pixels so the next frame paints cleanly from scratch.
    pub fn invalidate_all(&mut self) {
        self.cached_fb = None;
        self.grid = TileGrid::default();
        self.tile_hashes.clear();
        self.last_stats = CompositorStats::default();
        self.pending_damage.clear();
        self.full_damage = false;
    }
}

impl PaintBackend for TileCompositor {
    fn paint(
        &mut self,
        list: &DisplayList,
        limits: &ResourceLimits,
    ) -> Result<Framebuffer, LumenError> {
        validate_display_list_limits(list, limits)?;
        if let Err(violation) = limits.validate_framebuffer_dimensions(list.width, list.height) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::RasterCpu,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }

        let grid = TileGrid::of(list);
        let total_tiles = grid.len();
        if let Err(violation) = check_limit(
            LimitKind::CompositorTiles,
            total_tiles,
            limits.max_compositor_tiles,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::RasterCpu,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }

        // Content fixed to the viewport is drawn over the page each frame; the tiles hold
        // the page without it, so the page under it keeps its tiles while it scrolls.
        let layers = Layers::of(list);
        let new_hashes = compute_tile_hashes(list, &layers, &grid, limits)?;
        let pending_damage = std::mem::take(&mut self.pending_damage);
        let full_damage = std::mem::take(&mut self.full_damage);

        let can_reuse = !full_damage
            && self.tile_hashes.len() == self.grid.len()
            && self
                .cached_fb
                .as_ref()
                .is_some_and(|fb| fb.width == list.width && fb.height == list.height);

        if !can_reuse {
            let mut fb = Framebuffer::new_rgba8(list.width, list.height, list.background, limits)?;
            paint_page_region(
                &mut fb,
                list,
                &layers,
                limits,
                (0, 0, list.width, list.height),
            )?;
            self.grid = grid;
            self.tile_hashes = new_hashes;
            self.last_stats = CompositorStats {
                total_tiles,
                dirty_tiles: total_tiles,
                cached_tiles: 0,
            };
            return self.keep_and_draw_fixed(fb, list, &layers, limits);
        }

        let mut dirty = vec![false; total_tiles];
        let full = (0, 0, list.width, list.height);
        for rect in &pending_damage {
            let bounds = rect_bounds_clipped(*rect, full);
            mark_tiles(&mut dirty, &grid, bounds);
        }
        for row in 0..grid.rows {
            for col in 0..grid.cols {
                let idx = row * grid.cols + col;
                let same = self
                    .grid
                    .index_of(&grid, col, row)
                    .is_some_and(|old| self.tile_hashes[old] == new_hashes[idx]);
                dirty[idx] |= !same;
            }
        }

        let old_fb = self
            .cached_fb
            .take()
            .expect("cached_fb verified present above");
        // A frame at the same origin keeps the clean tiles where they are; a scrolled one
        // copies them from where they were.
        let mut fb = if grid.origin == self.grid.origin {
            old_fb
        } else {
            let mut fb = Framebuffer::new_rgba8(list.width, list.height, list.background, limits)?;
            let shift = (
                i64::from(grid.origin.0) - i64::from(self.grid.origin.0),
                i64::from(grid.origin.1) - i64::from(self.grid.origin.1),
            );
            for row in 0..grid.rows {
                for col in 0..grid.cols {
                    let idx = row * grid.cols + col;
                    if !dirty[idx] {
                        let rect = grid.viewport_rect(col, row, list.width, list.height);
                        dirty[idx] = !copy_region(&old_fb, &mut fb, rect, shift);
                    }
                }
            }
            fb
        };

        let mut dirty_tiles = 0usize;
        for row in 0..grid.rows {
            let mut col = 0usize;
            while col < grid.cols {
                if !dirty[row * grid.cols + col] {
                    col += 1;
                    continue;
                }
                let run_start = col;
                while col < grid.cols && dirty[row * grid.cols + col] {
                    dirty_tiles += 1;
                    col += 1;
                }
                let (x0, y0, _, y1) = grid.viewport_rect(run_start, row, list.width, list.height);
                let (_, _, x1, _) = grid.viewport_rect(col - 1, row, list.width, list.height);
                if x0 >= x1 || y0 >= y1 {
                    continue;
                }
                clear_fb_region(&mut fb, list.background, (x0, y0, x1, y1));
                if let Err(err) =
                    paint_page_region(&mut fb, list, &layers, limits, (x0, y0, x1, y1))
                {
                    self.tile_hashes.clear();
                    return Err(err);
                }
            }
        }

        let cached_tiles = total_tiles.saturating_sub(dirty_tiles);
        self.grid = grid;
        self.tile_hashes = new_hashes;
        self.last_stats = CompositorStats {
            total_tiles,
            dirty_tiles,
            cached_tiles,
        };
        self.keep_and_draw_fixed(fb, list, &layers, limits)
    }
}

impl TileCompositor {
    /// Keeps `page`, the pixels of the page without its fixed content, for the next frame,
    /// and returns the frame: `page` with the fixed content of `layers` drawn over it.
    fn keep_and_draw_fixed(
        &mut self,
        page: Framebuffer,
        list: &DisplayList,
        layers: &Layers,
        limits: &ResourceLimits,
    ) -> Result<Framebuffer, LumenError> {
        if layers.fixed.is_empty() {
            self.cached_fb = Some(page.clone());
            return Ok(page);
        }
        let mut frame = page.clone();
        self.cached_fb = Some(page);
        for range in &layers.fixed {
            paint_items_region(
                &mut frame,
                list,
                range.clone(),
                limits,
                (0, 0, list.width, list.height),
            )?;
        }
        Ok(frame)
    }
}

/// Paints the page items of `layers` inside `region`.
fn paint_page_region(
    fb: &mut Framebuffer,
    list: &DisplayList,
    layers: &Layers,
    limits: &ResourceLimits,
    region: (u32, u32, u32, u32),
) -> Result<(), LumenError> {
    // Each range starts and ends outside every group, so it paints on its own as it would
    // in the whole list.
    for range in &layers.page {
        paint_items_region(fb, list, range.clone(), limits, region)?;
    }
    Ok(())
}

/// Copies the viewport region `rect` of `dst` from `src`, where the same content sat
/// `shift` pixels further along (the page moved by `shift` between the frames).
/// Returns `false`, copying nothing, when the source is not all inside `src`.
fn copy_region(
    src: &Framebuffer,
    dst: &mut Framebuffer,
    rect: (u32, u32, u32, u32),
    shift: (i64, i64),
) -> bool {
    let (x0, y0, x1, y1) = rect;
    if x0 >= x1 || y0 >= y1 {
        return true;
    }
    let sx0 = i64::from(x0) + shift.0;
    let sx1 = i64::from(x1) + shift.0;
    let sy0 = i64::from(y0) + shift.1;
    let sy1 = i64::from(y1) + shift.1;
    // Equal tile hashes mean the tile was as visible before, so the source is inside `src`;
    // check anyway rather than trust it.
    if sx0 < 0 || sy0 < 0 || sx1 > i64::from(src.width) || sy1 > i64::from(src.height) {
        return false;
    }
    let span = ((x1 - x0) as usize) * 4;
    for (dy, sy) in (y0..y1).zip(sy0..sy1) {
        let d = (dy as usize * dst.width as usize + x0 as usize) * 4;
        let s = (sy as usize * src.width as usize + sx0 as usize) * 4;
        dst.pixels[d..d + span].copy_from_slice(&src.pixels[s..s + span]);
    }
    true
}

fn clear_fb_region(fb: &mut Framebuffer, fill: Color, region: (u32, u32, u32, u32)) {
    let (x0, y0, x1, y1) = region;
    let width_usize = fb.width as usize;
    let span_bytes = ((x1 - x0) as usize) * 4;
    if fill.r == fill.g && fill.g == fill.b && fill.b == fill.a {
        for py in y0..y1 {
            let start = (py as usize * width_usize + x0 as usize) * 4;
            fb.pixels[start..start + span_bytes].fill(fill.r);
        }
    } else {
        for py in y0..y1 {
            let start = (py as usize * width_usize + x0 as usize) * 4;
            for chunk in fb.pixels[start..start + span_bytes].as_chunks_mut::<4>().0 {
                chunk[0] = fill.r;
                chunk[1] = fill.g;
                chunk[2] = fill.b;
                chunk[3] = fill.a;
            }
        }
    }
}

/// The hash of each tile of `grid`, from the page items of `layers`: the tiles hold the page
/// without the content drawn over it.
fn compute_tile_hashes(
    list: &DisplayList,
    layers: &Layers,
    grid: &TileGrid,
    limits: &ResourceLimits,
) -> Result<Vec<u64>, LumenError> {
    let mut seed = FNV_OFFSET;
    seed = hash_u32(seed, list.width);
    seed = hash_u32(seed, list.height);
    seed = hash_color(seed, list.background);
    // Each tile also hashes the part of it that is visible, in page coordinates: a tile cut
    // by the viewport's edge holds only that part, and is not reused where more of it shows.
    let (ox, oy) = (i64::from(list.page_origin.0), i64::from(list.page_origin.1));
    let mut hashes = Vec::with_capacity(grid.len());
    for row in 0..grid.rows {
        for col in 0..grid.cols {
            let (x0, y0, x1, y1) = grid.viewport_rect(col, row, list.width, list.height);
            let mut h = seed;
            for v in [
                i64::from(x0) + ox,
                i64::from(y0) + oy,
                i64::from(x1) + ox,
                i64::from(y1) + oy,
            ] {
                h = hash_bytes(h, &v.to_le_bytes());
            }
            hashes.push(h);
        }
    }
    if hashes.is_empty() {
        return Ok(hashes);
    }
    // Items hash their page position, so content that only scrolled keeps its hashes.
    let page = Shift {
        x: list.page_origin.0 as f32,
        y: list.page_origin.1 as f32,
    };

    let mut clip_stack: Vec<ClipRegionEntry> = Vec::new();
    let mut opacity_stack: Vec<f32> = Vec::new();
    // Each with those around it; `None` for one that draws nothing.
    let mut transforms: Vec<Option<Affine>> = Vec::new();
    let full = (0, 0, list.width, list.height);

    for item in layers.page_items(list) {
        let clip_bounds = clip_stack.last().map_or(full, |(_, _, bounds, _)| *bounds);
        let cur_opacity = opacity_stack.last().copied().unwrap_or(1.0);
        let place = match transforms.last() {
            None => Place::Page,
            Some(Some(matrix)) => Place::Through(*matrix),
            Some(None) => Place::Nowhere,
        };

        match item {
            DisplayItem::PushTransform { matrix } => {
                let matrix = match place {
                    Place::Page => Some(*matrix),
                    Place::Through(outer) => Some(outer.then_inner(*matrix)),
                    Place::Nowhere => None,
                };
                transforms.push(matrix.filter(|matrix| matrix.inverse().is_some()));
            }
            DisplayItem::PopTransform => {
                let _ = transforms.pop();
            }
            DisplayItem::PushClip { rect, radii } => {
                if check_limit(
                    LimitKind::ClipStackDepth,
                    clip_stack.len().saturating_add(1),
                    limits.max_clip_stack_depth,
                )
                .is_ok()
                {
                    let bounds = place.bounds(*rect, clip_bounds);
                    clip_stack.push((*rect, *radii, bounds, place));
                }
            }
            DisplayItem::PopClip => {
                let _ = clip_stack.pop();
            }
            DisplayItem::PushOpacity { opacity } => {
                let clamped = if opacity.is_finite() {
                    opacity.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                opacity_stack.push(cur_opacity * clamped);
            }
            DisplayItem::PopOpacity => {
                let _ = opacity_stack.pop();
            }
            DisplayItem::FillRect { rect, color, radii } => {
                let bounds = place.bounds(*rect, clip_bounds);
                if bounds.0 < bounds.2 && bounds.1 < bounds.3 {
                    let mut item_hash =
                        hash_clip_opacity_tag(FNV_OFFSET, 1, &clip_stack, cur_opacity, page);
                    item_hash = page.hash_placed(item_hash, *rect, place);
                    item_hash = hash_color(item_hash, *color);
                    item_hash = hash_radii(item_hash, *radii);
                    stamp_tiles(&mut hashes, grid, bounds, item_hash);
                }
            }
            DisplayItem::StrokeBorder {
                rect,
                widths,
                color,
                radii,
            } => {
                let bounds = place.bounds(*rect, clip_bounds);
                if bounds.0 < bounds.2 && bounds.1 < bounds.3 {
                    let mut item_hash =
                        hash_clip_opacity_tag(FNV_OFFSET, 2, &clip_stack, cur_opacity, page);
                    item_hash = page.hash_placed(item_hash, *rect, place);
                    item_hash = hash_f32(item_hash, widths.top);
                    item_hash = hash_f32(item_hash, widths.right);
                    item_hash = hash_f32(item_hash, widths.bottom);
                    item_hash = hash_f32(item_hash, widths.left);
                    item_hash = hash_color(item_hash, *color);
                    item_hash = hash_radii(item_hash, *radii);
                    stamp_tiles(&mut hashes, grid, bounds, item_hash);
                }
            }
            DisplayItem::DrawGlyphRun {
                glyph_start,
                glyph_count,
                color,
            } => {
                let start = *glyph_start as usize;
                let count = *glyph_count as usize;
                if let Some(glyphs) = start
                    .checked_add(count)
                    .and_then(|end| list.glyphs.get(start..end))
                {
                    let base_hash = hash_color(
                        hash_clip_opacity_tag(FNV_OFFSET, 3, &clip_stack, cur_opacity, page),
                        *color,
                    );
                    for g in glyphs {
                        if g.width == 0 || g.height == 0 || !g.x.is_finite() || !g.y.is_finite() {
                            continue;
                        }
                        let gx0 = (g.x.round() as i64) + i64::from(g.bearing_x);
                        let gy0 = (g.y.round() as i64) - i64::from(g.bearing_y);
                        let grect =
                            Rect::new(gx0 as f32, gy0 as f32, g.width as f32, g.height as f32);
                        // Through a transform the bitmap is not on whole pixels: with its
                        // soft edge, it may reach a pixel further.
                        let bounds = match place {
                            Place::Page => rect_bounds_clipped(grect, clip_bounds),
                            _ => place.bounds(grown(grect, 2.0), clip_bounds),
                        };
                        if bounds.0 < bounds.2 && bounds.1 < bounds.3 {
                            let mut item_hash = match place {
                                Place::Page => hash_position(
                                    hash_position(base_hash, g.x + page.x),
                                    g.y + page.y,
                                ),
                                _ => page.hash_placed(
                                    base_hash,
                                    Rect::new(g.x, g.y, 0.0, 0.0),
                                    place,
                                ),
                            };
                            item_hash = hash_u32(item_hash, u32::from(g.glyph_id));
                            item_hash = hash_u32(item_hash, g.width);
                            item_hash = hash_u32(item_hash, g.height);
                            item_hash = hash_bytes(item_hash, &g.coverage);
                            stamp_tiles(&mut hashes, grid, bounds, item_hash);
                        }
                    }
                }
            }
            DisplayItem::DrawImage {
                rect,
                width,
                height,
                rgba_pixels,
            } => {
                let bounds = place.bounds(*rect, clip_bounds);
                if bounds.0 < bounds.2 && bounds.1 < bounds.3 {
                    let mut item_hash =
                        hash_clip_opacity_tag(FNV_OFFSET, 4, &clip_stack, cur_opacity, page);
                    item_hash = page.hash_placed(item_hash, *rect, place);
                    item_hash = hash_u32(item_hash, *width);
                    item_hash = hash_u32(item_hash, *height);
                    item_hash = hash_bytes(item_hash, &rgba_pixels.digest().to_le_bytes());
                    stamp_tiles(&mut hashes, grid, bounds, item_hash);
                }
            }
        }
    }

    Ok(hashes)
}

/// Where the coordinates of an item are drawn.
#[derive(Debug, Clone, Copy)]
enum Place {
    /// At those coordinates of the viewport.
    Page,
    /// Where the transform takes them.
    Through(Affine),
    /// Not drawn.
    Nowhere,
}

impl Place {
    /// The viewport pixels `rect` may reach inside `clip_bounds`.
    fn bounds(self, rect: Rect, clip_bounds: (u32, u32, u32, u32)) -> (u32, u32, u32, u32) {
        match self {
            Self::Page => rect_bounds_clipped(rect, clip_bounds),
            Self::Through(matrix) => rect_bounds_clipped(matrix.map_rect(rect), clip_bounds),
            Self::Nowhere => (0, 0, 0, 0),
        }
    }
}

fn grown(rect: Rect, by: f32) -> Rect {
    Rect::new(
        rect.x - by,
        rect.y - by,
        rect.width + 2.0 * by,
        rect.height + 2.0 * by,
    )
}

fn rect_bounds_clipped(rect: Rect, clip_bounds: (u32, u32, u32, u32)) -> (u32, u32, u32, u32) {
    if !rect.x.is_finite()
        || !rect.y.is_finite()
        || !rect.width.is_finite()
        || !rect.height.is_finite()
        || rect.width <= 0.0
        || rect.height <= 0.0
    {
        return (0, 0, 0, 0);
    }
    let sx = (rect.x.floor().max(0.0) as u32).max(clip_bounds.0);
    let sy = (rect.y.floor().max(0.0) as u32).max(clip_bounds.1);
    let ex = ((rect.x + rect.width).ceil().max(0.0) as u32).min(clip_bounds.2);
    let ey = ((rect.y + rect.height).ceil().max(0.0) as u32).min(clip_bounds.3);
    if sx < ex && sy < ey {
        (sx, sy, ex, ey)
    } else {
        (0, 0, 0, 0)
    }
}

/// The tiles of `grid` that the viewport pixels `bounds` touch, as column and row ranges.
fn tiles_touched(
    grid: &TileGrid,
    bounds: (u32, u32, u32, u32),
) -> Option<(
    std::ops::RangeInclusive<usize>,
    std::ops::RangeInclusive<usize>,
)> {
    let (x0, y0, x1, y1) = bounds;
    if x0 >= x1 || y0 >= y1 || grid.cols == 0 || grid.rows == 0 {
        return None;
    }
    let (off_x, off_y) = grid.offset();
    let tile = |v: u32, off: u32| ((u64::from(v) + u64::from(off)) / u64::from(TILE_SIZE)) as usize;
    let cols = tile(x0, off_x)..=tile(x1 - 1, off_x).min(grid.cols - 1);
    let rows = tile(y0, off_y)..=tile(y1 - 1, off_y).min(grid.rows - 1);
    Some((cols, rows))
}

fn stamp_tiles(hashes: &mut [u64], grid: &TileGrid, bounds: (u32, u32, u32, u32), item_hash: u64) {
    let Some((cols, rows)) = tiles_touched(grid, bounds) else {
        return;
    };
    for row in rows {
        for col in cols.clone() {
            let idx = row * grid.cols + col;
            hashes[idx] = (hashes[idx] ^ item_hash).wrapping_mul(FNV_PRIME);
        }
    }
}

fn mark_tiles(dirty: &mut [bool], grid: &TileGrid, bounds: (u32, u32, u32, u32)) {
    let Some((cols, rows)) = tiles_touched(grid, bounds) else {
        return;
    };
    for row in rows {
        for col in cols.clone() {
            dirty[row * grid.cols + col] = true;
        }
    }
}

/// The translation from viewport to page coordinates.
#[derive(Debug, Clone, Copy)]
struct Shift {
    x: f32,
    y: f32,
}

impl Shift {
    /// Hashes `rect` at its page position.
    fn hash_rect(self, h: u64, rect: Rect) -> u64 {
        let mut out = hash_position(h, rect.x + self.x);
        out = hash_position(out, rect.y + self.y);
        out = hash_f32(out, rect.width);
        hash_f32(out, rect.height)
    }

    /// Hashes `rect` where `place` draws it: at the page position its corner goes to, with the
    /// part of the transform that does not depend on the scroll offset.
    fn hash_placed(self, h: u64, rect: Rect, place: Place) -> u64 {
        let Place::Through(matrix) = place else {
            return self.hash_rect(h, rect);
        };
        let (x, y) = matrix.apply(f64::from(rect.x), f64::from(rect.y));
        let mut out = hash_position(h, (x + f64::from(self.x)) as f32);
        out = hash_position(out, (y + f64::from(self.y)) as f32);
        for value in [matrix.a, matrix.b, matrix.c, matrix.d] {
            out = hash_bytes(out, &value.to_le_bytes());
        }
        out = hash_f32(out, rect.width);
        hash_f32(out, rect.height)
    }
}

/// Hashes a page coordinate to 1/256 of a pixel. Layout gives viewport coordinates, so a
/// fractional page position comes back from `viewport + scroll` a rounding error away from
/// where it was before the scroll; such content is still the same and keeps its tiles.
#[inline]
fn hash_position(h: u64, v: f32) -> u64 {
    if v.is_finite() {
        let units = (f64::from(v) * 256.0).round() as i64;
        let mut out = h;
        for b in units.to_le_bytes() {
            out = hash_byte(out, b);
        }
        out
    } else {
        hash_f32(h, v)
    }
}

type ClipRegionEntry = (
    Rect,
    lumen_display::BorderRadii,
    (u32, u32, u32, u32),
    Place,
);

fn hash_clip_opacity_tag(
    mut h: u64,
    tag: u8,
    clips: &[ClipRegionEntry],
    opacity: f32,
    page: Shift,
) -> u64 {
    h = hash_byte(h, tag);
    h = hash_f32(h, opacity);
    h = hash_u32(h, clips.len() as u32);
    for (clip_rect, radii, _, place) in clips {
        h = page.hash_placed(h, *clip_rect, *place);
        h = hash_radii(h, *radii);
    }
    h
}

#[inline]
fn hash_byte(h: u64, b: u8) -> u64 {
    (h ^ u64::from(b)).wrapping_mul(FNV_PRIME)
}

#[inline]
fn hash_bytes(mut h: u64, bytes: &[u8]) -> u64 {
    h = hash_u32(h, bytes.len() as u32);
    let (chunks, rem) = bytes.as_chunks::<8>();
    for chunk in chunks {
        let word = u64::from_le_bytes(*chunk);
        h = (h ^ word).wrapping_mul(FNV_PRIME);
    }
    for &b in rem {
        h = hash_byte(h, b);
    }
    h
}

#[inline]
fn hash_u32(h: u64, v: u32) -> u64 {
    (h ^ u64::from(v)).wrapping_mul(FNV_PRIME)
}

#[inline]
fn hash_f32(h: u64, v: f32) -> u64 {
    hash_u32(h, v.to_bits())
}

#[inline]
fn hash_color(h: u64, c: Color) -> u64 {
    let mut out = hash_byte(h, c.r);
    out = hash_byte(out, c.g);
    out = hash_byte(out, c.b);
    hash_byte(out, c.a)
}

#[inline]
fn hash_radii(h: u64, r: lumen_display::BorderRadii) -> u64 {
    let mut out = hash_f32(h, r.top_left);
    out = hash_f32(out, r.top_right);
    out = hash_f32(out, r.bottom_right);
    hash_f32(out, r.bottom_left)
}

#[cfg(test)]
mod tests {
    use lumen_display::{BorderRadii, DisplayItem, DisplayList, PaintBackend, Rect};
    use lumen_error::{ErrorTier, ScopedThreadLogDir, Subsystem};

    use crate::CpuRasterizer;

    use super::*;

    #[test]
    fn tile_compositor_matches_full_rasterizer_and_caches_clean_tiles() {
        let _log = ScopedThreadLogDir::new_temp("compositor_tiles");
        let limits = ResourceLimits::strict_for_tests();
        let mut compositor = TileCompositor::new();
        let mut full_cpu = CpuRasterizer::new();

        let mut list1 = DisplayList::new(256, 192, Color::WHITE);
        list1
            .push_item(
                DisplayItem::FillRect {
                    rect: Rect::new(0.0, 0.0, 60.0, 60.0),
                    color: Color::rgba(0xef, 0x44, 0x44, 255),
                    radii: BorderRadii::uniform(6.0),
                },
                &limits,
            )
            .unwrap();
        list1
            .push_item(
                DisplayItem::FillRect {
                    rect: Rect::new(140.0, 140.0, 80.0, 40.0),
                    color: Color::rgba(0x25, 0x63, 0xeb, 255),
                    radii: BorderRadii::ZERO,
                },
                &limits,
            )
            .unwrap();

        let fb1_comp = compositor.paint(&list1, &limits).expect("paint 1 comp");
        let fb1_full = full_cpu.paint(&list1, &limits).expect("paint 1 full");
        assert_eq!(fb1_comp, fb1_full);
        assert_eq!(compositor.last_stats().total_tiles, 12);
        assert_eq!(compositor.last_stats().dirty_tiles, 12);
        assert_eq!(compositor.last_stats().cached_tiles, 0);

        // Mutate only the top-left 60x60 box inside tile (0, 0); all 11 other tiles stay cached.
        let mut list2 = DisplayList::new(256, 192, Color::WHITE);
        list2
            .push_item(
                DisplayItem::FillRect {
                    rect: Rect::new(0.0, 0.0, 60.0, 60.0),
                    color: Color::rgba(0x16, 0xa3, 0x4a, 255),
                    radii: BorderRadii::uniform(6.0),
                },
                &limits,
            )
            .unwrap();
        list2
            .push_item(
                DisplayItem::FillRect {
                    rect: Rect::new(140.0, 140.0, 80.0, 40.0),
                    color: Color::rgba(0x25, 0x63, 0xeb, 255),
                    radii: BorderRadii::ZERO,
                },
                &limits,
            )
            .unwrap();

        let fb2_comp = compositor.paint(&list2, &limits).expect("paint 2 comp");
        let fb2_full = full_cpu.paint(&list2, &limits).expect("paint 2 full");
        assert_eq!(fb2_comp, fb2_full);
        assert_eq!(compositor.last_stats().total_tiles, 12);
        assert_eq!(compositor.last_stats().dirty_tiles, 1);
        assert_eq!(compositor.last_stats().cached_tiles, 11);
    }

    #[test]
    fn enforces_max_compositor_tiles_limit() {
        let _log = ScopedThreadLogDir::new_temp("compositor_tile_limit");
        let limits = ResourceLimits {
            max_compositor_tiles: 4,
            ..ResourceLimits::strict_for_tests()
        };
        let mut compositor = TileCompositor::new();
        let list = DisplayList::new(256, 192, Color::WHITE);
        let err = compositor
            .paint(&list, &limits)
            .expect_err("must reject 12 tiles > max 4");
        assert_eq!(err.tier, ErrorTier::Medium);
        assert_eq!(err.subsystem, Subsystem::RasterCpu);
        assert_eq!(err.code, "COMPOSITOR_TILES");
    }

    #[test]
    fn inserting_item_in_one_tile_keeps_later_tiles_cached() {
        let limits = ResourceLimits::strict_for_tests();
        let mut compositor = TileCompositor::new();
        let mut full_cpu = CpuRasterizer;

        let mut list1 = DisplayList::new(256, 192, Color::WHITE);
        list1
            .push_item(
                DisplayItem::FillRect {
                    rect: Rect::new(140.0, 140.0, 50.0, 40.0),
                    color: Color::rgba(0x25, 0x63, 0xeb, 255),
                    radii: BorderRadii::ZERO,
                },
                &limits,
            )
            .unwrap();
        let fb1 = compositor.paint(&list1, &limits).unwrap();
        assert_eq!(fb1, full_cpu.paint(&list1, &limits).unwrap());

        // Insert a hover/focus box BEFORE the existing item inside tile (0, 0).
        // Without global `seq` in the hash, tiles holding only the later item stay cached.
        let mut list2 = DisplayList::new(256, 192, Color::WHITE);
        list2
            .push_item(
                DisplayItem::FillRect {
                    rect: Rect::new(4.0, 4.0, 40.0, 40.0),
                    color: Color::rgba(0xef, 0x44, 0x44, 255),
                    radii: BorderRadii::ZERO,
                },
                &limits,
            )
            .unwrap();
        list2
            .push_item(
                DisplayItem::FillRect {
                    rect: Rect::new(140.0, 140.0, 50.0, 40.0),
                    color: Color::rgba(0x25, 0x63, 0xeb, 255),
                    radii: BorderRadii::ZERO,
                },
                &limits,
            )
            .unwrap();
        let fb2 = compositor.paint(&list2, &limits).unwrap();
        assert_eq!(fb2, full_cpu.paint(&list2, &limits).unwrap());
        assert_eq!(compositor.last_stats().total_tiles, 12);
        assert_eq!(compositor.last_stats().dirty_tiles, 1);
        assert_eq!(compositor.last_stats().cached_tiles, 11);
    }

    #[test]
    fn explicit_dirty_rect_invalidates_only_intersecting_tiles_and_caps_queue() {
        let limits = ResourceLimits::strict_for_tests();
        let mut compositor = TileCompositor::new();
        let list = DisplayList::new(256, 192, Color::WHITE);
        let _ = compositor.paint(&list, &limits).unwrap();

        compositor.mark_dirty_rect(Rect::new(0.0, 0.0, 32.0, 32.0));
        compositor.mark_dirty_rect(Rect::new(0.0, 0.0, f32::NAN, 10.0)); // ignored
        compositor.mark_dirty_rect(Rect::new(10.0, 10.0, 0.0, 10.0)); // ignored
        assert_eq!(compositor.pending_damage().len(), 1);
        assert!(compositor.has_pending_damage());

        let _ = compositor.paint(&list, &limits).unwrap();
        assert_eq!(compositor.last_stats().dirty_tiles, 1);
        assert_eq!(compositor.last_stats().cached_tiles, 11);
        assert!(!compositor.has_pending_damage());

        for _ in 0..=MAX_PENDING_DAMAGE_RECTS {
            compositor.mark_dirty_rect(Rect::new(0.0, 0.0, 8.0, 8.0));
        }
        assert!(compositor.has_pending_damage());
        let _ = compositor.paint(&list, &limits).unwrap();
        assert_eq!(compositor.last_stats().dirty_tiles, 12);
        assert_eq!(compositor.last_stats().cached_tiles, 0);
    }

    /// A page of boxes, a rounded clip and text seen from `origin`, with a fixed bar that
    /// stays at the top of the viewport.
    fn scrolled_page(origin: (i32, i32), limits: &ResourceLimits) -> DisplayList {
        let (ox, oy) = (origin.0 as f32, origin.1 as f32);
        let mut list = DisplayList::new(200, 300, Color::WHITE);
        list.page_origin = origin;
        for i in 0..12u8 {
            let y = f32::from(i) * 37.5 - oy;
            list.push_item(
                DisplayItem::FillRect {
                    rect: Rect::new(10.25 - ox, y, 150.0, 30.0),
                    color: Color::rgba(20 * i, 90, 200 - 10 * i, 255),
                    radii: BorderRadii::uniform(f32::from(i % 4) * 3.0),
                },
                limits,
            )
            .unwrap();
        }
        list.push_item(
            DisplayItem::PushClip {
                rect: Rect::new(20.0 - ox, 100.5 - oy, 120.0, 90.0),
                radii: BorderRadii::uniform(12.0),
            },
            limits,
        )
        .unwrap();
        list.push_item(
            DisplayItem::FillRect {
                rect: Rect::new(0.0 - ox, 90.0 - oy, 200.0, 120.0),
                color: Color::rgba(250, 200, 0, 200),
                radii: BorderRadii::ZERO,
            },
            limits,
        )
        .unwrap();
        let start = u32::try_from(list.glyphs.len()).unwrap();
        for i in 0..5u16 {
            list.push_glyph(
                lumen_display::PositionedGlyph {
                    glyph_id: i,
                    codepoint: 'a',
                    x: 30.0 + f32::from(i) * 12.0 - ox,
                    y: 130.0 - oy,
                    font_size_px: 14.0,
                    width: 8,
                    height: 10,
                    bearing_x: 0,
                    bearing_y: 9,
                    coverage: (0..80)
                        .map(|v| u8::try_from((v * 3) % 256).unwrap())
                        .collect(),
                },
                limits,
            )
            .unwrap();
        }
        list.push_item(
            DisplayItem::DrawGlyphRun {
                glyph_start: start,
                glyph_count: 5,
                color: Color::rgba(0, 0, 0, 255),
            },
            limits,
        )
        .unwrap();
        list.push_item(DisplayItem::PopClip, limits).unwrap();
        // Fixed to the viewport: the same viewport position whatever the scroll offset.
        list.push_item(
            DisplayItem::FillRect {
                rect: Rect::new(0.0, 0.0, 200.0, 20.0),
                color: Color::rgba(30, 30, 30, 255),
                radii: BorderRadii::ZERO,
            },
            limits,
        )
        .unwrap();
        list
    }

    #[test]
    fn scrolling_reuses_tiles_and_matches_a_full_repaint() {
        let limits = ResourceLimits::strict_for_tests();
        let mut compositor = TileCompositor::new();
        let mut full_cpu = CpuRasterizer;
        let first = scrolled_page((0, 0), &limits);
        assert_eq!(
            compositor.paint(&first, &limits).unwrap(),
            full_cpu.paint(&first, &limits).unwrap()
        );
        // Down by less than a tile, by a whole one, further, sideways and back up: each
        // frame keeps the tiles that stay whole in view.
        for origin in [(0, 37), (0, 101), (0, 128), (5, 128), (0, 64)] {
            let list = scrolled_page(origin, &limits);
            let painted = compositor.paint(&list, &limits).unwrap();
            assert_eq!(
                painted,
                full_cpu.paint(&list, &limits).unwrap(),
                "{origin:?}"
            );
            let stats = compositor.last_stats();
            assert!(stats.cached_tiles > 0, "{origin:?}: {stats:?}");
            assert!(stats.dirty_tiles > 0, "{origin:?}: {stats:?}");
        }
    }

    /// [`scrolled_page`] with its fixed bar, the last item, drawn as the fixed layer, and a
    /// page-tall fixed panel over it.
    fn page_with_fixed_layer(origin: (i32, i32), limits: &ResourceLimits) -> DisplayList {
        let mut list = scrolled_page(origin, limits);
        let last = u32::try_from(list.items.len()).unwrap();
        list.fixed_ranges = vec![(last - 1, last + 1)];
        list.push_item(
            DisplayItem::FillRect {
                rect: Rect::new(100.0, 40.0, 90.0, 240.0),
                color: Color::rgba(200, 30, 30, 160),
                radii: BorderRadii::uniform(8.0),
            },
            limits,
        )
        .unwrap();
        list
    }

    /// Paints the frames of a scroll and returns the tiles each one painted again, checking
    /// every frame against a full repaint.
    fn scroll_dirty_tiles(page: impl Fn((i32, i32)) -> DisplayList) -> Vec<usize> {
        let limits = ResourceLimits::strict_for_tests();
        let mut compositor = TileCompositor::new();
        [(0, 0), (0, 37), (0, 101), (0, 128), (5, 128), (0, 64)]
            .into_iter()
            .map(|origin| {
                let list = page(origin);
                assert_eq!(
                    compositor.paint(&list, &limits).unwrap(),
                    CpuRasterizer.paint(&list, &limits).unwrap(),
                    "{origin:?}"
                );
                compositor.last_stats().dirty_tiles
            })
            .collect()
    }

    #[test]
    fn fixed_content_is_drawn_over_the_tiles_of_the_page() {
        let limits = ResourceLimits::strict_for_tests();
        let layered = scroll_dirty_tiles(|origin| page_with_fixed_layer(origin, &limits));
        let flat = scroll_dirty_tiles(|origin| {
            let mut list = page_with_fixed_layer(origin, &limits);
            list.fixed_ranges.clear();
            list
        });
        assert_eq!(layered[0], flat[0], "the first frame paints every tile");
        for (frame, (l, f)) in layered.iter().zip(&flat).enumerate().skip(1) {
            assert!(
                l < f,
                "frame {frame}: {l} tiles with the fixed layer, {f} without"
            );
        }
    }

    #[test]
    fn tiles_are_anchored_to_the_page() {
        let mut list = DisplayList::new(256, 192, Color::WHITE);
        list.page_origin = (0, 10);
        let grid = TileGrid::of(&list);
        // Rows start at page 0, 64, 128 and 192: the first is cut 10 pixels short.
        assert_eq!((grid.cols, grid.rows), (4, 4));
        assert_eq!(grid.offset(), (0, 10));
        assert_eq!(grid.viewport_rect(0, 0, 256, 192), (0, 0, 64, 54));
        assert_eq!(grid.viewport_rect(3, 3, 256, 192), (192, 182, 256, 192));
        list.page_origin = (-70, 0);
        let grid = TileGrid::of(&list);
        assert_eq!(grid.first, (-2, 0));
        assert_eq!(grid.offset(), (58, 0));
    }

    #[test]
    fn changing_a_clip_radius_repaints_its_tiles() {
        let limits = ResourceLimits::strict_for_tests();
        let list_with = |radius: f32| {
            let mut list = DisplayList::new(128, 128, Color::WHITE);
            for item in [
                DisplayItem::PushClip {
                    rect: Rect::new(0.0, 0.0, 128.0, 128.0),
                    radii: BorderRadii::uniform(radius),
                },
                DisplayItem::FillRect {
                    rect: Rect::new(0.0, 0.0, 128.0, 128.0),
                    color: Color::rgba(0, 0, 0, 255),
                    radii: BorderRadii::ZERO,
                },
                DisplayItem::PopClip,
            ] {
                list.push_item(item, &limits).unwrap();
            }
            list
        };
        let mut compositor = TileCompositor::new();
        let _ = compositor.paint(&list_with(0.0), &limits).unwrap();
        let rounded = list_with(30.0);
        assert_eq!(
            compositor.paint(&rounded, &limits).unwrap(),
            CpuRasterizer.paint(&rounded, &limits).unwrap()
        );
        assert_eq!(compositor.last_stats().dirty_tiles, 4);
    }
}
