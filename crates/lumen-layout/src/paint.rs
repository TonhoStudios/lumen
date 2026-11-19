#![forbid(unsafe_code)]

//! Display-list builder translating the laid-out [`InternalTree`] into a flat
//! sequence of [`lumen_display::DisplayItem`] commands and positioned glyphs.

use std::collections::HashMap;

use lumen_display::{
    BorderRadii, BorderWidths, Color, DisplayItem, DisplayList, PositionedGlyph, Rect,
};
use lumen_error::{ErrorTier, LumenError, Subsystem};
use lumen_font::{Font, RasterizedGlyph};
use lumen_limits::ResourceLimits;

use crate::tree::{sanitize_finite, BoxContent, InternalTree, LineCommand, PaintStyle};
use crate::{BoxGeometry, LayoutImage, ViewportScroll};

type FrameGlyphCache = HashMap<(char, u32), (u16, RasterizedGlyph)>;

struct PaintCtx<'a> {
    tree: &'a InternalTree,
    font: &'a Font,
    images: &'a HashMap<String, LayoutImage>,
    canvas_bg: Color,
    vp_w: f32,
    vp_h: f32,
    scroll_x: f32,
    scroll_y: f32,
    limits: &'a ResourceLimits,
}

/// Builds a [`DisplayList`] from `tree` respecting CSS paint order, scroll offset,
/// decoded `images`, and `limits`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_display_list(
    tree: &InternalTree,
    font: &Font,
    images: &HashMap<String, LayoutImage>,
    viewport_width: u32,
    viewport_height: u32,
    scroll: ViewportScroll,
    canvas_bg: Color,
    limits: &ResourceLimits,
) -> Result<DisplayList, LumenError> {
    let mut list = DisplayList::new(viewport_width, viewport_height, canvas_bg);
    let Some(root_idx) = tree.root else {
        return Ok(list);
    };

    let mut glyph_cache = FrameGlyphCache::with_capacity(128);
    let ctx = PaintCtx {
        tree,
        font,
        images,
        canvas_bg,
        vp_w: viewport_width as f32,
        vp_h: viewport_height as f32,
        scroll_x: sanitize_finite(scroll.scroll_x),
        scroll_y: sanitize_finite(scroll.scroll_y),
        limits,
    };
    paint_box(&ctx, root_idx, &mut glyph_cache, &mut list)?;
    Ok(list)
}

#[inline]
fn translate_rect(rect: Rect, scroll_x: f32, scroll_y: f32) -> Rect {
    Rect::new(
        rect.x - scroll_x,
        rect.y - scroll_y,
        rect.width,
        rect.height,
    )
}

#[inline]
fn rect_intersects_viewport(rect: Rect, vp_w: f32, vp_h: f32) -> bool {
    rect.width > 0.0
        && rect.height > 0.0
        && rect.x < vp_w
        && rect.y < vp_h
        && (rect.x + rect.width) > 0.0
        && (rect.y + rect.height) > 0.0
}

