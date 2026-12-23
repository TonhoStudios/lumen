//! Painting through a transform ([`DisplayItem::PushTransform`]).
//!
//! A transform that keeps rectangles upright, a zoom, turns each item into the same item
//! elsewhere, which the ordinary painting functions draw. Under any other, each pixel is taken
//! back through the inverse transform and tested against the item in its own coordinates, so
//! edges stay sharp at every angle and no layer is needed in between.

use lumen_display::{Affine, BorderRadii, BorderWidths, Color, DisplayItem, DisplayList};
use lumen_display::{Framebuffer, Rect};
use lumen_error::LumenError;

use super::{
    all_clips_contain_point, blend_pixel, blend_premultiplied, build_clip_rect, check_coverage,
    check_image, clips_covered_span, draw_glyph_run, draw_image, fill_aligned_span, fill_rect,
    glyph_run, intersect_rect_with_clip, is_valid_positive_rect, pixel_clip_coverage,
    point_in_elliptical_rounded_rect, point_in_rounded_rect, sample_premultiplied_bilinear,
    stroke_border, ClipRect, InnerCornerRadii, NormalizedRadii, SanitizedWidths, SUBPIXEL_OFFSETS,
};

/// Pixel bounds: left, top, right, bottom.
type Bounds = (u32, u32, u32, u32);

/// The transform items are painted through, from their coordinates to the viewport's.
#[derive(Debug, Clone, Copy)]
pub(super) struct Transform {
    matrix: Affine,
    /// `None` when the matrix flattens everything: nothing is drawn.
    inverse: Option<Affine>,
}

/// A rectangle by its edges, in an item's coordinates.
#[derive(Debug, Clone, Copy)]
struct Edges {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
}

impl Edges {
    fn of(rect: Rect) -> Self {
        let (x0, y0) = (f64::from(rect.x), f64::from(rect.y));
        Self {
            x0,
            y0,
            x1: x0 + f64::from(rect.width),
            y1: y0 + f64::from(rect.height),
        }
    }

    fn inset(self, left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            x0: self.x0 + f64::from(left),
            y0: self.y0 + f64::from(top),
            x1: self.x1 - f64::from(right),
            y1: self.y1 - f64::from(bottom),
        }
    }
}

/// The parts of a rounded rectangle free of its corners: without its left and right ends, and
/// without its top and bottom ends.
fn clear_of_corners(edges: Edges, radii: NormalizedRadii) -> [Edges; 2] {
    [
        edges.inset(radii.tl.max(radii.bl), 0.0, radii.tr.max(radii.br), 0.0),
        edges.inset(0.0, radii.tl.max(radii.tr), 0.0, radii.bl.max(radii.br)),
    ]
}

/// The pixels of row `py`, among `start..end`, that lie in `edges` once taken through
/// `inverse`: those lying in it whole, or with `touching`, those that may touch it.
fn row_span(
    inverse: Affine,
    edges: Edges,
    touching: bool,
    py: u32,
    (start, end): (u32, u32),
) -> (u32, u32) {
    let sign = if touching { 1.0 } else { -1.0 };
    // How far a pixel reaches from its middle along each axis of the item.
    let reach_x = sign * 0.5 * (inverse.a.abs() + inverse.c.abs());
    let reach_y = sign * 0.5 * (inverse.b.abs() + inverse.d.abs());
    let v = f64::from(py) + 0.5;
    let (mut low, mut high) = (f64::from(start) + 0.5, f64::from(end) - 0.5);
    for (step, offset, from, to) in [
        (
            inverse.a,
            inverse.c * v + inverse.e,
            edges.x0 - reach_x,
            edges.x1 + reach_x,
        ),
        (
            inverse.b,
            inverse.d * v + inverse.f,
            edges.y0 - reach_y,
            edges.y1 + reach_y,
        ),
    ] {
        if step.abs() < 1e-12 {
            if !(from..=to).contains(&offset) {
                return (start, start);
            }
            continue;
        }
        let (p, q) = ((from - offset) / step, (to - offset) / step);
        low = low.max(p.min(q));
        high = high.min(p.max(q));
    }
    // A pixel more, or less, against rounding is only sampled for nothing.
    let (first, last) = if touching {
        ((low - 0.5).floor(), (high - 0.5).ceil())
    } else {
        ((low - 0.5).ceil(), (high - 0.5).floor())
    };
    if first.partial_cmp(&last).is_none_or(|order| order.is_gt()) {
        return (start, start);
    }
    let first = (first.max(0.0) as u32).clamp(start, end);
    let last = ((last + 1.0).max(0.0) as u32).clamp(first, end);
    (first, last)
}

