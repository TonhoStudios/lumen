//! Outer `box-shadow` painting.
//!
//! An outer shadow is drawn only outside the element's border box (CSS
//! Backgrounds 3 §7.1.1): a transparent element does not show its own shadow
//! through itself. Sharp shadows without rounded corners become the rectangles
//! around the box, sharp rounded shadows that surround the box become a ring,
//! and every other shadow is rasterized with the border box knocked out.

use super::{
    bands, clamp_rounded_rect_radii, clamp_shadow_blur, distance_outside_rounded_rect,
    rect_intersects_viewport, sanitize_finite, shadow_radii, translate_rect,
    validate_raster_buffer, KeyBuilder, PaintCtx, RasterKind,
};
use lumen_display::{BorderRadii, BorderWidths, Color, DisplayItem, DisplayList, Rect};
use lumen_error::LumenError;

pub(super) fn emit_box_shadow(
    ctx: &mut PaintCtx<'_>,
    page_border_rect: Rect,
    border_radii: BorderRadii,
    bs: &lumen_css::BoxShadowSpec,
    scroll_x: f32,
    scroll_y: f32,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    if bs.inset || bs.color.a == 0 {
        return Ok(());
    }
    let blur = clamp_shadow_blur(ctx, bs.blur_radius);
    let offset_x = sanitize_finite(bs.offset_x);
    let offset_y = sanitize_finite(bs.offset_y);
    let spread = sanitize_finite(bs.spread_radius);

    let shadow = Rect::new(
        page_border_rect.x + offset_x - spread,
        page_border_rect.y + offset_y - spread,
        (page_border_rect.width + 2.0 * spread).max(0.0),
        (page_border_rect.height + 2.0 * spread).max(0.0),
    );
    if shadow.width <= 0.0 || shadow.height <= 0.0 {
        return Ok(());
    }
    let color = Color::rgba(bs.color.r, bs.color.g, bs.color.b, bs.color.a);
    let s_radii = shadow_radii(border_radii, spread);
    let border = translate_rect(page_border_rect, scroll_x, scroll_y);
    let shadow_vp = translate_rect(shadow, scroll_x, scroll_y);

    if blur <= 0.5 {
        if is_square(s_radii) && is_square(border_radii) {
            for piece in subtract(shadow_vp, border) {
                if rect_intersects_viewport(piece, ctx.vp_w, ctx.vp_h) {
                    list.push_item(
                        DisplayItem::FillRect {
                            rect: piece,
                            color,
                            radii: BorderRadii::ZERO,
                        },
                        ctx.limits,
                    )?;
                }
            }
            return Ok(());
        }
        let ring = BorderWidths {
            top: border.y - shadow_vp.y,
            right: right(shadow_vp) - right(border),
            bottom: bottom(shadow_vp) - bottom(border),
            left: border.x - shadow_vp.x,
        };
        if [ring.top, ring.right, ring.bottom, ring.left]
            .iter()
            .all(|w| *w >= 0.0)
        {
            if rect_intersects_viewport(shadow_vp, ctx.vp_w, ctx.vp_h) {
                list.push_item(
                    DisplayItem::StrokeBorder {
                        rect: shadow_vp,
                        widths: ring,
                        color,
                        radii: s_radii,
                    },
                    ctx.limits,
                )?;
            }
            return Ok(());
        }
    }
    let shape = Shape {
        shadow,
        shadow_radii: clamp_rounded_rect_radii(s_radii, shadow.width, shadow.height),
        border: page_border_rect,
        border_radii: clamp_rounded_rect_radii(
            border_radii,
            page_border_rect.width,
            page_border_rect.height,
        ),
        blur,
        color: bs.color,
    };
    emit_raster(ctx, &shape, (scroll_x, scroll_y), list)
}

/// A shadow drawn pixel by pixel, in page coordinates.
struct Shape {
    shadow: Rect,
    shadow_radii: BorderRadii,
    border: Rect,
    border_radii: BorderRadii,
    blur: f32,
    color: lumen_css::ColorRgba,
}

