//! Outer `box-shadow` painting.
//!
//! An outer shadow is drawn only outside the element's border box (CSS
//! Backgrounds 3 §7.1.1): a transparent element does not show its own shadow
//! through itself. Sharp shadows without rounded corners become the rectangles
//! around the box, sharp rounded shadows that surround the box become a ring,
//! and every other shadow is rasterized with the border box knocked out.

use super::{
    clamp_rounded_rect_radii, clamp_shadow_blur, distance_outside_rounded_rect,
    rect_intersects_viewport, sanitize_finite, shadow_radii, translate_rect,
    validate_raster_buffer, PaintCtx,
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
    rasterize(
        ctx,
        shadow_vp,
        s_radii,
        border,
        border_radii,
        blur,
        bs.color,
        list,
    )
}

#[allow(clippy::too_many_arguments)]
fn rasterize(
    ctx: &mut PaintCtx<'_>,
    shadow: Rect,
    shadow_radii: BorderRadii,
    border: Rect,
    border_radii: BorderRadii,
    blur: f32,
    color: lumen_css::ColorRgba,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    // A sharp edge still gets one pixel of antialiasing.
    let margin = if blur > 0.5 { blur } else { 1.0 };
    let full = Rect::new(
        shadow.x - margin,
        shadow.y - margin,
        (shadow.width + 2.0 * margin).ceil(),
        (shadow.height + 2.0 * margin).ceil(),
    );
    if !rect_intersects_viewport(full, ctx.vp_w, ctx.vp_h) {
        return Ok(());
    }

    // Keep the original pixel grid and rounded edges when a page-sized shadow
    // extends beyond the viewport. Only the visible samples need storage.
    let visible_axis = |start: f32, length: f32, viewport: f32| {
        if length <= viewport {
            return (0.0, length as u32);
        }
        let first = (-start).floor().max(0.0);
        let end = (viewport - start).ceil().min(length);
        (first, (end - first).max(0.0) as u32)
    };
    let (left, w) = visible_axis(full.x, full.width, ctx.vp_w);
    let (top, h) = visible_axis(full.y, full.height, ctx.vp_h);
    let dest = Rect::new(full.x + left, full.y + top, w as f32, h as f32);

    let Some(byte_len) = validate_raster_buffer(ctx.limits, w, h) else {
        return Ok(());
    };

    let shadow_r = clamp_rounded_rect_radii(shadow_radii, shadow.width, shadow.height);
    let border_r = clamp_rounded_rect_radii(border_radii, border.width, border.height);
    // The border box in the buffer's coordinates.
    let bx0 = border.x - full.x;
    let by0 = border.y - full.y;
    let mut pixels = vec![0u8; byte_len];
    let mut visible = false;
    for py in 0..h {
        let y = top + py as f32 + 0.5;
        for px in 0..w {
            let x = left + px as f32 + 0.5;
            let d = distance_outside_rounded_rect(
                x,
                y,
                margin,
                margin,
                margin + shadow.width,
                margin + shadow.height,
                shadow_r,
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
                bx0 + border.width,
                by0 + border.height,
                border_r,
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
            pixels[idx] = color.r;
            pixels[idx + 1] = color.g;
            pixels[idx + 2] = color.b;
            pixels[idx + 3] = alpha;
        }
    }
    if !visible {
        return Ok(());
    }

    list.push_item(
        DisplayItem::DrawImage {
            rect: dest,
            width: w,
            height: h,
            rgba_pixels: pixels.into(),
        },
        ctx.limits,
    )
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