/// The pixels of row `py` that a clip rectangle drawn through a transform covers whole.
pub(super) fn clip_covered_span(clip: &ClipRect, inverse: Affine, py: u32) -> (u32, u32) {
    let edges = Edges {
        x0: f64::from(clip.x0),
        y0: f64::from(clip.y0),
        x1: f64::from(clip.x1),
        y1: f64::from(clip.y1),
    };
    longest_span(
        inverse,
        &clear_of_corners(edges, clip.radii),
        py,
        (clip.min_x, clip.max_x),
    )
}

fn longest_span(inverse: Affine, parts: &[Edges], py: u32, range: (u32, u32)) -> (u32, u32) {
    parts
        .iter()
        .map(|part| row_span(inverse, *part, false, py, range))
        .max_by_key(|(start, end)| end - start)
        .unwrap_or((range.0, range.0))
}

/// What painting an item needs besides the item.
struct Target<'a> {
    fb: &'a mut Framebuffer,
    opacity: f32,
    clips: &'a [ClipRect],
    bounds: Bounds,
}

impl Transform {
    /// `inner` seen through `outer`.
    pub(super) fn new(outer: Option<&Self>, inner: Affine) -> Self {
        let matrix = outer.map_or(inner, |outer| outer.matrix.then_inner(inner));
        Self {
            matrix,
            inverse: matrix.inverse(),
        }
    }

    /// `rect` and its radii in the viewport, when they are a rounded rectangle there too.
    fn upright(&self, rect: Rect, radii: BorderRadii) -> Option<(Rect, BorderRadii)> {
        let Affine { a, d, .. } = self.matrix;
        if !self.matrix.keeps_boxes() {
            return None;
        }
        let square = [
            radii.top_left,
            radii.top_right,
            radii.bottom_right,
            radii.bottom_left,
        ]
        .iter()
        .all(|radius| *radius <= 0.0);
        if !square && (a - d).abs() > 1e-6 * a.max(d) {
            return None;
        }
        let scaled = |radius: f32| (f64::from(radius) * a) as f32;
        Some((
            self.matrix.map_rect(rect),
            BorderRadii {
                top_left: scaled(radii.top_left),
                top_right: scaled(radii.top_right),
                bottom_right: scaled(radii.bottom_right),
                bottom_left: scaled(radii.bottom_left),
            },
        ))
    }

    /// The clip `rect` makes, inside `parent`.
    pub(super) fn clip(&self, rect: Rect, radii: BorderRadii, parent: Bounds) -> ClipRect {
        let nothing = Rect::new(0.0, 0.0, 0.0, 0.0);
        let Some(inverse) = self.inverse.filter(|_| is_valid_positive_rect(rect)) else {
            return build_clip_rect(nothing, BorderRadii::ZERO, parent);
        };
        if let Some((rect, radii)) = self.upright(rect, radii) {
            return build_clip_rect(rect, radii, parent);
        }
        let around = build_clip_rect(self.matrix.map_rect(rect), BorderRadii::ZERO, parent);
        ClipRect {
            x0: rect.x,
            y0: rect.y,
            x1: rect.x + rect.width,
            y1: rect.y + rect.height,
            radii: NormalizedRadii::from_border_radii(radii, rect.width, rect.height),
            needs_shape_eval: true,
            to_local: Some(inverse),
            ..around
        }
    }