fn emit_raster(
    ctx: &mut PaintCtx<'_>,
    shape: &Shape,
    scroll: (f32, f32),
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    // A sharp edge still gets one pixel of antialiasing.
    let margin = if shape.blur > 0.5 { shape.blur } else { 1.0 };
    let full = Rect::new(
        shape.shadow.x - margin,
        shape.shadow.y - margin,
        (shape.shadow.width + 2.0 * margin).ceil(),
        (shape.shadow.height + 2.0 * margin).ceil(),
    );
    let full_vp = translate_rect(full, scroll.0, scroll.1);
    if !rect_intersects_viewport(full_vp, ctx.vp_w, ctx.vp_h) {
        return Ok(());
    }

    // Keep the original pixel grid and rounded edges when a page-sized shadow extends beyond
    // the viewport. Only the visible columns need storage.
    let (left, width) = if full.width <= ctx.vp_w {
        (0.0, full.width)
    } else {
        let first = (-full_vp.x).floor().max(0.0);
        let end = (ctx.vp_w - full_vp.x).ceil().min(full.width);
        (first, (end - first).max(0.0))
    };
    // A shadow taller than the viewport is drawn in bands of rows that stay the same while the
    // page scrolls. They start on whole pixels; nothing shows past the shadow's own edges.
    let rows = if full.height <= ctx.vp_h {
        (full.y, full.y + full.height)
    } else {
        let fraction = scroll.1 - scroll.1.round();
        (
            (full.y - fraction).floor() + fraction,
            (full.y + full.height - fraction).ceil() + fraction,
        )
    };
    let cut = full.height > ctx.vp_h;
    let whole = (!cut).then_some(rows);
    let cut = cut.then(|| bands::visible(rows, scroll.1, ctx.vp_h, ctx.limits.max_image_height));
    for (start, end) in whole.into_iter().chain(cut.into_iter().flatten()) {
        let area = Rect::new(full.x + left, start, width, end - start);
        let (w, h) = (area.width as u32, area.height.round() as u32);
        let Some(byte_len) = validate_raster_buffer(ctx.limits, w, h) else {
            continue;
        };
        let color = shape.color;
        let key = KeyBuilder::new(RasterKind::Shadow)
            .ints(&[w, h])
            .color([color.r, color.g, color.b, color.a])
            .floats(&[shape.blur])
            .floats(&relative(shape.shadow, area))
            .floats(&corners(shape.shadow_radii))
            .floats(&relative(shape.border, area))
            .floats(&corners(shape.border_radii))
            .build();
        let pixels = ctx
            .cache
            .get_or_compute(key, || Some(rasterize(shape, area, (w, h), byte_len)));
        // Without pixels, no part of the shadow shows here.
        let Some(rgba_pixels) = pixels.filter(|p| !p.is_empty()) else {
            continue;
        };
        list.push_item(
            DisplayItem::DrawImage {
                rect: translate_rect(
                    Rect::new(area.x, area.y, w as f32, h as f32),
                    scroll.0,
                    scroll.1,
                ),
                width: w,
                height: h,
                rgba_pixels,
            },
            ctx.limits,
        )?;
    }
    Ok(())
}

/// `rect` seen from the corner of `area`.
fn relative(rect: Rect, area: Rect) -> [f32; 4] {
    [rect.x - area.x, rect.y - area.y, rect.width, rect.height]
}

fn corners(r: BorderRadii) -> [f32; 4] {
    [r.top_left, r.top_right, r.bottom_right, r.bottom_left]
}