fn paint_box(
    ctx: &PaintCtx<'_>,
    box_idx: usize,
    glyph_cache: &mut FrameGlyphCache,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    let Some(lbox) = ctx.tree.boxes.get(box_idx) else {
        return Ok(());
    };
    let Some(internal) = ctx.tree.internal.get(box_idx) else {
        return Ok(());
    };
    let paint = &internal.paint;
    let geom = &lbox.geometry;
    let border_rect = translate_rect(geom.border_rect, ctx.scroll_x, ctx.scroll_y);

    if paint.overflow_hidden && !rect_intersects_viewport(border_rect, ctx.vp_w, ctx.vp_h) {
        return Ok(());
    }

    let box_in_viewport = rect_intersects_viewport(border_rect, ctx.vp_w, ctx.vp_h);

    let pushed_opacity = if paint.opacity < 1.0 - 1e-6 {
        list.push_item(
            DisplayItem::PushOpacity {
                opacity: paint.opacity.clamp(0.0, 1.0),
            },
            ctx.limits,
        )?;
        true
    } else {
        false
    };

    if box_in_viewport
        && paint.background_color.a > 0
        && !is_redundant_canvas_fill(paint, ctx.canvas_bg)
    {
        list.push_item(
            DisplayItem::FillRect {
                rect: border_rect,
                color: paint.background_color,
                radii: paint.border_radii,
            },
            ctx.limits,
        )?;
    }

    if box_in_viewport && paint.border_color.a > 0 && has_border(&paint.border_widths) {
        list.push_item(
            DisplayItem::StrokeBorder {
                rect: border_rect,
                widths: paint.border_widths,
                color: paint.border_color,
                radii: paint.border_radii,
            },
            ctx.limits,
        )?;
    }

    let pushed_clip = if paint.overflow_hidden {
        list.push_item(
            DisplayItem::PushClip {
                rect: translate_rect(geom.padding_rect, ctx.scroll_x, ctx.scroll_y),
                radii: paint.border_radii,
            },
            ctx.limits,
        )?;
        true
    } else {
        false
    };

    if let Some(ref src) = paint.image_src {
        if let Some(img) = ctx.images.get(src) {
            emit_image_item(ctx, geom.content_rect, img, list)?;
        }
    }

    for content in &internal.contents {
        match content {
            BoxContent::ChildBox(child_idx) => {
                paint_box(ctx, *child_idx, glyph_cache, list)?;
            }
            BoxContent::InlineLines(lines) => {
                for line in lines {
                    for cmd in &line.commands {
                        match cmd {
                            LineCommand::PushOpacity(opacity) => {
                                list.push_item(
                                    DisplayItem::PushOpacity {
                                        opacity: opacity.clamp(0.0, 1.0),
                                    },
                                    ctx.limits,
                                )?;
                            }
                            LineCommand::PopOpacity => {
                                list.push_item(DisplayItem::PopOpacity, ctx.limits)?;
                            }
                            LineCommand::FillRect { rect, color, radii } => {
                                let translated = translate_rect(*rect, ctx.scroll_x, ctx.scroll_y);
                                if rect_intersects_viewport(translated, ctx.vp_w, ctx.vp_h) {
                                    list.push_item(
                                        DisplayItem::FillRect {
                                            rect: translated,
                                            color: *color,
                                            radii: *radii,
                                        },
                                        ctx.limits,
                                    )?;
                                }
                            }
                            LineCommand::StrokeBorder {
                                rect,
                                widths,
                                color,
                                radii,
                            } => {
                                let translated = translate_rect(*rect, ctx.scroll_x, ctx.scroll_y);
                                if rect_intersects_viewport(translated, ctx.vp_w, ctx.vp_h) {
                                    list.push_item(
                                        DisplayItem::StrokeBorder {
                                            rect: translated,
                                            widths: *widths,
                                            color: *color,
                                            radii: *radii,
                                        },
                                        ctx.limits,
                                    )?;
                                }
                            }
                            LineCommand::TextRun {
                                x,
                                baseline_y,
                                text,
                                font_size,
                                color,
                            } => {
                                emit_glyph_run(
                                    ctx.font,
                                    *x - ctx.scroll_x,
                                    *baseline_y - ctx.scroll_y,
                                    text,
                                    *font_size,
                                    *color,
                                    ctx.vp_w,
                                    ctx.vp_h,
                                    ctx.limits,
                                    glyph_cache,
                                    list,
                                )?;
                            }
                            LineCommand::InlineBox(ib_idx) => {
                                paint_box(ctx, *ib_idx, glyph_cache, list)?;
                            }
                        }
                    }
                }
            }
        }
    }

    if pushed_clip {
        list.push_item(DisplayItem::PopClip, ctx.limits)?;
    }
    if pushed_opacity {
        list.push_item(DisplayItem::PopOpacity, ctx.limits)?;
    }
    Ok(())
}