    /// Paints `item`, one that draws something.
    pub(super) fn paint(
        &self,
        fb: &mut Framebuffer,
        list: &DisplayList,
        item: &DisplayItem,
        opacity: f32,
        clips: &[ClipRect],
        bounds: Bounds,
    ) -> Result<(), LumenError> {
        let Some(inverse) = self.inverse else {
            return Ok(());
        };
        let target = Target {
            fb,
            opacity,
            clips,
            bounds,
        };
        match item {
            DisplayItem::FillRect { rect, color, radii } => {
                if let Some((rect, radii)) = self.upright(*rect, *radii) {
                    fill_rect(target.fb, rect, *color, radii, opacity, clips, bounds);
                } else {
                    self.fill(target, inverse, *rect, *color, *radii);
                }
            }
            DisplayItem::StrokeBorder {
                rect,
                widths,
                color,
                radii,
            } => {
                if let Some((rect, radii)) = self.upright(*rect, *radii) {
                    let (sx, sy) = (self.matrix.a as f32, self.matrix.d as f32);
                    let widths = BorderWidths {
                        top: widths.top * sy,
                        right: widths.right * sx,
                        bottom: widths.bottom * sy,
                        left: widths.left * sx,
                    };
                    let fb = target.fb;
                    stroke_border(fb, rect, widths, *color, radii, opacity, clips, bounds);
                } else {
                    self.stroke(target, inverse, *rect, *widths, *color, *radii);
                }
            }
            DisplayItem::DrawGlyphRun {
                glyph_start,
                glyph_count,
                color,
            } => {
                let run = (*glyph_start, *glyph_count);
                if self.matrix.is_translation() {
                    let by = (self.matrix.e as f32, self.matrix.f as f32);
                    draw_glyph_run(target.fb, list, run, by, *color, opacity, clips, bounds)?;
                } else {
                    self.glyphs(target, inverse, list, run, *color)?;
                }
            }
            DisplayItem::DrawImage {
                rect,
                width,
                height,
                rgba_pixels,
            } => {
                let size = (*width, *height);
                if self.matrix.keeps_boxes() {
                    let rect = self.matrix.map_rect(*rect);
                    draw_image(
                        target.fb,
                        rect,
                        size.0,
                        size.1,
                        rgba_pixels,
                        opacity,
                        clips,
                        bounds,
                    )?;
                } else {
                    self.image(target, inverse, *rect, size, rgba_pixels)?;
                }
            }
            DisplayItem::PushClip { .. }
            | DisplayItem::PopClip
            | DisplayItem::PushOpacity { .. }
            | DisplayItem::PopOpacity
            | DisplayItem::PushTransform { .. }
            | DisplayItem::PopTransform => {}
        }
        Ok(())
    }

    /// Finds the pixels `rect` reaches in `bounds`. For each row, `whole` gets those lying in
    /// one of the `solid` parts and in every clip; `part` gets the others with how much of
    /// them is `inside`, when any is.
    #[allow(clippy::too_many_arguments)]
    fn cover(
        &self,
        inverse: Affine,
        rect: Rect,
        solid: &[Edges],
        clips: &[ClipRect],
        bounds: Bounds,
        inside: impl Fn(f32, f32) -> bool,
        mut paint: impl FnMut(u32, std::ops::Range<u32>, f32),
    ) {
        let Some((x0, y0, x1, y1)) = intersect_rect_with_clip(self.matrix.map_rect(rect), bounds)
        else {
            return;
        };
        let shaped_clip = clips.iter().any(|clip| clip.needs_shape_eval);
        let edges = Edges::of(rect);
        for py in y0..y1 {
            let (start, end) = row_span(inverse, edges, true, py, (x0, x1));
            if start >= end {
                continue;
            }
            let (mut from, mut to) = longest_span(inverse, solid, py, (start, end));
            if shaped_clip && from < to {
                (from, to) = clips_covered_span(clips, py, from, to);
            }
            if from < to {
                paint(py, from..to, 1.0);
            } else {
                (from, to) = (end, end);
            }
            for px in (start..from).chain(to..end) {
                let mut hits = 0u8;
                for sy in SUBPIXEL_OFFSETS.map(|offset| py as f32 + offset) {
                    for sx in SUBPIXEL_OFFSETS.map(|offset| px as f32 + offset) {
                        let (x, y) = inverse.apply(f64::from(sx), f64::from(sy));
                        if inside(x as f32, y as f32)
                            && (!shaped_clip || all_clips_contain_point(clips, sx, sy))
                        {
                            hits += 1;
                        }
                    }
                }
                if hits > 0 {
                    paint(py, px..px + 1, f32::from(hits) / 16.0);
                }
            }
        }
    }

    fn fill(
        &self,
        target: Target<'_>,
        inverse: Affine,
        rect: Rect,
        color: Color,
        radii: BorderRadii,
    ) {
        if target.opacity <= 0.0 || color.a == 0 || !is_valid_positive_rect(rect) {
            return;
        }
        let radii = NormalizedRadii::from_border_radii(radii, rect.width, rect.height);
        let (x1, y1) = (rect.x + rect.width, rect.y + rect.height);
        let Target {
            fb,
            opacity,
            clips,
            bounds,
        } = target;
        self.cover(
            inverse,
            rect,
            &clear_of_corners(Edges::of(rect), radii),
            clips,
            bounds,
            |x, y| point_in_rounded_rect(x, y, rect.x, rect.y, x1, y1, radii),
            |py, span, coverage| {
                let alpha = opacity * coverage;
                fill_aligned_span(fb, span.start, py, span.end, py + 1, color, alpha);
            },
        );
    }

