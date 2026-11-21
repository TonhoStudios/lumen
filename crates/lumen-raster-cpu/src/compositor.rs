#![forbid(unsafe_code)]

//! Deterministic tile-based dirty-region compositor implementing [`PaintBackend`].

use lumen_display::{Color, DisplayItem, DisplayList, Framebuffer, PaintBackend, Rect};
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};

use crate::raster::{paint_display_list_region, validate_display_list_limits};

/// Edge length in pixels for each compositor tile (`64x64`).
pub const TILE_SIZE: u32 = 64;

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

/// Per-frame compositor statistics tracking cached vs re-rasterized tiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CompositorStats {
    pub total_tiles: usize,
    pub dirty_tiles: usize,
    pub cached_tiles: usize,
}

/// Retained tile compositor implementing [`PaintBackend`] with deterministic dirty-tile detection.
#[derive(Debug, Clone, Default)]
pub struct TileCompositor {
    cached_fb: Option<Framebuffer>,
    tile_hashes: Vec<u64>,
    last_stats: CompositorStats,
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

    /// Clears cached tile hashes and retained pixels so the next frame paints cleanly from scratch.
    pub fn invalidate_all(&mut self) {
        self.cached_fb = None;
        self.tile_hashes.clear();
        self.last_stats = CompositorStats::default();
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

        let cols = list.width.div_ceil(TILE_SIZE) as usize;
        let rows = list.height.div_ceil(TILE_SIZE) as usize;
        let total_tiles = cols.saturating_mul(rows);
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

        let new_hashes = compute_tile_hashes(list, cols, rows, limits)?;

        let can_reuse = self.cached_fb.as_ref().is_some_and(|fb| {
            fb.width == list.width
                && fb.height == list.height
                && self.tile_hashes.len() == total_tiles
        });

        if !can_reuse {
            let mut fb = Framebuffer::new_rgba8(list.width, list.height, list.background, limits)?;
            paint_display_list_region(&mut fb, list, limits, (0, 0, list.width, list.height))?;
            self.cached_fb = Some(fb.clone());
            self.tile_hashes = new_hashes;
            self.last_stats = CompositorStats {
                total_tiles,
                dirty_tiles: total_tiles,
                cached_tiles: 0,
            };
            return Ok(fb);
        }

        let mut fb = self
            .cached_fb
            .take()
            .expect("cached_fb verified present above");
        let mut dirty_tiles = 0usize;

        for ty in 0..rows {
            let y0 = (ty as u32) * TILE_SIZE;
            let y1 = y0.saturating_add(TILE_SIZE).min(list.height);
            let mut tx = 0usize;
            while tx < cols {
                if self.tile_hashes[ty * cols + tx] == new_hashes[ty * cols + tx] {
                    tx += 1;
                    continue;
                }
                let run_start = tx;
                while tx < cols && self.tile_hashes[ty * cols + tx] != new_hashes[ty * cols + tx] {
                    dirty_tiles += 1;
                    tx += 1;
                }
                let x0 = (run_start as u32) * TILE_SIZE;
                let x1 = ((tx as u32) * TILE_SIZE).min(list.width);
                clear_fb_region(&mut fb, list.background, (x0, y0, x1, y1));
                if let Err(err) = paint_display_list_region(&mut fb, list, limits, (x0, y0, x1, y1))
                {
                    self.tile_hashes.clear();
                    return Err(err);
                }
            }
        }

        let cached_tiles = total_tiles.saturating_sub(dirty_tiles);
        self.cached_fb = Some(fb.clone());
        self.tile_hashes = new_hashes;
        self.last_stats = CompositorStats {
            total_tiles,
            dirty_tiles,
            cached_tiles,
        };
        Ok(fb)
    }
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
            for chunk in fb.pixels[start..start + span_bytes].chunks_exact_mut(4) {
                chunk[0] = fill.r;
                chunk[1] = fill.g;
                chunk[2] = fill.b;
                chunk[3] = fill.a;
            }
        }
    }
}