fn emit_image_item(
    ctx: &PaintCtx<'_>,
    content_rect: Rect,
    img: &LayoutImage,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    let expected_len = (img.width as usize)
        .checked_mul(img.height as usize)
        .and_then(|px| px.checked_mul(4));
    if expected_len != Some(img.rgba_pixels.len()) {
        let _ = lumen_error::record(
            ErrorTier::Medium,
            Subsystem::Layout,
            "INVALID_IMAGE_PIXELS",
            format!(
                "image pixel buffer length {} does not match {}x{} RGBA",
                img.rgba_pixels.len(),
                img.width,
                img.height
            ),
        );
        return Ok(());
    }
    if img.width == 0 || img.height == 0 {
        return Ok(());
    }
    let translated = translate_rect(content_rect, ctx.scroll_x, ctx.scroll_y);
    if rect_intersects_viewport(translated, ctx.vp_w, ctx.vp_h) {
        list.push_item(
            DisplayItem::DrawImage {
                rect: translated,
                width: img.width,
                height: img.height,
                rgba_pixels: img.rgba_pixels.clone(),
            },
            ctx.limits,
        )?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn emit_glyph_run(
    font: &Font,
    start_x: f32,
    baseline_y: f32,
    text: &str,
    font_size_px: f32,
    color: Color,
    vp_w: f32,
    vp_h: f32,
    limits: &ResourceLimits,
    glyph_cache: &mut FrameGlyphCache,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    if color.a == 0
        || !font_size_px.is_finite()
        || font_size_px <= 0.0
        || text.is_empty()
        || baseline_y - font_size_px * 1.5 >= vp_h
        || baseline_y + font_size_px <= 0.0
        || start_x >= vp_w
    {
        return Ok(());
    }

    let glyph_start = u32::try_from(list.glyphs.len()).unwrap_or(u32::MAX);
    let mut glyph_count = 0_u32;
    let mut pen_x = start_x;
    let size_bits = font_size_px.to_bits();

    for ch in text.chars() {
        if pen_x >= vp_w {
            break;
        }
        if ch == ' ' {
            pen_x += font.glyph_advance(' ', font_size_px);
            continue;
        }
        let key = (ch, size_bits);
        let (glyph_id, rasterized) = if let Some(cached) = glyph_cache.get(&key) {
            cached
        } else {
            let rast = font.rasterize_char(ch, font_size_px)?;
            let gid = font.glyph_id_for_char(ch);
            glyph_cache.entry(key).or_insert((gid, rast))
        };
        let advance = rasterized.advance_x;
        if pen_x + advance <= 0.0 {
            pen_x += advance;
            continue;
        }

        list.push_glyph(
            PositionedGlyph {
                glyph_id: *glyph_id,
                codepoint: ch,
                x: pen_x,
                y: baseline_y,
                font_size_px,
                width: rasterized.width,
                height: rasterized.height,
                bearing_x: rasterized.bearing_x,
                bearing_y: rasterized.bearing_y,
                coverage: rasterized.coverage.clone(),
            },
            limits,
        )?;
        glyph_count = glyph_count.saturating_add(1);
        pen_x += advance;
    }

    if glyph_count > 0 {
        list.push_item(
            DisplayItem::DrawGlyphRun {
                glyph_start,
                glyph_count,
                color,
            },
            limits,
        )?;
    }
    Ok(())
}

fn is_redundant_canvas_fill(paint: &PaintStyle, canvas_bg: Color) -> bool {
    if !(paint.is_html || paint.is_body) {
        return false;
    }
    if paint.background_color != canvas_bg || paint.background_color.a < 255 {
        return false;
    }
    if paint.opacity < 1.0 - 1e-6
        || has_border(&paint.border_widths)
        || has_radii(&paint.border_radii)
    {
        return false;
    }
    if paint.is_body && paint.has_nonzero_margin {
        return false;
    }
    true
}

fn has_border(w: &BorderWidths) -> bool {
    w.top > 0.0 || w.right > 0.0 || w.bottom > 0.0 || w.left > 0.0
}

fn has_radii(r: &BorderRadii) -> bool {
    r.top_left > 0.0 || r.top_right > 0.0 || r.bottom_right > 0.0 || r.bottom_left > 0.0
}

/// Computes `(content_width, content_height)` bounds across all laid-out boxes.
pub(crate) fn compute_tree_content_extents(tree: &InternalTree) -> (f32, f32) {
    let mut max_w = 0.0_f32;
    let mut max_h = 0.0_f32;
    for lbox in &tree.boxes {
        let g: &BoxGeometry = &lbox.geometry;
        let br_x =
            (g.border_rect.x + g.border_rect.width).max(g.margin_rect.x + g.margin_rect.width);
        let br_y =
            (g.border_rect.y + g.border_rect.height).max(g.margin_rect.y + g.margin_rect.height);
        if br_x.is_finite() {
            max_w = max_w.max(br_x);
        }
        if br_y.is_finite() {
            max_h = max_h.max(br_y);
        }
    }
    (max_w.max(0.0), max_h.max(0.0))
}