    fn stroke(
        &self,
        target: Target<'_>,
        inverse: Affine,
        rect: Rect,
        widths: BorderWidths,
        color: Color,
        radii: BorderRadii,
    ) {
        let widths = SanitizedWidths::from_border_widths(widths);
        if target.opacity <= 0.0
            || color.a == 0
            || !is_valid_positive_rect(rect)
            || widths.is_zero()
        {
            return;
        }
        let radii = NormalizedRadii::from_border_radii(radii, rect.width, rect.height);
        let inner = InnerCornerRadii::from_outer(radii, widths);
        let (x1, y1) = (rect.x + rect.width, rect.y + rect.height);
        let (ix0, iy0) = (rect.x + widths.left, rect.y + widths.top);
        let (ix1, iy1) = (x1 - widths.right, y1 - widths.bottom);
        let hollow = ix0 < ix1 && iy0 < iy1;
        let inside = |x: f32, y: f32| {
            point_in_rounded_rect(x, y, rect.x, rect.y, x1, y1, radii)
                && !(hollow && point_in_elliptical_rounded_rect(x, y, ix0, iy0, ix1, iy1, inner))
        };
        let Target {
            fb,
            opacity,
            clips,
            bounds,
        } = target;
        let mut paint = |py: u32, span: std::ops::Range<u32>, coverage: f32| {
            let alpha = opacity * coverage;
            fill_aligned_span(fb, span.start, py, span.end, py + 1, color, alpha);
        };
        if !hollow {
            self.cover(inverse, rect, &[], clips, bounds, inside, &mut paint);
            return;
        }
        // Each row is painted on both sides of the hole, whose pixels need no test.
        let hole = Edges {
            x0: f64::from(ix0),
            y0: f64::from(iy0),
            x1: f64::from(ix1),
            y1: f64::from(iy1),
        };
        let hole = [
            hole.inset(
                inner.tl.rx.max(inner.bl.rx),
                0.0,
                inner.tr.rx.max(inner.br.rx),
                0.0,
            ),
            hole.inset(
                0.0,
                inner.tl.ry.max(inner.tr.ry),
                0.0,
                inner.bl.ry.max(inner.br.ry),
            ),
        ];
        let Some((left, top, right, bottom)) =
            intersect_rect_with_clip(self.matrix.map_rect(rect), bounds)
        else {
            return;
        };
        for py in top..bottom {
            let (from, to) = longest_span(inverse, &hole, py, (left, right));
            let sides = if from < to {
                [(left, from), (to, right)]
            } else {
                [(left, right), (right, right)]
            };
            for (start, end) in sides.into_iter().filter(|(start, end)| start < end) {
                let side = (start, py, end, py + 1);
                self.cover(inverse, rect, &[], clips, side, inside, &mut paint);
            }
        }
    }

