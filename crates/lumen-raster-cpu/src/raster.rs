#![forbid(unsafe_code)]

//! Deterministic CPU 2D RGBA8 rasterizer implementing [`PaintBackend`].

mod transformed;

use lumen_display::{
    Affine, BorderRadii, BorderWidths, Color, DisplayItem, DisplayList, Framebuffer, PaintBackend,
    PositionedGlyph, Rect,
};
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};
use transformed::Transform;

const SUBPIXEL_OFFSETS: [f32; 4] = [0.125, 0.375, 0.625, 0.875];

// The per-pixel functions below are `inline(always)`: painting through transforms calls them
// too, and with those callers the compiler stops inlining them on its own, which made pages
// without any transform a third slower to rasterize.

/// Deterministic software 2D RGBA8 rasterizer.
#[derive(Debug, Default, Clone)]
pub struct CpuRasterizer;

impl CpuRasterizer {
    /// Creates a new CPU rasterizer instance.
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

#[derive(Debug, Clone, Copy)]
struct ClipRect {
    min_x: u32,
    min_y: u32,
    max_x: u32,
    max_y: u32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    radii: NormalizedRadii,
    needs_shape_eval: bool,
    /// Takes viewport points to the coordinates of the rectangle, for a clip pushed under a
    /// transform that turns, skews or mirrors it.
    to_local: Option<Affine>,
}

impl ClipRect {
    fn contains_point(&self, x: f32, y: f32) -> bool {
        let (x, y) = match self.to_local {
            None => (x, y),
            Some(to_local) => {
                let (x, y) = to_local.apply(f64::from(x), f64::from(y));
                (x as f32, y as f32)
            }
        };
        point_in_rounded_rect(x, y, self.x0, self.y0, self.x1, self.y1, self.radii)
    }

    fn covers_pixel(&self, px: u32, py: u32) -> bool {
        if !self.needs_shape_eval {
            return px >= self.min_x && px < self.max_x && py >= self.min_y && py < self.max_y;
        }
        let fx0 = px as f32;
        let fy0 = py as f32;
        let fx1 = (px + 1) as f32;
        let fy1 = (py + 1) as f32;
        self.contains_point(fx0, fy0)
            && self.contains_point(fx1, fy0)
            && self.contains_point(fx0, fy1)
            && self.contains_point(fx1, fy1)
    }