fn compute_tile_hashes(
    list: &DisplayList,
    cols: usize,
    rows: usize,
    limits: &ResourceLimits,
) -> Result<Vec<u64>, LumenError> {
    let mut seed = FNV_OFFSET;
    seed = hash_u32(seed, list.width);
    seed = hash_u32(seed, list.height);
    seed = hash_color(seed, list.background);
    let mut hashes = vec![seed; cols.saturating_mul(rows)];
    if hashes.is_empty() {
        return Ok(hashes);
    }

    let mut clip_stack: Vec<(Rect, (u32, u32, u32, u32))> = Vec::new();
    let mut opacity_stack: Vec<f32> = Vec::new();
    let full = (0, 0, list.width, list.height);

    for (seq, item) in list.items.iter().enumerate() {
        let clip_bounds = clip_stack.last().map_or(full, |(_, b)| *b);
        let cur_opacity = opacity_stack.last().copied().unwrap_or(1.0);

        match item {
            DisplayItem::PushClip { rect, radii } => {
                if check_limit(
                    LimitKind::ClipStackDepth,
                    clip_stack.len().saturating_add(1),
                    limits.max_clip_stack_depth,
                )
                .is_ok()
                {
                    let bounds = rect_bounds_clipped(*rect, clip_bounds);
                    let _ = radii;
                    clip_stack.push((*rect, bounds));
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
                let bounds = rect_bounds_clipped(*rect, clip_bounds);
                if bounds.0 < bounds.2 && bounds.1 < bounds.3 {
                    let mut item_hash =
                        hash_clip_opacity_tag(FNV_OFFSET, seq, 1, &clip_stack, cur_opacity);
                    item_hash = hash_rect(item_hash, *rect);
                    item_hash = hash_color(item_hash, *color);
                    item_hash = hash_radii(item_hash, *radii);
                    stamp_tiles(&mut hashes, cols, rows, bounds, item_hash);
                }
            }
            DisplayItem::StrokeBorder {
                rect,
                widths,
                color,
                radii,
            } => {
                let bounds = rect_bounds_clipped(*rect, clip_bounds);
                if bounds.0 < bounds.2 && bounds.1 < bounds.3 {
                    let mut item_hash =
                        hash_clip_opacity_tag(FNV_OFFSET, seq, 2, &clip_stack, cur_opacity);
                    item_hash = hash_rect(item_hash, *rect);
                    item_hash = hash_f32(item_hash, widths.top);
                    item_hash = hash_f32(item_hash, widths.right);
                    item_hash = hash_f32(item_hash, widths.bottom);
                    item_hash = hash_f32(item_hash, widths.left);
                    item_hash = hash_color(item_hash, *color);
                    item_hash = hash_radii(item_hash, *radii);
                    stamp_tiles(&mut hashes, cols, rows, bounds, item_hash);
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
                        hash_clip_opacity_tag(FNV_OFFSET, seq, 3, &clip_stack, cur_opacity),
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
                        let bounds = rect_bounds_clipped(grect, clip_bounds);
                        if bounds.0 < bounds.2 && bounds.1 < bounds.3 {
                            let mut item_hash = hash_f32(base_hash, g.x);
                            item_hash = hash_f32(item_hash, g.y);
                            item_hash = hash_u32(item_hash, u32::from(g.glyph_id));
                            item_hash = hash_u32(item_hash, g.width);
                            item_hash = hash_u32(item_hash, g.height);
                            item_hash = hash_bytes(item_hash, &g.coverage);
                            stamp_tiles(&mut hashes, cols, rows, bounds, item_hash);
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
                let bounds = rect_bounds_clipped(*rect, clip_bounds);
                if bounds.0 < bounds.2 && bounds.1 < bounds.3 {
                    let mut item_hash =
                        hash_clip_opacity_tag(FNV_OFFSET, seq, 4, &clip_stack, cur_opacity);
                    item_hash = hash_rect(item_hash, *rect);
                    item_hash = hash_u32(item_hash, *width);
                    item_hash = hash_u32(item_hash, *height);
                    item_hash = hash_bytes(item_hash, rgba_pixels);
                    stamp_tiles(&mut hashes, cols, rows, bounds, item_hash);
                }
            }
        }
    }

    Ok(hashes)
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

fn stamp_tiles(
    hashes: &mut [u64],
    cols: usize,
    rows: usize,
    bounds: (u32, u32, u32, u32),
    item_hash: u64,
) {
    let (x0, y0, x1, y1) = bounds;
    if x0 >= x1 || y0 >= y1 || cols == 0 || rows == 0 {
        return;
    }
    let tx0 = (x0 / TILE_SIZE) as usize;
    let ty0 = (y0 / TILE_SIZE) as usize;
    let tx1 = ((x1 - 1) / TILE_SIZE) as usize;
    let ty1 = ((y1 - 1) / TILE_SIZE) as usize;
    for ty in ty0..=ty1.min(rows - 1) {
        for tx in tx0..=tx1.min(cols - 1) {
            let idx = ty * cols + tx;
            hashes[idx] = (hashes[idx] ^ item_hash).wrapping_mul(FNV_PRIME);
        }
    }
}

type ClipRegionEntry = (Rect, (u32, u32, u32, u32));

fn hash_clip_opacity_tag(
    mut h: u64,
    seq: usize,
    tag: u8,
    clips: &[ClipRegionEntry],
    opacity: f32,
) -> u64 {
    h = hash_u32(h, seq as u32);
    h = hash_byte(h, tag);
    h = hash_f32(h, opacity);
    h = hash_u32(h, clips.len() as u32);
    for (clip_rect, _) in clips {
        h = hash_rect(h, *clip_rect);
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
    let mut chunks = bytes.chunks_exact(8);
    for chunk in &mut chunks {
        let word = u64::from_le_bytes([
            chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
        ]);
        h = (h ^ word).wrapping_mul(FNV_PRIME);
    }
    for &b in chunks.remainder() {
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
fn hash_rect(h: u64, r: Rect) -> u64 {
    let mut out = hash_f32(h, r.x);
    out = hash_f32(out, r.y);
    out = hash_f32(out, r.width);
    hash_f32(out, r.height)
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
}