    fn glyphs(
        &self,
        target: Target<'_>,
        inverse: Affine,
        list: &DisplayList,
        run: (u32, u32),
        color: Color,
    ) -> Result<(), LumenError> {
        let glyphs = glyph_run(list, run.0, run.1)?;
        if target.opacity <= 0.0 || color.a == 0 {
            return Ok(());
        }
        let shaped_clip = target.clips.iter().any(|clip| clip.needs_shape_eval);
        let row_len = target.fb.width as usize;
        for glyph in glyphs {
            check_coverage(glyph)?;
            if glyph.width == 0 || glyph.height == 0 {
                continue;
            }
            // Coverage fades out over the half pixel around the bitmap.
            let around = Rect::new(
                glyph.x + glyph.bearing_x as f32 - 0.5,
                glyph.y - glyph.bearing_y as f32 - 0.5,
                glyph.width as f32 + 1.0,
                glyph.height as f32 + 1.0,
            );
            if !is_valid_positive_rect(around) {
                continue;
            }
            let mapped = self.matrix.map_rect(around);
            let Some((x0, y0, x1, y1)) = intersect_rect_with_clip(mapped, target.bounds) else {
                continue;
            };
            let edges = Edges::of(around);
            let width = glyph.width as usize;
            let coverage_at = |column: i64, row: i64| -> f32 {
                let (Ok(column), Ok(row)) = (usize::try_from(column), usize::try_from(row)) else {
                    return 0.0;
                };
                if column >= width {
                    return 0.0;
                }
                let index = row.saturating_mul(width).saturating_add(column);
                glyph.coverage.get(index).map_or(0.0, |v| f32::from(*v))
            };
            for py in y0..y1 {
                let (start, end) = row_span(inverse, edges, true, py, (x0, x1));
                let (from, to) = if shaped_clip && start < end {
                    clips_covered_span(target.clips, py, start, end)
                } else {
                    (start, end)
                };
                for px in start..end {
                    let (x, y) = inverse.apply(f64::from(px) + 0.5, f64::from(py) + 0.5);
                    // From the middle of the bitmap's first pixel, half a pixel inside it.
                    let (x, y) = (x - edges.x0 - 1.0, y - edges.y0 - 1.0);
                    let (column, row) = (x.floor(), y.floor());
                    let (wx, wy) = ((x - column) as f32, (y - row) as f32);
                    let (column, row) = (column as i64, row as i64);
                    let above = coverage_at(column, row) * (1.0 - wx)
                        + coverage_at(column.saturating_add(1), row) * wx;
                    let below_row = row.saturating_add(1);
                    let below = coverage_at(column, below_row) * (1.0 - wx)
                        + coverage_at(column.saturating_add(1), below_row) * wx;
                    let coverage = above * (1.0 - wy) + below * wy;
                    if coverage <= 0.0 {
                        continue;
                    }
                    let shown = if (from..to).contains(&px) {
                        1.0
                    } else {
                        pixel_clip_coverage(target.clips, px, py)
                    };
                    let index = (py as usize * row_len + px as usize) * 4;
                    blend_pixel(
                        &mut target.fb.pixels[index..index + 4],
                        color,
                        target.opacity * (coverage / 255.0) * shown,
                    );
                }
            }
        }
        Ok(())
    }

    fn image(
        &self,
        target: Target<'_>,
        inverse: Affine,
        rect: Rect,
        (width, height): (u32, u32),
        pixels: &[u8],
    ) -> Result<(), LumenError> {
        check_image(width, height, pixels)?;
        if target.opacity <= 0.0 || width == 0 || height == 0 || !is_valid_positive_rect(rect) {
            return Ok(());
        }
        let edges = Edges::of(rect);
        let (x1, y1) = (rect.x + rect.width, rect.y + rect.height);
        let per_x = f64::from(width) / f64::from(rect.width);
        let per_y = f64::from(height) / f64::from(rect.height);
        let (last_column, last_row) = (width as usize - 1, height as usize - 1);
        let Target {
            fb,
            opacity,
            clips,
            bounds,
        } = target;
        let row_len = fb.width as usize;
        self.cover(
            inverse,
            rect,
            &[edges],
            clips,
            bounds,
            |x, y| x >= rect.x && x <= x1 && y >= rect.y && y <= y1,
            |py, span, coverage| {
                for px in span {
                    let (x, y) = inverse.apply(f64::from(px) + 0.5, f64::from(py) + 0.5);
                    let x = ((x - edges.x0) * per_x - 0.5).clamp(0.0, last_column as f64);
                    let y = ((y - edges.y0) * per_y - 0.5).clamp(0.0, last_row as f64);
                    let (column, row) = (x.floor() as usize, y.floor() as usize);
                    let (wx, wy) = ((x - x.floor()) as f32, (y - y.floor()) as f32);
                    let at = |column: usize, row: usize| {
                        let index =
                            (row.min(last_row) * width as usize + column.min(last_column)) * 4;
                        &pixels[index..index + 4]
                    };
                    let (r, g, b, a) = sample_premultiplied_bilinear(
                        at(column, row),
                        at(column + 1, row),
                        at(column, row + 1),
                        at(column + 1, row + 1),
                        (1.0 - wx) * (1.0 - wy),
                        wx * (1.0 - wy),
                        (1.0 - wx) * wy,
                        wx * wy,
                    );
                    let factor = opacity * coverage;
                    let index = (py as usize * row_len + px as usize) * 4;
                    blend_premultiplied(
                        &mut fb.pixels[index..index + 4],
                        r * factor,
                        g * factor,
                        b * factor,
                        a * factor,
                    );
                }
            },
        );
        Ok(())
    }
}