    /// The pixels `[start, end)` of row `py` that this clip covers whole, as
    /// [`Self::covers_pixel`] would find them one by one: inside the rectangle, and clear of
    /// the rounded corners. Painting can skip the per-pixel coverage test there.
    fn covered_span(&self, py: u32) -> (u32, u32) {
        if !self.needs_shape_eval {
            return (self.min_x, self.max_x);
        }
        if let Some(to_local) = self.to_local {
            return transformed::clip_covered_span(self, to_local, py);
        }
        let fy0 = py as f32;
        let fy1 = (py + 1) as f32;
        if fy0 < self.y0 || fy1 > self.y1 {
            return (0, 0);
        }
        let r = self.radii;
        // Between the top and bottom corners no corner test applies; within their rows,
        // pixels between the left and right corners are clear of them.
        let (left, right) = if fy0 >= self.y0 + r.tl.max(r.tr) && fy1 <= self.y1 - r.bl.max(r.br) {
            (self.x0, self.x1)
        } else {
            (self.x0 + r.tl.max(r.bl), self.x1 - r.tr.max(r.br))
        };
        let start = left.ceil();
        let end = right.floor();
        // NaN bounds compare false and also give an empty span.
        if start.partial_cmp(&end) != Some(std::cmp::Ordering::Less) || end <= 0.0 {
            return (0, 0);
        }
        (
            clamp_to_u32_range(start.max(0.0), u32::MAX),
            clamp_to_u32_range(end, u32::MAX),
        )
    }
}

#[cfg(test)]
thread_local! {
    /// Tests turn the covered-span shortcuts off to compare them with painting every pixel
    /// through the coverage tests.
    static COVERED_SPANS: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

#[cfg(test)]
fn covered_spans_enabled() -> bool {
    COVERED_SPANS.with(std::cell::Cell::get)
}

#[cfg(not(test))]
const fn covered_spans_enabled() -> bool {
    true
}

/// Narrows `[start, end)` of row `py` to the pixels every shaped clip covers whole. The
/// result may be empty (`start == end`).
fn clips_covered_span(clip_stack: &[ClipRect], py: u32, start: u32, end: u32) -> (u32, u32) {
    if !covered_spans_enabled() {
        return (start, start);
    }
    let (mut lo, mut hi) = (start, end);
    for clip in clip_stack.iter().filter(|c| c.needs_shape_eval) {
        let (a, b) = clip.covered_span(py);
        lo = lo.max(a);
        hi = hi.min(b);
        if lo >= hi {
            return (start, start);
        }
    }
    (lo, hi)
}

#[derive(Debug, Clone, Copy, Default)]
struct NormalizedRadii {
    tl: f32,
    tr: f32,
    br: f32,
    bl: f32,
}

impl NormalizedRadii {
    fn from_border_radii(radii: BorderRadii, width: f32, height: f32) -> Self {
        let mut tl = sanitize_non_neg(radii.top_left) as f64;
        let mut tr = sanitize_non_neg(radii.top_right) as f64;
        let mut br = sanitize_non_neg(radii.bottom_right) as f64;
        let mut bl = sanitize_non_neg(radii.bottom_left) as f64;

        let w = f64::from(width);
        let h = f64::from(height);
        let mut scale = 1.0_f64;

        let sum_top = tl + tr;
        if sum_top > w && sum_top > 0.0 {
            scale = scale.min(w / sum_top);
        }
        let sum_bot = bl + br;
        if sum_bot > w && sum_bot > 0.0 {
            scale = scale.min(w / sum_bot);
        }
        let sum_left = tl + bl;
        if sum_left > h && sum_left > 0.0 {
            scale = scale.min(h / sum_left);
        }
        let sum_right = tr + br;
        if sum_right > h && sum_right > 0.0 {
            scale = scale.min(h / sum_right);
        }

        if scale < 1.0 {
            tl *= scale;
            tr *= scale;
            br *= scale;
            bl *= scale;
        }

        Self {
            tl: tl as f32,
            tr: tr as f32,
            br: br as f32,
            bl: bl as f32,
        }
    }

    fn is_zero(self) -> bool {
        self.tl <= 1e-6 && self.tr <= 1e-6 && self.br <= 1e-6 && self.bl <= 1e-6
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct CornerRadius {
    rx: f32,
    ry: f32,
}

#[derive(Debug, Clone, Copy, Default)]
struct InnerCornerRadii {
    tl: CornerRadius,
    tr: CornerRadius,
    br: CornerRadius,
    bl: CornerRadius,
}

impl InnerCornerRadii {
    fn from_outer(outer: NormalizedRadii, widths: SanitizedWidths) -> Self {
        Self {
            tl: CornerRadius {
                rx: (outer.tl - widths.left).max(0.0),
                ry: (outer.tl - widths.top).max(0.0),
            },
            tr: CornerRadius {
                rx: (outer.tr - widths.right).max(0.0),
                ry: (outer.tr - widths.top).max(0.0),
            },
            br: CornerRadius {
                rx: (outer.br - widths.right).max(0.0),
                ry: (outer.br - widths.bottom).max(0.0),
            },
            bl: CornerRadius {
                rx: (outer.bl - widths.left).max(0.0),
                ry: (outer.bl - widths.bottom).max(0.0),
            },
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct SanitizedWidths {
    top: f32,
    right: f32,
    bottom: f32,
    left: f32,
}

impl SanitizedWidths {
    fn from_border_widths(w: BorderWidths) -> Self {
        Self {
            top: sanitize_non_neg(w.top),
            right: sanitize_non_neg(w.right),
            bottom: sanitize_non_neg(w.bottom),
            left: sanitize_non_neg(w.left),
        }
    }

    fn is_zero(self) -> bool {
        self.top <= 0.0 && self.right <= 0.0 && self.bottom <= 0.0 && self.left <= 0.0
    }

    fn is_integer_aligned(self) -> bool {
        is_integer(self.top)
            && is_integer(self.right)
            && is_integer(self.bottom)
            && is_integer(self.left)
    }
}

pub(crate) fn validate_display_list_limits(
    list: &DisplayList,
    limits: &ResourceLimits,
) -> Result<(), LumenError> {
    if let Err(violation) = check_limit(
        LimitKind::DisplayItems,
        list.items.len(),
        limits.max_display_items,
    ) {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::RasterCpu,
            violation.kind.as_str(),
            violation.to_string(),
        ));
    }

    if let Err(violation) = check_limit(
        LimitKind::PositionedGlyphs,
        list.glyphs.len(),
        limits.max_positioned_glyphs,
    ) {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::RasterCpu,
            violation.kind.as_str(),
            violation.to_string(),
        ));
    }

    Ok(())
}

pub(crate) fn paint_display_list_region(
    fb: &mut Framebuffer,
    list: &DisplayList,
    limits: &ResourceLimits,
    region: (u32, u32, u32, u32),
) -> Result<(), LumenError> {
    paint_items_region(fb, list, 0..list.items.len(), limits, region)
}

/// Paints the items `items` of `list` inside `region`. The range must start where the clip,
/// opacity and transform stacks are empty; items outside `list` are ignored.
pub(crate) fn paint_items_region(
    fb: &mut Framebuffer,
    list: &DisplayList,
    items: std::ops::Range<usize>,
    limits: &ResourceLimits,
    region: (u32, u32, u32, u32),
) -> Result<(), LumenError> {
    let items = list.items.get(items).unwrap_or_default();
    let base_bounds = (
        region.0.min(fb.width),
        region.1.min(fb.height),
        region.2.min(fb.width),
        region.3.min(fb.height),
    );
    if base_bounds.0 >= base_bounds.2 || base_bounds.1 >= base_bounds.3 {
        return Ok(());
    }

    let mut clip_stack: Vec<ClipRect> = Vec::new();
    let mut opacity_stack: Vec<f32> = Vec::new();
    let mut transforms: Vec<Transform> = Vec::new();

    for item in items {
        let (clip_min_x, clip_min_y, clip_max_x, clip_max_y) = clip_stack
            .last()
            .map_or(base_bounds, |c| (c.min_x, c.min_y, c.max_x, c.max_y));
        let current_opacity = opacity_stack.last().copied().unwrap_or(1.0);

        match item {
            DisplayItem::PushClip { rect, radii } => {
                if let Err(violation) = check_limit(
                    LimitKind::ClipStackDepth,
                    clip_stack.len().saturating_add(1),
                    limits.max_clip_stack_depth,
                ) {
                    return Err(record(
                        ErrorTier::Medium,
                        Subsystem::RasterCpu,
                        violation.kind.as_str(),
                        violation.to_string(),
                    ));
                }

                let around = (clip_min_x, clip_min_y, clip_max_x, clip_max_y);
                let clip = match transforms.last() {
                    None => build_clip_rect(*rect, *radii, around),
                    Some(transform) => transform.clip(*rect, *radii, around),
                };
                clip_stack.push(clip);
            }
            DisplayItem::PopClip => {
                if clip_stack.pop().is_none() {
                    return Err(record(
                        ErrorTier::Medium,
                        Subsystem::RasterCpu,
                        "CLIP_STACK_UNDERFLOW",
                        "PopClip encountered with empty clip stack",
                    ));
                }
            }
            DisplayItem::PushOpacity { opacity } => {
                if let Err(violation) = check_limit(
                    LimitKind::OpacityStackDepth,
                    opacity_stack.len().saturating_add(1),
                    limits.max_opacity_stack_depth,
                ) {
                    return Err(record(
                        ErrorTier::Medium,
                        Subsystem::RasterCpu,
                        violation.kind.as_str(),
                        violation.to_string(),
                    ));
                }
                let clamped = if opacity.is_finite() {
                    opacity.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                opacity_stack.push(current_opacity * clamped);
            }
            DisplayItem::PopOpacity => {
                if opacity_stack.pop().is_none() {
                    return Err(record(
                        ErrorTier::Medium,
                        Subsystem::RasterCpu,
                        "OPACITY_STACK_UNDERFLOW",
                        "PopOpacity encountered with empty opacity stack",
                    ));
                }
            }
            DisplayItem::PushTransform { matrix } => {
                if let Err(violation) = check_limit(
                    LimitKind::TransformStackDepth,
                    transforms.len().saturating_add(1),
                    limits.max_transform_stack_depth,
                ) {
                    return Err(record(
                        ErrorTier::Medium,
                        Subsystem::RasterCpu,
                        violation.kind.as_str(),
                        violation.to_string(),
                    ));
                }
                transforms.push(Transform::new(transforms.last(), *matrix));
            }
            DisplayItem::PopTransform => {
                if transforms.pop().is_none() {
                    return Err(record(
                        ErrorTier::Medium,
                        Subsystem::RasterCpu,
                        "TRANSFORM_STACK_UNDERFLOW",
                        "PopTransform encountered with empty transform stack",
                    ));
                }
            }
            drawn if !transforms.is_empty() => {
                if let Some(transform) = transforms.last() {
                    let bounds = (clip_min_x, clip_min_y, clip_max_x, clip_max_y);
                    transform.paint(fb, list, drawn, current_opacity, &clip_stack, bounds)?;
                }
            }
            DisplayItem::FillRect { rect, color, radii } => {
                fill_rect(
                    fb,
                    *rect,
                    *color,
                    *radii,
                    current_opacity,
                    &clip_stack,
                    (clip_min_x, clip_min_y, clip_max_x, clip_max_y),
                );
            }
            DisplayItem::StrokeBorder {
                rect,
                widths,
                color,
                radii,
            } => {
                stroke_border(
                    fb,
                    *rect,
                    *widths,
                    *color,
                    *radii,
                    current_opacity,
                    &clip_stack,
                    (clip_min_x, clip_min_y, clip_max_x, clip_max_y),
                );
            }
            DisplayItem::DrawGlyphRun {
                glyph_start,
                glyph_count,
                color,
            } => {
                draw_glyph_run(
                    fb,
                    list,
                    (*glyph_start, *glyph_count),
                    (0.0, 0.0),
                    *color,
                    current_opacity,
                    &clip_stack,
                    (clip_min_x, clip_min_y, clip_max_x, clip_max_y),
                )?;
            }
            DisplayItem::DrawImage {
                rect,
                width,
                height,
                rgba_pixels,
            } => {
                draw_image(
                    fb,
                    *rect,
                    *width,
                    *height,
                    rgba_pixels,
                    current_opacity,
                    &clip_stack,
                    (clip_min_x, clip_min_y, clip_max_x, clip_max_y),
                )?;
            }
        }
    }

    Ok(())
}

impl PaintBackend for CpuRasterizer {
    fn paint(
        &mut self,
        list: &DisplayList,
        limits: &ResourceLimits,
    ) -> Result<Framebuffer, LumenError> {
        validate_display_list_limits(list, limits)?;
        let mut fb = Framebuffer::new_rgba8(list.width, list.height, list.background, limits)?;
        let width = fb.width;
        let height = fb.height;
        paint_display_list_region(&mut fb, list, limits, (0, 0, width, height))?;
        Ok(fb)
    }
}

fn build_clip_rect(
    rect: Rect,
    radii: BorderRadii,
    parent_bounds: (u32, u32, u32, u32),
) -> ClipRect {
    let (p_min_x, p_min_y, p_max_x, p_max_y) = parent_bounds;
    if !is_valid_positive_rect(rect) {
        return ClipRect {
            min_x: 0,
            min_y: 0,
            max_x: 0,
            max_y: 0,
            x0: 0.0,
            y0: 0.0,
            x1: 0.0,
            y1: 0.0,
            radii: NormalizedRadii::default(),
            needs_shape_eval: false,
            to_local: None,
        };
    }

    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.x + rect.width;
    let y1 = rect.y + rect.height;

    let min_x = clamp_to_u32_range(x0.floor(), p_max_x).max(p_min_x);
    let min_y = clamp_to_u32_range(y0.floor(), p_max_y).max(p_min_y);
    let max_x = clamp_to_u32_range(x1.ceil(), p_max_x).min(p_max_x);
    let max_y = clamp_to_u32_range(y1.ceil(), p_max_y).min(p_max_y);

    let (min_x, max_x) = if min_x < max_x {
        (min_x, max_x)
    } else {
        (0, 0)
    };
    let (min_y, max_y) = if min_y < max_y {
        (min_y, max_y)
    } else {
        (0, 0)
    };

    let norm_radii = NormalizedRadii::from_border_radii(radii, rect.width, rect.height);
    let needs_shape_eval = !norm_radii.is_zero() || !is_integer_rect(rect);

    ClipRect {
        min_x,
        min_y,
        max_x,
        max_y,
        x0,
        y0,
        x1,
        y1,
        radii: norm_radii,
        needs_shape_eval,
        to_local: None,
    }
}

fn fill_rect(
    fb: &mut Framebuffer,
    rect: Rect,
    color: Color,
    radii: BorderRadii,
    opacity: f32,
    clip_stack: &[ClipRect],
    clip_bounds: (u32, u32, u32, u32),
) {
    if opacity <= 0.0 || color.a == 0 || !is_valid_positive_rect(rect) {
        return;
    }

    let Some((start_x, start_y, end_x, end_y)) = intersect_rect_with_clip(rect, clip_bounds) else {
        return;
    };

    let norm_radii = NormalizedRadii::from_border_radii(radii, rect.width, rect.height);
    let has_complex_clip = clip_stack.iter().any(|c| c.needs_shape_eval);
    let aligned_rect = is_integer_rect(rect);

    if norm_radii.is_zero() && aligned_rect && !has_complex_clip {
        fill_aligned_span(fb, start_x, start_y, end_x, end_y, color, opacity);
        return;
    }

    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.x + rect.width;
    let y1 = rect.y + rect.height;
    let width_usize = fb.width as usize;

    let top_band_y = y0 + norm_radii.tl.max(norm_radii.tr);
    let bot_band_y = y1 - norm_radii.bl.max(norm_radii.br);
    let left_band_x = x0 + norm_radii.tl.max(norm_radii.bl);
    let right_band_x = x1 - norm_radii.tr.max(norm_radii.br);

    for py in start_y..end_y {
        let row_offset = py as usize * width_usize;
        let fy0 = py as f32;
        let fy1 = (py + 1) as f32;

        // The pixels of this row the shape and every clip cover whole get a plain fill;
        // the rest are tested one by one.
        let (mut inner_sx, mut inner_ex) = (start_x, start_x);
        if fy0 >= y0 && fy1 <= y1 {
            let (safe_x0, safe_x1) = if fy0 >= top_band_y && fy1 <= bot_band_y {
                (x0, x1)
            } else {
                (left_band_x, right_band_x)
            };
            if safe_x1 > safe_x0 {
                inner_sx =
                    (safe_x0.ceil() as i64).clamp(i64::from(start_x), i64::from(end_x)) as u32;
                inner_ex =
                    (safe_x1.floor() as i64).clamp(i64::from(inner_sx), i64::from(end_x)) as u32;
            }
        }
        if has_complex_clip && inner_sx < inner_ex {
            (inner_sx, inner_ex) = clips_covered_span(clip_stack, py, inner_sx, inner_ex);
        }
        let ranges = if inner_sx < inner_ex {
            fill_aligned_span(fb, inner_sx, py, inner_ex, py + 1, color, opacity);
            [start_x..inner_sx, inner_ex..end_x]
        } else {
            [start_x..end_x, end_x..end_x]
        };
        for range in ranges {
            for px in range {
                fill_rounded_pixel(
                    &mut fb.pixels[(row_offset + px as usize) * 4..][..4],
                    px,
                    fy0,
                    x0,
                    y0,
                    x1,
                    y1,
                    norm_radii,
                    color,
                    opacity,
                    has_complex_clip,
                    clip_stack,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn fill_rounded_pixel(
    dst: &mut [u8],
    px: u32,
    fy0: f32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    norm_radii: NormalizedRadii,
    color: Color,
    opacity: f32,
    has_complex_clip: bool,
    clip_stack: &[ClipRect],
) {
    let fx0 = px as f32;
    let fx1 = (px + 1) as f32;
    let fy1 = fy0 + 1.0;

    let shape_all_in = point_in_rounded_rect(fx0, fy0, x0, y0, x1, y1, norm_radii)
        && point_in_rounded_rect(fx1, fy0, x0, y0, x1, y1, norm_radii)
        && point_in_rounded_rect(fx0, fy1, x0, y0, x1, y1, norm_radii)
        && point_in_rounded_rect(fx1, fy1, x0, y0, x1, y1, norm_radii);
    let clip_all_in = !has_complex_clip || all_clips_cover_pixel(clip_stack, px, fy0 as u32);

    let cov = if shape_all_in && clip_all_in {
        1.0
    } else {
        let mut hits = 0u32;
        for sy_off in SUBPIXEL_OFFSETS {
            let sy = fy0 + sy_off;
            for sx_off in SUBPIXEL_OFFSETS {
                let sx = fx0 + sx_off;
                if point_in_rounded_rect(sx, sy, x0, y0, x1, y1, norm_radii)
                    && (!has_complex_clip || all_clips_contain_point(clip_stack, sx, sy))
                {
                    hits += 1;
                }
            }
        }
        if hits == 0 {
            return;
        }
        hits as f32 / 16.0
    };

    blend_pixel(dst, color, opacity * cov);
}

#[allow(clippy::too_many_arguments)]
fn stroke_border(
    fb: &mut Framebuffer,
    rect: Rect,
    widths: BorderWidths,
    color: Color,
    radii: BorderRadii,
    opacity: f32,
    clip_stack: &[ClipRect],
    clip_bounds: (u32, u32, u32, u32),
) {
    if opacity <= 0.0 || color.a == 0 || !is_valid_positive_rect(rect) {
        return;
    }

    let w = SanitizedWidths::from_border_widths(widths);
    if w.is_zero() {
        return;
    }

    let Some((start_x, start_y, end_x, end_y)) = intersect_rect_with_clip(rect, clip_bounds) else {
        return;
    };

    let norm_radii = NormalizedRadii::from_border_radii(radii, rect.width, rect.height);
    let has_complex_clip = clip_stack.iter().any(|c| c.needs_shape_eval);

    // Fast path for axis-aligned rectangular borders with zero radii.
    if norm_radii.is_zero() && is_integer_rect(rect) && w.is_integer_aligned() && !has_complex_clip
    {
        let top_h = w.top.min(rect.height);
        let bot_h = w.bottom.min((rect.height - top_h).max(0.0));
        let mid_h = (rect.height - top_h - bot_h).max(0.0);

        if top_h > 0.0 {
            let top_rect = Rect::new(rect.x, rect.y, rect.width, top_h);
            if let Some((sx, sy, ex, ey)) = intersect_rect_with_clip(top_rect, clip_bounds) {
                fill_aligned_span(fb, sx, sy, ex, ey, color, opacity);
            }
        }
        if bot_h > 0.0 {
            let bot_rect = Rect::new(rect.x, rect.y + rect.height - bot_h, rect.width, bot_h);
            if let Some((sx, sy, ex, ey)) = intersect_rect_with_clip(bot_rect, clip_bounds) {
                fill_aligned_span(fb, sx, sy, ex, ey, color, opacity);
            }
        }
        if mid_h > 0.0 {
            let left_w = w.left.min(rect.width);
            let right_w = w.right.min((rect.width - left_w).max(0.0));
            if left_w > 0.0 {
                let left_rect = Rect::new(rect.x, rect.y + top_h, left_w, mid_h);
                if let Some((sx, sy, ex, ey)) = intersect_rect_with_clip(left_rect, clip_bounds) {
                    fill_aligned_span(fb, sx, sy, ex, ey, color, opacity);
                }
            }
            if right_w > 0.0 {
                let right_rect = Rect::new(
                    rect.x + rect.width - right_w,
                    rect.y + top_h,
                    right_w,
                    mid_h,
                );
                if let Some((sx, sy, ex, ey)) = intersect_rect_with_clip(right_rect, clip_bounds) {
                    fill_aligned_span(fb, sx, sy, ex, ey, color, opacity);
                }
            }
        }
        return;
    }

    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.x + rect.width;
    let y1 = rect.y + rect.height;

    let ix0 = x0 + w.left;
    let iy0 = y0 + w.top;
    let ix1 = x1 - w.right;
    let iy1 = y1 - w.bottom;
    let has_inner_hole = ix0 < ix1 && iy0 < iy1;
    let inner_radii = InnerCornerRadii::from_outer(norm_radii, w);
    let width_usize = fb.width as usize;

    let hole_y_top = iy0 + inner_radii.tl.ry.max(inner_radii.tr.ry);
    let hole_y_bot = iy1 - inner_radii.bl.ry.max(inner_radii.br.ry);
    let hole_x_left = (ix0.ceil() as i64).clamp(i64::from(start_x), i64::from(end_x)) as u32;
    let hole_x_right = (ix1.floor() as i64).clamp(i64::from(hole_x_left), i64::from(end_x)) as u32;

    for py in start_y..end_y {
        let row_offset = py as usize * width_usize;
        let fy0 = py as f32;
        let fy1 = (py + 1) as f32;

        let ranges = if has_inner_hole
            && fy0 >= hole_y_top
            && fy1 <= hole_y_bot
            && hole_x_left < hole_x_right
        {
            [start_x..hole_x_left, hole_x_right..end_x]
        } else {
            [start_x..end_x, end_x..end_x]
        };

        for range in ranges {
            for px in range {
                let fx0 = px as f32;
                let fx1 = (px + 1) as f32;

                if has_inner_hole
                    && point_in_elliptical_rounded_rect(fx0, fy0, ix0, iy0, ix1, iy1, inner_radii)
                    && point_in_elliptical_rounded_rect(fx1, fy0, ix0, iy0, ix1, iy1, inner_radii)
                    && point_in_elliptical_rounded_rect(fx0, fy1, ix0, iy0, ix1, iy1, inner_radii)
                    && point_in_elliptical_rounded_rect(fx1, fy1, ix0, iy0, ix1, iy1, inner_radii)
                {
                    continue;
                }

                let mut hits = 0u32;
                for sy_off in SUBPIXEL_OFFSETS {
                    let sy = fy0 + sy_off;
                    for sx_off in SUBPIXEL_OFFSETS {
                        let sx = fx0 + sx_off;
                        let in_outer = point_in_rounded_rect(sx, sy, x0, y0, x1, y1, norm_radii);
                        if !in_outer {
                            continue;
                        }
                        let in_inner = has_inner_hole
                            && point_in_elliptical_rounded_rect(
                                sx,
                                sy,
                                ix0,
                                iy0,
                                ix1,
                                iy1,
                                inner_radii,
                            );
                        if !in_inner
                            && (!has_complex_clip || all_clips_contain_point(clip_stack, sx, sy))
                        {
                            hits += 1;
                        }
                    }
                }
                if hits == 0 {
                    continue;
                }

                let cov = hits as f32 / 16.0;
                let idx = (row_offset + px as usize) * 4;
                blend_pixel(&mut fb.pixels[idx..idx + 4], color, opacity * cov);
            }
        }
    }
}

/// The glyphs of a run.
fn glyph_run(
    list: &DisplayList,
    glyph_start: u32,
    glyph_count: u32,
) -> Result<&[PositionedGlyph], LumenError> {
    let start = glyph_start as usize;
    let count = glyph_count as usize;
    let Some(end) = start.checked_add(count) else {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::RasterCpu,
            "GLYPH_RUN_OUT_OF_BOUNDS",
            format!("glyph run overflow: start={glyph_start}, count={glyph_count}"),
        ));
    };
    list.glyphs.get(start..end).ok_or_else(|| {
        record(
            ErrorTier::Medium,
            Subsystem::RasterCpu,
            "GLYPH_RUN_OUT_OF_BOUNDS",
            format!(
                "glyph run {start}..{end} out of bounds for {} positioned glyphs",
                list.glyphs.len()
            ),
        )
    })
}

/// Checks that a glyph's bitmap has the size it says.
fn check_coverage(glyph: &PositionedGlyph) -> Result<(), LumenError> {
    let expected = (glyph.width as usize).checked_mul(glyph.height as usize);
    if expected == Some(glyph.coverage.len()) {
        return Ok(());
    }
    Err(record(
        ErrorTier::Medium,
        Subsystem::RasterCpu,
        "INVALID_GLYPH_COVERAGE",
        format!(
            "glyph coverage length {} does not match {}x{}",
            glyph.coverage.len(),
            glyph.width,
            glyph.height
        ),
    ))
}

/// Draws a run of glyphs moved by `by`.
#[allow(clippy::too_many_arguments)]
fn draw_glyph_run(
    fb: &mut Framebuffer,
    list: &DisplayList,
    (glyph_start, glyph_count): (u32, u32),
    by: (f32, f32),
    color: Color,
    opacity: f32,
    clip_stack: &[ClipRect],
    clip_bounds: (u32, u32, u32, u32),
) -> Result<(), LumenError> {
    let glyphs = glyph_run(list, glyph_start, glyph_count)?;

    if opacity <= 0.0 || color.a == 0 {
        return Ok(());
    }

    let (clip_min_x, clip_min_y, clip_max_x, clip_max_y) = clip_bounds;
    let has_complex_clip = clip_stack.iter().any(|c| c.needs_shape_eval);
    let fb_width = fb.width as usize;

    for glyph in glyphs {
        check_coverage(glyph)?;

        if glyph.width == 0 || glyph.height == 0 || !glyph.x.is_finite() || !glyph.y.is_finite() {
            continue;
        }

        let gx0 = ((glyph.x + by.0).round() as i64) + i64::from(glyph.bearing_x);
        let gy0 = ((glyph.y + by.1).round() as i64) - i64::from(glyph.bearing_y);
        let gx1 = gx0.saturating_add(i64::from(glyph.width));
        let gy1 = gy0.saturating_add(i64::from(glyph.height));

        let vis_x0 = gx0.max(i64::from(clip_min_x));
        let vis_y0 = gy0.max(i64::from(clip_min_y));
        let vis_x1 = gx1.min(i64::from(clip_max_x));
        let vis_y1 = gy1.min(i64::from(clip_max_y));

        if vis_x0 >= vis_x1 || vis_y0 >= vis_y1 {
            continue;
        }

        let gw = glyph.width as usize;
        for py in vis_y0..vis_y1 {
            let ly = (py - gy0) as usize;
            let row_offset = py as usize * fb_width;
            let cov_row = ly * gw;
            let (covered_x0, covered_x1) = if has_complex_clip {
                let (a, b) =
                    clips_covered_span(clip_stack, py as u32, vis_x0 as u32, vis_x1 as u32);
                (i64::from(a), i64::from(b))
            } else {
                (vis_x0, vis_x1)
            };

            for px in vis_x0..vis_x1 {
                let lx = (px - gx0) as usize;
                let cov_u8 = glyph.coverage[cov_row + lx];
                if cov_u8 == 0 {
                    continue;
                }

                let clip_cov = if (covered_x0..covered_x1).contains(&px) {
                    1.0
                } else {
                    pixel_clip_coverage(clip_stack, px as u32, py as u32)
                };
                if clip_cov <= 0.0 {
                    continue;
                }

                let glyph_cov = f32::from(cov_u8) / 255.0;
                let idx = (row_offset + px as usize) * 4;
                blend_pixel(
                    &mut fb.pixels[idx..idx + 4],
                    color,
                    opacity * glyph_cov * clip_cov,
                );
            }
        }
    }

    Ok(())
}

/// Checks that an image has the pixels its size asks for.
fn check_image(width: u32, height: u32, rgba_pixels: &[u8]) -> Result<(), LumenError> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4));
    if expected == Some(rgba_pixels.len()) {
        return Ok(());
    }
    Err(record(
        ErrorTier::Medium,
        Subsystem::RasterCpu,
        "INVALID_IMAGE_PIXELS",
        format!(
            "image buffer length {} does not match {width}x{height} RGBA",
            rgba_pixels.len()
        ),
    ))
}

#[allow(clippy::too_many_arguments)]
fn draw_image(
    fb: &mut Framebuffer,
    rect: Rect,
    src_width: u32,
    src_height: u32,
    rgba_pixels: &[u8],
    opacity: f32,
    clip_stack: &[ClipRect],
    clip_bounds: (u32, u32, u32, u32),
) -> Result<(), LumenError> {
    check_image(src_width, src_height, rgba_pixels)?;

    if opacity <= 0.0 || src_width == 0 || src_height == 0 || !is_valid_positive_rect(rect) {
        return Ok(());
    }

    let Some((start_x, start_y, end_x, end_y)) = intersect_rect_with_clip(rect, clip_bounds) else {
        return Ok(());
    };

    let has_complex_clip = clip_stack.iter().any(|c| c.needs_shape_eval);
    let aligned_rect = is_integer_rect(rect);
    let fb_width = fb.width as usize;
    let sw_f = src_width as f32;
    let sh_f = src_height as f32;
    let sw_usize = src_width as usize;
    let max_sx = (src_width - 1) as usize;
    let max_sy = (src_height - 1) as usize;

    for py in start_y..end_y {
        let row_offset = py as usize * fb_width;
        let fy0 = py as f32;
        let v = ((fy0 + 0.5) - rect.y) / rect.height;
        let sy_f = (v * sh_f - 0.5).clamp(0.0, max_sy as f32);
        let y0 = sy_f.floor() as usize;
        let y1 = (y0 + 1).min(max_sy);
        let wy = sy_f - y0 as f32;
        let inv_wy = 1.0 - wy;

        // Pixels of this row inside the image's rectangle and every clip are covered whole.
        let (mut full_sx, mut full_ex) = (start_x, start_x);
        if covered_spans_enabled() && fy0 >= rect.y && fy0 + 1.0 <= rect.y + rect.height {
            full_sx = (rect.x.ceil() as i64).clamp(i64::from(start_x), i64::from(end_x)) as u32;
            full_ex = ((rect.x + rect.width).floor() as i64)
                .clamp(i64::from(full_sx), i64::from(end_x)) as u32;
            if has_complex_clip && full_sx < full_ex {
                (full_sx, full_ex) = clips_covered_span(clip_stack, py, full_sx, full_ex);
            }
        }

        for px in start_x..end_x {
            let fx0 = px as f32;
            let rect_cov = if (full_sx..full_ex).contains(&px)
                || (aligned_rect
                    && (!has_complex_clip || all_clips_cover_pixel(clip_stack, px, py)))
            {
                1.0
            } else {
                let mut hits = 0u32;
                let rx0 = rect.x;
                let ry0 = rect.y;
                let rx1 = rect.x + rect.width;
                let ry1 = rect.y + rect.height;
                for sy_off in SUBPIXEL_OFFSETS {
                    let sy = fy0 + sy_off;
                    for sx_off in SUBPIXEL_OFFSETS {
                        let sx = fx0 + sx_off;
                        if sx >= rx0
                            && sx <= rx1
                            && sy >= ry0
                            && sy <= ry1
                            && (!has_complex_clip || all_clips_contain_point(clip_stack, sx, sy))
                        {
                            hits += 1;
                        }
                    }
                }
                if hits == 0 {
                    continue;
                }
                hits as f32 / 16.0
            };

            let u = ((fx0 + 0.5) - rect.x) / rect.width;
            let sx_f = (u * sw_f - 0.5).clamp(0.0, max_sx as f32);
            let x0 = sx_f.floor() as usize;
            let x1 = (x0 + 1).min(max_sx);
            let wx = sx_f - x0 as f32;
            let inv_wx = 1.0 - wx;

            let i00 = (y0 * sw_usize + x0) * 4;
            let i10 = (y0 * sw_usize + x1) * 4;
            let i01 = (y1 * sw_usize + x0) * 4;
            let i11 = (y1 * sw_usize + x1) * 4;

            let w00 = inv_wx * inv_wy;
            let w10 = wx * inv_wy;
            let w01 = inv_wx * wy;
            let w11 = wx * wy;

            let (pr, pg, pb, pa) = sample_premultiplied_bilinear(
                &rgba_pixels[i00..i00 + 4],
                &rgba_pixels[i10..i10 + 4],
                &rgba_pixels[i01..i01 + 4],
                &rgba_pixels[i11..i11 + 4],
                w00,
                w10,
                w01,
                w11,
            );

            let factor = opacity * rect_cov;
            let idx = (row_offset + px as usize) * 4;
            blend_premultiplied(
                &mut fb.pixels[idx..idx + 4],
                pr * factor,
                pg * factor,
                pb * factor,
                pa * factor,
            );
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn sample_premultiplied_bilinear(
    p00: &[u8],
    p10: &[u8],
    p01: &[u8],
    p11: &[u8],
    w00: f32,
    w10: f32,
    w01: f32,
    w11: f32,
) -> (f32, f32, f32, f32) {
    let a00 = f32::from(p00[3]) / 255.0;
    let a10 = f32::from(p10[3]) / 255.0;
    let a01 = f32::from(p01[3]) / 255.0;
    let a11 = f32::from(p11[3]) / 255.0;

    let pr = f32::from(p00[0]) * a00 * w00
        + f32::from(p10[0]) * a10 * w10
        + f32::from(p01[0]) * a01 * w01
        + f32::from(p11[0]) * a11 * w11;
    let pg = f32::from(p00[1]) * a00 * w00
        + f32::from(p10[1]) * a10 * w10
        + f32::from(p01[1]) * a01 * w01
        + f32::from(p11[1]) * a11 * w11;
    let pb = f32::from(p00[2]) * a00 * w00
        + f32::from(p10[2]) * a10 * w10
        + f32::from(p01[2]) * a01 * w01
        + f32::from(p11[2]) * a11 * w11;
    let pa = a00 * w00 + a10 * w10 + a01 * w01 + a11 * w11;

    (pr, pg, pb, pa)
}

fn fill_aligned_span(
    fb: &mut Framebuffer,
    start_x: u32,
    start_y: u32,
    end_x: u32,
    end_y: u32,
    color: Color,
    opacity: f32,
) {
    let width = fb.width as usize;
    let solid = color.a == 255 && opacity >= 1.0;
    let rgba = [color.r, color.g, color.b, 255];

    for py in start_y..end_y {
        let row_start = (py as usize * width + start_x as usize) * 4;
        let row_end = (py as usize * width + end_x as usize) * 4;
        let slice = &mut fb.pixels[row_start..row_end];
        if solid {
            for px in slice.as_chunks_mut::<4>().0 {
                px.copy_from_slice(&rgba);
            }
        } else {
            for px in slice.as_chunks_mut::<4>().0 {
                blend_pixel(px, color, opacity);
            }
        }
    }
}

#[inline(always)]
fn all_clips_cover_pixel(clip_stack: &[ClipRect], px: u32, py: u32) -> bool {
    clip_stack
        .iter()
        .all(|c| !c.needs_shape_eval || c.covers_pixel(px, py))
}

#[inline(always)]
fn all_clips_contain_point(clip_stack: &[ClipRect], x: f32, y: f32) -> bool {
    clip_stack
        .iter()
        .all(|c| !c.needs_shape_eval || c.contains_point(x, y))
}

fn pixel_clip_coverage(clip_stack: &[ClipRect], px: u32, py: u32) -> f32 {
    if all_clips_cover_pixel(clip_stack, px, py) {
        return 1.0;
    }
    let fx0 = px as f32;
    let fy0 = py as f32;
    let mut hits = 0u32;
    for sy_off in SUBPIXEL_OFFSETS {
        let sy = fy0 + sy_off;
        for sx_off in SUBPIXEL_OFFSETS {
            let sx = fx0 + sx_off;
            if all_clips_contain_point(clip_stack, sx, sy) {
                hits += 1;
            }
        }
    }
    hits as f32 / 16.0
}

#[inline(always)]
fn point_in_rounded_rect(
    x: f32,
    y: f32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    r: NormalizedRadii,
) -> bool {
    if x < x0 || x > x1 || y < y0 || y > y1 {
        return false;
    }
    if r.tl > 0.0 && x < x0 + r.tl && y < y0 + r.tl {
        let dx = (x0 + r.tl) - x;
        let dy = (y0 + r.tl) - y;
        if dx * dx + dy * dy > r.tl * r.tl {
            return false;
        }
    }
    if r.tr > 0.0 && x > x1 - r.tr && y < y0 + r.tr {
        let dx = x - (x1 - r.tr);
        let dy = (y0 + r.tr) - y;
        if dx * dx + dy * dy > r.tr * r.tr {
            return false;
        }
    }
    if r.br > 0.0 && x > x1 - r.br && y > y1 - r.br {
        let dx = x - (x1 - r.br);
        let dy = y - (y1 - r.br);
        if dx * dx + dy * dy > r.br * r.br {
            return false;
        }
    }
    if r.bl > 0.0 && x < x0 + r.bl && y > y1 - r.bl {
        let dx = (x0 + r.bl) - x;
        let dy = y - (y1 - r.bl);
        if dx * dx + dy * dy > r.bl * r.bl {
            return false;
        }
    }
    true
}

fn point_in_elliptical_rounded_rect(
    x: f32,
    y: f32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    c: InnerCornerRadii,
) -> bool {
    if x < x0 || x > x1 || y < y0 || y > y1 {
        return false;
    }
    if c.tl.rx > 0.0 && c.tl.ry > 0.0 && x < x0 + c.tl.rx && y < y0 + c.tl.ry {
        let nx = ((x0 + c.tl.rx) - x) / c.tl.rx;
        let ny = ((y0 + c.tl.ry) - y) / c.tl.ry;
        if nx * nx + ny * ny > 1.0 {
            return false;
        }
    }
    if c.tr.rx > 0.0 && c.tr.ry > 0.0 && x > x1 - c.tr.rx && y < y0 + c.tr.ry {
        let nx = (x - (x1 - c.tr.rx)) / c.tr.rx;
        let ny = ((y0 + c.tr.ry) - y) / c.tr.ry;
        if nx * nx + ny * ny > 1.0 {
            return false;
        }
    }
    if c.br.rx > 0.0 && c.br.ry > 0.0 && x > x1 - c.br.rx && y > y1 - c.br.ry {
        let nx = (x - (x1 - c.br.rx)) / c.br.rx;
        let ny = (y - (y1 - c.br.ry)) / c.br.ry;
        if nx * nx + ny * ny > 1.0 {
            return false;
        }
    }
    if c.bl.rx > 0.0 && c.bl.ry > 0.0 && x < x0 + c.bl.rx && y > y1 - c.bl.ry {
        let nx = ((x0 + c.bl.rx) - x) / c.bl.rx;
        let ny = (y - (y1 - c.bl.ry)) / c.bl.ry;
        if nx * nx + ny * ny > 1.0 {
            return false;
        }
    }
    true
}

#[inline(always)]
fn blend_pixel(dst: &mut [u8], color: Color, eff_alpha: f32) {
    let src_a = (f32::from(color.a) / 255.0) * eff_alpha;
    if src_a <= 0.0 || !src_a.is_finite() {
        return;
    }
    if src_a >= 1.0 {
        dst[0] = color.r;
        dst[1] = color.g;
        dst[2] = color.b;
        dst[3] = 255;
        return;
    }

    let inv_src_a = 1.0 - src_a;
    if dst[3] == 255 {
        dst[0] = (f32::from(color.r) * src_a + f32::from(dst[0]) * inv_src_a)
            .round()
            .clamp(0.0, 255.0) as u8;
        dst[1] = (f32::from(color.g) * src_a + f32::from(dst[1]) * inv_src_a)
            .round()
            .clamp(0.0, 255.0) as u8;
        dst[2] = (f32::from(color.b) * src_a + f32::from(dst[2]) * inv_src_a)
            .round()
            .clamp(0.0, 255.0) as u8;
        dst[3] = 255;
        return;
    }

    let dst_a = f32::from(dst[3]) / 255.0;
    let out_a = src_a + dst_a * inv_src_a;
    if out_a <= 1e-6 {
        dst[0] = 0;
        dst[1] = 0;
        dst[2] = 0;
        dst[3] = 0;
        return;
    }

    let dst_weight = dst_a * inv_src_a;
    dst[0] = ((f32::from(color.r) * src_a + f32::from(dst[0]) * dst_weight) / out_a)
        .round()
        .clamp(0.0, 255.0) as u8;
    dst[1] = ((f32::from(color.g) * src_a + f32::from(dst[1]) * dst_weight) / out_a)
        .round()
        .clamp(0.0, 255.0) as u8;
    dst[2] = ((f32::from(color.b) * src_a + f32::from(dst[2]) * dst_weight) / out_a)
        .round()
        .clamp(0.0, 255.0) as u8;
    dst[3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
}

#[inline(always)]
fn blend_premultiplied(dst: &mut [u8], pr: f32, pg: f32, pb: f32, src_a: f32) {
    if src_a <= 0.0 || !src_a.is_finite() {
        return;
    }
    if src_a >= 1.0 {
        dst[0] = pr.round().clamp(0.0, 255.0) as u8;
        dst[1] = pg.round().clamp(0.0, 255.0) as u8;
        dst[2] = pb.round().clamp(0.0, 255.0) as u8;
        dst[3] = 255;
        return;
    }

    let inv_src_a = 1.0 - src_a;
    if dst[3] == 255 {
        dst[0] = (pr + f32::from(dst[0]) * inv_src_a)
            .round()
            .clamp(0.0, 255.0) as u8;
        dst[1] = (pg + f32::from(dst[1]) * inv_src_a)
            .round()
            .clamp(0.0, 255.0) as u8;
        dst[2] = (pb + f32::from(dst[2]) * inv_src_a)
            .round()
            .clamp(0.0, 255.0) as u8;
        dst[3] = 255;
        return;
    }

    let dst_a = f32::from(dst[3]) / 255.0;
    let out_a = src_a + dst_a * inv_src_a;
    if out_a <= 1e-6 {
        dst[0] = 0;
        dst[1] = 0;
        dst[2] = 0;
        dst[3] = 0;
        return;
    }

    let dst_weight = dst_a * inv_src_a;
    dst[0] = ((pr + f32::from(dst[0]) * dst_weight) / out_a)
        .round()
        .clamp(0.0, 255.0) as u8;
    dst[1] = ((pg + f32::from(dst[1]) * dst_weight) / out_a)
        .round()
        .clamp(0.0, 255.0) as u8;
    dst[2] = ((pb + f32::from(dst[2]) * dst_weight) / out_a)
        .round()
        .clamp(0.0, 255.0) as u8;
    dst[3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
}

fn intersect_rect_with_clip(
    rect: Rect,
    clip_bounds: (u32, u32, u32, u32),
) -> Option<(u32, u32, u32, u32)> {
    let (c_min_x, c_min_y, c_max_x, c_max_y) = clip_bounds;
    if c_min_x >= c_max_x || c_min_y >= c_max_y {
        return None;
    }

    let rx0 = rect.x.floor();
    let ry0 = rect.y.floor();
    let rx1 = (rect.x + rect.width).ceil();
    let ry1 = (rect.y + rect.height).ceil();

    let sx = clamp_to_u32_range(rx0, c_max_x).max(c_min_x);
    let sy = clamp_to_u32_range(ry0, c_max_y).max(c_min_y);
    let ex = clamp_to_u32_range(rx1, c_max_x).min(c_max_x);
    let ey = clamp_to_u32_range(ry1, c_max_y).min(c_max_y);

    if sx < ex && sy < ey {
        Some((sx, sy, ex, ey))
    } else {
        None
    }
}

fn is_valid_positive_rect(rect: Rect) -> bool {
    rect.x.is_finite()
        && rect.y.is_finite()
        && rect.width.is_finite()
        && rect.height.is_finite()
        && rect.width > 0.0
        && rect.height > 0.0
}

fn sanitize_non_neg(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 {
        v
    } else {
        0.0
    }
}

fn is_integer(v: f32) -> bool {
    v.is_finite() && (v - v.round()).abs() <= 1e-5
}

fn is_integer_rect(rect: Rect) -> bool {
    is_integer(rect.x) && is_integer(rect.y) && is_integer(rect.width) && is_integer(rect.height)
}

fn clamp_to_u32_range(v: f32, max: u32) -> u32 {
    if !v.is_finite() || v <= 0.0 {
        0
    } else if v >= max as f32 {
        max
    } else {
        v as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_display::{PositionedGlyph, SharedPixels};

    fn paint_with_spans(list: &DisplayList, limits: &ResourceLimits, spans: bool) -> Framebuffer {
        COVERED_SPANS.with(|c| c.set(spans));
        let fb = CpuRasterizer::new().paint(list, limits).unwrap();
        COVERED_SPANS.with(|c| c.set(true));
        fb
    }

    /// Fills, images and text inside rounded and fractional clips, at fractional positions:
    /// the cases where every pixel used to go through the coverage tests.
    fn shaped_clip_list(limits: &ResourceLimits) -> DisplayList {
        let mut list = DisplayList::new(96, 80, Color::WHITE);
        let mut push = |item| list.push_item(item, limits).unwrap();
        push(DisplayItem::PushClip {
            rect: Rect::new(3.4, 2.85, 88.3, 71.6),
            radii: BorderRadii {
                top_left: 12.0,
                top_right: 4.5,
                bottom_right: 20.0,
                bottom_left: 0.0,
            },
        });
        push(DisplayItem::FillRect {
            rect: Rect::new(0.0, 0.0, 96.0, 80.0),
            color: Color::rgba(20, 90, 200, 255),
            radii: BorderRadii::ZERO,
        });
        push(DisplayItem::PushClip {
            rect: Rect::new(10.25, 8.0, 70.0, 60.5),
            radii: BorderRadii::ZERO,
        });
        push(DisplayItem::PushOpacity { opacity: 0.7 });
        push(DisplayItem::FillRect {
            rect: Rect::new(5.5, 6.3, 60.2, 50.1),
            color: Color::rgba(240, 200, 10, 180),
            radii: BorderRadii {
                top_left: 6.0,
                top_right: 6.0,
                bottom_right: 6.0,
                bottom_left: 6.0,
            },
        });
        push(DisplayItem::PopOpacity);
        let pixels: Vec<u8> = (0..4 * 3 * 4)
            .map(|i| u8::try_from((i * 37) % 256).unwrap())
            .collect();
        push(DisplayItem::DrawImage {
            rect: Rect::new(14.6, 20.85, 61.3, 33.2),
            width: 4,
            height: 3,
            rgba_pixels: SharedPixels::new(pixels),
        });
        push(DisplayItem::DrawImage {
            rect: Rect::new(30.0, 30.0, 20.0, 20.0),
            width: 1,
            height: 2,
            rgba_pixels: SharedPixels::new(vec![255, 0, 0, 255, 0, 0, 255, 128]),
        });
        push(DisplayItem::PopClip);
        push(DisplayItem::StrokeBorder {
            rect: Rect::new(6.0, 5.0, 80.0, 66.0),
            widths: BorderWidths {
                top: 3.0,
                right: 3.0,
                bottom: 3.0,
                left: 3.0,
            },
            color: Color::rgba(0, 0, 0, 255),
            radii: BorderRadii::ZERO,
        });
        let start = u32::try_from(list.glyphs.len()).unwrap();
        for i in 0..6u16 {
            list.push_glyph(
                PositionedGlyph {
                    glyph_id: i,
                    codepoint: 'x',
                    x: 4.0 + f32::from(i) * 15.0,
                    y: 74.0,
                    font_size_px: 16.0,
                    width: 12,
                    height: 12,
                    bearing_x: 0,
                    bearing_y: 10,
                    coverage: (0..144)
                        .map(|v| u8::try_from((v * 7) % 256).unwrap())
                        .collect(),
                },
                limits,
            )
            .unwrap();
        }
        list.push_item(
            DisplayItem::DrawGlyphRun {
                glyph_start: start,
                glyph_count: 6,
                color: Color::rgba(10, 10, 10, 255),
            },
            limits,
        )
        .unwrap();
        list.push_item(DisplayItem::PopClip, limits).unwrap();
        list
    }

    #[test]
    fn covered_spans_paint_the_same_pixels_as_coverage_tests() {
        let limits = ResourceLimits::strict_for_tests();
        let list = shaped_clip_list(&limits);
        let fast = paint_with_spans(&list, &limits, true);
        let slow = paint_with_spans(&list, &limits, false);
        assert_eq!(fast.pixels, slow.pixels);
        // The clip's corners still cut the fill, and its inside is painted.
        assert_eq!(fast.pixel(4, 3), Some([255, 255, 255, 255]));
        assert_eq!(fast.pixel(50, 4), Some([20, 90, 200, 255]));
    }

    #[test]
    fn covered_span_stays_inside_rounded_corners() {
        let clip = build_clip_rect(
            Rect::new(0.5, 0.25, 40.0, 30.0),
            BorderRadii {
                top_left: 10.0,
                top_right: 10.0,
                bottom_right: 10.0,
                bottom_left: 10.0,
            },
            (0, 0, 64, 64),
        );
        for py in 0..40 {
            let (start, end) = clip.covered_span(py);
            for px in start..end {
                assert!(clip.covers_pixel(px, py), "pixel {px},{py}");
            }
        }
        // Rows outside the clip have no covered pixels; middle rows reach both edges.
        assert_eq!(clip.covered_span(0), (0, 0));
        assert_eq!(clip.covered_span(15), (1, 40));
    }
}