/// The `w` by `h` pixels of the shadow in `area`, or none when all are transparent.
fn rasterize(shape: &Shape, area: Rect, (w, h): (u32, u32), byte_len: usize) -> Vec<u8> {
    let [sx0, sy0, sw, sh] = relative(shape.shadow, area);
    let [bx0, by0, bw, bh] = relative(shape.border, area);
    let (blur, color) = (shape.blur, shape.color);
    let mut pixels = vec![0u8; byte_len];
    let mut visible = false;
    for py in 0..h {
        let y = py as f32 + 0.5;
        for px in 0..w {
            let x = px as f32 + 0.5;
            let d = distance_outside_rounded_rect(
                x,
                y,
                sx0,
                sy0,
                sx0 + sw,
                sy0 + sh,
                shape.shadow_radii,
            );
            let coverage = if blur > 0.5 {
                let falloff = (1.0 - d / blur).clamp(0.0, 1.0);
                falloff * falloff
            } else {
                (1.0 - d).clamp(0.0, 1.0)
            };
            let outside_box = distance_outside_rounded_rect(
                x,
                y,
                bx0,
                by0,
                bx0 + bw,
                by0 + bh,
                shape.border_radii,
            )
            .clamp(0.0, 1.0);
            let alpha = (f32::from(color.a) * coverage * outside_box)
                .round()
                .clamp(0.0, 255.0) as u8;
            if alpha == 0 {
                continue;
            }
            visible = true;
            let idx = ((py as usize) * (w as usize) + (px as usize)) * 4;
            pixels[idx..idx + 4].copy_from_slice(&[color.r, color.g, color.b, alpha]);
        }
    }
    if visible {
        pixels
    } else {
        Vec::new()
    }
}

fn is_square(r: BorderRadii) -> bool {
    [r.top_left, r.top_right, r.bottom_right, r.bottom_left]
        .iter()
        .all(|v| *v <= 0.0)
}

fn right(r: Rect) -> f32 {
    r.x + r.width
}

fn bottom(r: Rect) -> f32 {
    r.y + r.height
}

/// The parts of `outer` not covered by `hole`: up to four rectangles.
fn subtract(outer: Rect, hole: Rect) -> Vec<Rect> {
    let top = outer.y.max(hole.y.min(bottom(outer)));
    let bottom_edge = bottom(outer).min(bottom(hole).max(outer.y));
    let left = outer.x.max(hole.x.min(right(outer)));
    let right_edge = right(outer).min(right(hole).max(outer.x));
    let overlaps = hole.x < right(outer)
        && right(hole) > outer.x
        && hole.y < bottom(outer)
        && bottom(hole) > outer.y;
    if !overlaps {
        return vec![outer];
    }
    [
        Rect::new(outer.x, outer.y, outer.width, top - outer.y),
        Rect::new(
            outer.x,
            bottom_edge,
            outer.width,
            bottom(outer) - bottom_edge,
        ),
        Rect::new(outer.x, top, left - outer.x, bottom_edge - top),
        Rect::new(
            right_edge,
            top,
            right(outer) - right_edge,
            bottom_edge - top,
        ),
    ]
    .into_iter()
    .filter(|r| r.width > 0.0 && r.height > 0.0)
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(rects: &[Rect]) -> f32 {
        rects.iter().map(|r| r.width * r.height).sum()
    }

    #[test]
    fn subtraction_leaves_only_the_uncovered_parts() {
        let outer = Rect::new(0.0, 0.0, 10.0, 10.0);
        let pieces = subtract(outer, Rect::new(2.0, 2.0, 6.0, 6.0));
        assert_eq!(pieces.len(), 4);
        assert!((area(&pieces) - 64.0).abs() < 1e-4);

        // A shadow moved two pixels left shows only a two pixel strip.
        let strip = subtract(Rect::new(-2.0, 0.0, 10.0, 10.0), outer);
        assert_eq!(strip, vec![Rect::new(-2.0, 0.0, 2.0, 10.0)]);

        assert!(subtract(Rect::new(1.0, 1.0, 5.0, 5.0), outer).is_empty());
        let apart = Rect::new(20.0, 20.0, 5.0, 5.0);
        assert_eq!(subtract(apart, outer), vec![apart]);
    }
}
