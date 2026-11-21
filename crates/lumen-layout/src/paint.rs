#![forbid(unsafe_code)]

//! Display-list builder translating the laid-out [`InternalTree`] into a flat
//! sequence of [`lumen_display::DisplayItem`] commands and positioned glyphs,
//! supporting CSS `z-index` stacking contexts, `Position::Fixed`, `Overflow`
//! clipping & scrolling, form controls, and focus outlines.

use std::collections::{HashMap, HashSet};

use lumen_display::{
    BorderRadii, BorderWidths, Color, DisplayItem, DisplayList, PositionedGlyph, Rect,
};
use lumen_error::{ErrorTier, LumenError, Subsystem};
use lumen_font::{Font, RasterizedGlyph};
use lumen_limits::ResourceLimits;

use crate::tree::{
    sanitize_finite, BoxContent, FormControlKind, FormControlPaint, InternalTree, LineCommand,
    PaintStyle,
};
use crate::{BoxGeometry, LayoutImage, ViewportScroll};

type FrameGlyphCache = HashMap<(char, u32), (u16, RasterizedGlyph)>;

struct PaintCtx<'a> {
    doc: &'a lumen_dom::Document,
    tree: &'a InternalTree,
    font: &'a Font,
    images: &'a HashMap<String, LayoutImage>,
    canvas_bg: Color,
    vp_w: f32,
    vp_h: f32,
    limits: &'a ResourceLimits,
}

/// Computes back-to-front box paint order across the entire [`InternalTree`]
/// respecting stacking contexts and `(z_index, tree_order)`.
pub(crate) fn compute_paint_order(tree: &InternalTree) -> Vec<usize> {
    let mut order = Vec::with_capacity(tree.boxes.len());
    let Some(root_idx) = tree.root else {
        return order;
    };
    let empty_skip = HashSet::new();
    record_box_order(tree, root_idx, true, &empty_skip, &mut order);
    order
}

/// Computes per-box `fixed_to_viewport` flags inherited down subtrees.
pub(crate) fn compute_fixed_flags(tree: &InternalTree) -> Vec<bool> {
    let mut flags = vec![false; tree.boxes.len()];
    let Some(root_idx) = tree.root else {
        return flags;
    };
    let mut stack = vec![(root_idx, false)];
    let mut visited = 0usize;
    while let Some((idx, parent_fixed)) = stack.pop() {
        if visited >= tree.boxes.len() {
            break;
        }
        visited += 1;
        let is_fixed = parent_fixed
            || tree
                .internal
                .get(idx)
                .is_some_and(|d| d.paint.fixed_to_viewport);
        if let Some(slot) = flags.get_mut(idx) {
            *slot = is_fixed;
        }
        if let Some(lbox) = tree.boxes.get(idx) {
            for &child in lbox.children.iter().rev() {
                stack.push((child, is_fixed));
            }
        }
    }
    flags
}

/// Computes accumulated overflow-container scroll offsets inherited by each box.
pub(crate) fn compute_scroll_offsets(tree: &InternalTree) -> Vec<(f32, f32)> {
    let mut offsets = vec![(0.0_f32, 0.0_f32); tree.boxes.len()];
    let Some(root_idx) = tree.root else {
        return offsets;
    };
    let mut stack = vec![(root_idx, (0.0_f32, 0.0_f32))];
    let mut visited = 0usize;
    while let Some((idx, inherited_scroll)) = stack.pop() {
        if visited >= tree.boxes.len() {
            break;
        }
        visited += 1;
        let (is_fixed, own_scroll) = tree.internal.get(idx).map_or((false, (0.0, 0.0)), |d| {
            (d.paint.fixed_to_viewport, d.paint.scroll_offset)
        });
        let eff_scroll = if is_fixed {
            (0.0, 0.0)
        } else {
            inherited_scroll
        };
        if let Some(slot) = offsets.get_mut(idx) {
            *slot = eff_scroll;
        }
        let child_scroll = (eff_scroll.0 + own_scroll.0, eff_scroll.1 + own_scroll.1);
        if let Some(lbox) = tree.boxes.get(idx) {
            for &child in lbox.children.iter().rev() {
                stack.push((child, child_scroll));
            }
        }
    }
    offsets
}

/// Computes `(parent_box_index, box_clips_children)` metadata for hit-testing.
pub(crate) fn compute_clip_metadata(tree: &InternalTree) -> (Vec<Option<usize>>, Vec<bool>) {
    let n = tree.boxes.len();
    let mut parents = vec![None; n];
    let clips = tree
        .internal
        .iter()
        .map(|d| d.paint.overflow_clips)
        .collect();
    for (p_idx, lbox) in tree.boxes.iter().enumerate() {
        for &c_idx in &lbox.children {
            if let Some(slot) = parents.get_mut(c_idx) {
                *slot = Some(p_idx);
            }
        }
    }
    (parents, clips)
}

fn creates_stacking_context(paint: &PaintStyle) -> bool {
    let eff_z = if paint.can_stack_z { paint.z_index } else { 0 };
    eff_z != 0 || paint.fixed_to_viewport || paint.overflow_clips || paint.opacity < 1.0 - 1e-6
}

fn collect_stacking_children(
    tree: &InternalTree,
    sc_root: usize,
) -> (Vec<usize>, Vec<usize>, HashSet<usize>) {
    let mut neg: Vec<(i32, usize)> = Vec::new();
    let mut pos: Vec<(i32, usize)> = Vec::new();
    let mut hoisted: HashSet<usize> = HashSet::new();

    let mut stack: Vec<usize> = Vec::new();
    if let Some(lbox) = tree.boxes.get(sc_root) {
        for &c in lbox.children.iter().rev() {
            stack.push(c);
        }
    }

    let max_visits = tree.boxes.len();
    let mut visits = 0usize;
    while let Some(idx) = stack.pop() {
        if visits >= max_visits {
            break;
        }
        visits += 1;
        let Some(internal) = tree.internal.get(idx) else {
            continue;
        };
        let eff_z = if internal.paint.can_stack_z {
            internal.paint.z_index
        } else {
            0
        };
        if eff_z < 0 {
            neg.push((eff_z, idx));
            hoisted.insert(idx);
            continue;
        }
        if eff_z > 0 {
            pos.push((eff_z, idx));
            hoisted.insert(idx);
            continue;
        }
        if creates_stacking_context(&internal.paint) {
            continue;
        }
        if let Some(lbox) = tree.boxes.get(idx) {
            for &c in lbox.children.iter().rev() {
                stack.push(c);
            }
        }
    }

    neg.sort_by_key(|&(z, _)| z);
    pos.sort_by_key(|&(z, _)| z);

    (
        neg.into_iter().map(|(_, idx)| idx).collect(),
        pos.into_iter().map(|(_, idx)| idx).collect(),
        hoisted,
    )
}

fn record_box_order(
    tree: &InternalTree,
    box_idx: usize,
    is_sc_root: bool,
    hoisted_skip: &HashSet<usize>,
    order: &mut Vec<usize>,
) {
    if order.len() >= tree.boxes.len() {
        return;
    }
    let Some(lbox) = tree.boxes.get(box_idx) else {
        return;
    };
    let Some(internal) = tree.internal.get(box_idx) else {
        return;
    };

    order.push(box_idx);

    if is_sc_root {
        let (neg, pos, child_hoisted) = collect_stacking_children(tree, box_idx);
        for neg_idx in neg {
            record_box_order(tree, neg_idx, true, &HashSet::new(), order);
        }
        for &child_idx in &lbox.children {
            if child_hoisted.contains(&child_idx) {
                continue;
            }
            let child_is_sc = tree
                .internal
                .get(child_idx)
                .is_some_and(|d| creates_stacking_context(&d.paint));
            record_box_order(tree, child_idx, child_is_sc, &child_hoisted, order);
        }
        for pos_idx in pos {
            record_box_order(tree, pos_idx, true, &HashSet::new(), order);
        }
    } else {
        let _ = internal;
        for &child_idx in &lbox.children {
            if hoisted_skip.contains(&child_idx) {
                continue;
            }
            let child_is_sc = tree
                .internal
                .get(child_idx)
                .is_some_and(|d| creates_stacking_context(&d.paint));
            record_box_order(tree, child_idx, child_is_sc, hoisted_skip, order);
        }
    }
}

/// Builds a [`DisplayList`] from `tree` respecting CSS stacking/paint order,
/// viewport scroll, `Position::Fixed`, overflow clipping/scroll, decoded `images`,
/// form controls, and `limits`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_display_list(
    doc: &lumen_dom::Document,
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
        doc,
        tree,
        font,
        images,
        canvas_bg,
        vp_w: viewport_width as f32,
        vp_h: viewport_height as f32,
        limits,
    };
    let scroll_x = sanitize_finite(scroll.scroll_x);
    let scroll_y = sanitize_finite(scroll.scroll_y);
    let empty_skip = HashSet::new();
    paint_box(
        &ctx,
        root_idx,
        scroll_x,
        scroll_y,
        true,
        &empty_skip,
        &mut glyph_cache,
        &mut list,
    )?;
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

#[allow(clippy::too_many_arguments)]
fn paint_box(
    ctx: &PaintCtx<'_>,
    box_idx: usize,
    scroll_x: f32,
    scroll_y: f32,
    is_sc_root: bool,
    hoisted_skip: &HashSet<usize>,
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

    let (eff_scroll_x, eff_scroll_y) = if paint.fixed_to_viewport {
        (0.0, 0.0)
    } else {
        (scroll_x, scroll_y)
    };

    let border_rect = translate_rect(geom.border_rect, eff_scroll_x, eff_scroll_y);

    if paint.overflow_clips && !rect_intersects_viewport(border_rect, ctx.vp_w, ctx.vp_h) {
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

    if box_in_viewport {
        if let Some(ref grad) = paint.background_gradient {
            emit_linear_gradient_item(grad, border_rect, paint.border_radii, ctx.limits, list)?;
        }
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

    if box_in_viewport {
        if let Some(ref fc) = paint.form_control {
            emit_form_control_chrome(paint, fc, border_rect, ctx.limits, list)?;
        }
    }

    let pushed_clip = if paint.overflow_clips {
        list.push_item(
            DisplayItem::PushClip {
                rect: translate_rect(geom.padding_rect, eff_scroll_x, eff_scroll_y),
                radii: paint.border_radii,
            },
            ctx.limits,
        )?;
        true
    } else {
        false
    };

    let child_scroll_x = eff_scroll_x + paint.scroll_offset.0;
    let child_scroll_y = eff_scroll_y + paint.scroll_offset.1;

    let (neg_list, pos_list, local_hoisted) = if is_sc_root {
        collect_stacking_children(ctx.tree, box_idx)
    } else {
        (Vec::new(), Vec::new(), HashSet::new())
    };
    let active_skip = if is_sc_root {
        &local_hoisted
    } else {
        hoisted_skip
    };

    for neg_idx in neg_list {
        paint_box(
            ctx,
            neg_idx,
            child_scroll_x,
            child_scroll_y,
            true,
            &HashSet::new(),
            glyph_cache,
            list,
        )?;
    }

    if let Some(canvas_id) = paint.canvas_node {
        if let Some(surface) = ctx.doc.canvas_surface(canvas_id) {
            emit_raw_image_item(
                ctx,
                geom.content_rect,
                eff_scroll_x,
                eff_scroll_y,
                surface.width,
                surface.height,
                &surface.rgba_pixels,
                list,
            )?;
        }
    } else if let Some(ref src) = paint.image_src {
        if let Some(img) = ctx.images.get(src) {
            emit_raw_image_item(
                ctx,
                geom.content_rect,
                eff_scroll_x,
                eff_scroll_y,
                img.width,
                img.height,
                &img.rgba_pixels,
                list,
            )?;
        }
    }

    if box_in_viewport {
        if let Some(ref fc) = paint.form_control {
            let content_r = translate_rect(geom.content_rect, eff_scroll_x, eff_scroll_y);
            emit_form_control_text(ctx, fc, border_rect, content_r, glyph_cache, list)?;
        }
    }

    for content in &internal.contents {
        match content {
            BoxContent::ChildBox(child_idx) => {
                if active_skip.contains(child_idx) {
                    continue;
                }
                let child_is_sc = ctx
                    .tree
                    .internal
                    .get(*child_idx)
                    .is_some_and(|d| creates_stacking_context(&d.paint));
                paint_box(
                    ctx,
                    *child_idx,
                    child_scroll_x,
                    child_scroll_y,
                    child_is_sc,
                    active_skip,
                    glyph_cache,
                    list,
                )?;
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
                                let translated =
                                    translate_rect(*rect, child_scroll_x, child_scroll_y);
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
                                let translated =
                                    translate_rect(*rect, child_scroll_x, child_scroll_y);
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
                                    *x - child_scroll_x,
                                    *baseline_y - child_scroll_y,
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
                                if active_skip.contains(ib_idx) {
                                    continue;
                                }
                                let child_is_sc = ctx
                                    .tree
                                    .internal
                                    .get(*ib_idx)
                                    .is_some_and(|d| creates_stacking_context(&d.paint));
                                paint_box(
                                    ctx,
                                    *ib_idx,
                                    child_scroll_x,
                                    child_scroll_y,
                                    child_is_sc,
                                    active_skip,
                                    glyph_cache,
                                    list,
                                )?;
                            }
                        }
                    }
                }
            }
        }
    }

    for pos_idx in pos_list {
        paint_box(
            ctx,
            pos_idx,
            child_scroll_x,
            child_scroll_y,
            true,
            &HashSet::new(),
            glyph_cache,
            list,
        )?;
    }

    if pushed_clip {
        list.push_item(DisplayItem::PopClip, ctx.limits)?;
    }

    if paint.focused && border_rect.width > 0.0 && border_rect.height > 0.0 {
        let focus_rect = Rect::new(
            border_rect.x - 2.0,
            border_rect.y - 2.0,
            border_rect.width + 4.0,
            border_rect.height + 4.0,
        );
        if rect_intersects_viewport(focus_rect, ctx.vp_w, ctx.vp_h) {
            list.push_item(
                DisplayItem::StrokeBorder {
                    rect: focus_rect,
                    widths: BorderWidths::uniform(2.0),
                    color: Color::rgba(37, 99, 235, 255),
                    radii: paint.border_radii,
                },
                ctx.limits,
            )?;
        }
    }

    if pushed_opacity {
        list.push_item(DisplayItem::PopOpacity, ctx.limits)?;
    }
    Ok(())
}

fn emit_form_control_chrome(
    paint: &PaintStyle,
    fc: &FormControlPaint,
    border_rect: Rect,
    limits: &ResourceLimits,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    if border_rect.width <= 0.0 || border_rect.height <= 0.0 {
        return Ok(());
    }
    let default_radii = match fc.kind {
        FormControlKind::Checkbox { .. } => BorderRadii::uniform(2.0),
        FormControlKind::Button => BorderRadii::uniform(4.0),
        FormControlKind::TextInput | FormControlKind::TextArea => BorderRadii::uniform(3.0),
    };
    let radii = if has_radii(&paint.border_radii) {
        paint.border_radii
    } else {
        default_radii
    };

    if paint.background_color.a == 0 {
        let bg = match fc.kind {
            FormControlKind::Button => Color::rgba(226, 232, 240, 255),
            FormControlKind::Checkbox { .. }
            | FormControlKind::TextInput
            | FormControlKind::TextArea => Color::WHITE,
        };
        list.push_item(
            DisplayItem::FillRect {
                rect: border_rect,
                color: bg,
                radii,
            },
            limits,
        )?;
    }

    if !has_border(&paint.border_widths) {
        let border_col = match fc.kind {
            FormControlKind::Checkbox { .. } => Color::rgba(100, 116, 139, 255),
            FormControlKind::Button | FormControlKind::TextInput | FormControlKind::TextArea => {
                Color::rgba(148, 163, 184, 255)
            }
        };
        list.push_item(
            DisplayItem::StrokeBorder {
                rect: border_rect,
                widths: BorderWidths::uniform(1.0),
                color: border_col,
                radii,
            },
            limits,
        )?;
    }

    if let FormControlKind::Checkbox { checked: true } = fc.kind {
        let inset = (border_rect.width.min(border_rect.height) * 0.2).clamp(2.0, 4.0);
        let inner_w = (border_rect.width - inset * 2.0).max(0.0);
        let inner_h = (border_rect.height - inset * 2.0).max(0.0);
        if inner_w > 0.0 && inner_h > 0.0 {
            list.push_item(
                DisplayItem::FillRect {
                    rect: Rect::new(
                        border_rect.x + inset,
                        border_rect.y + inset,
                        inner_w,
                        inner_h,
                    ),
                    color: Color::rgba(2, 132, 199, 255),
                    radii: BorderRadii::uniform(1.0),
                },
                limits,
            )?;
        }
    }

    Ok(())
}

fn emit_form_control_text(
    ctx: &PaintCtx<'_>,
    fc: &FormControlPaint,
    border_rect: Rect,
    content_rect: Rect,
    glyph_cache: &mut FrameGlyphCache,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    if fc.display_text.is_empty() || matches!(fc.kind, FormControlKind::Checkbox { .. }) {
        return Ok(());
    }

    let text_color = if fc.is_placeholder {
        Color::rgba(100, 116, 139, 255)
    } else {
        fc.text_color
    };

    let has_custom_pad = (content_rect.x - border_rect.x).abs() > 1e-4;
    let clip_rect = if has_custom_pad {
        content_rect
    } else {
        Rect::new(
            border_rect.x + 6.0,
            border_rect.y + 2.0,
            (border_rect.width - 12.0).max(0.0),
            (border_rect.height - 4.0).max(0.0),
        )
    };
    if clip_rect.width <= 0.0 || clip_rect.height <= 0.0 {
        return Ok(());
    }

    list.push_item(
        DisplayItem::PushClip {
            rect: clip_rect,
            radii: BorderRadii::ZERO,
        },
        ctx.limits,
    )?;

    let asc = ctx.font.ascender(fc.font_size);
    let desc = ctx.font.descender(fc.font_size);

    match fc.kind {
        FormControlKind::Button => {
            let text_w = ctx.font.measure_text(&fc.display_text, fc.font_size);
            let start_x = border_rect.x + (border_rect.width - text_w) * 0.5;
            let baseline_y = border_rect.y + (border_rect.height - (asc - desc)) * 0.5 + asc;
            emit_glyph_run(
                ctx.font,
                start_x,
                baseline_y,
                &fc.display_text,
                fc.font_size,
                text_color,
                ctx.vp_w,
                ctx.vp_h,
                ctx.limits,
                glyph_cache,
                list,
            )?;
        }
        FormControlKind::TextInput => {
            let baseline_y = border_rect.y + (border_rect.height - (asc - desc)) * 0.5 + asc;
            emit_glyph_run(
                ctx.font,
                clip_rect.x,
                baseline_y,
                &fc.display_text,
                fc.font_size,
                text_color,
                ctx.vp_w,
                ctx.vp_h,
                ctx.limits,
                glyph_cache,
                list,
            )?;
        }
        FormControlKind::TextArea => {
            let half_leading = (fc.line_height - (asc - desc)) * 0.5;
            let mut cur_y = clip_rect.y;
            let space_w = ctx.font.glyph_advance(' ', fc.font_size);
            let mut line_buf = String::new();
            let mut line_w = 0.0_f32;

            for word in fc.display_text.split_whitespace() {
                let w = ctx.font.measure_text(word, fc.font_size);
                if !line_buf.is_empty() && line_w + space_w + w > clip_rect.width + 1e-3 {
                    let baseline_y = cur_y + half_leading + asc;
                    emit_glyph_run(
                        ctx.font,
                        clip_rect.x,
                        baseline_y,
                        &line_buf,
                        fc.font_size,
                        text_color,
                        ctx.vp_w,
                        ctx.vp_h,
                        ctx.limits,
                        glyph_cache,
                        list,
                    )?;
                    cur_y += fc.line_height;
                    line_buf.clear();
                    line_w = 0.0;
                    if cur_y >= clip_rect.y + clip_rect.height {
                        break;
                    }
                }
                if !line_buf.is_empty() {
                    line_buf.push(' ');
                    line_w += space_w;
                }
                line_buf.push_str(word);
                line_w += w;
            }
            if !line_buf.is_empty() && cur_y < clip_rect.y + clip_rect.height {
                let baseline_y = cur_y + half_leading + asc;
                emit_glyph_run(
                    ctx.font,
                    clip_rect.x,
                    baseline_y,
                    &line_buf,
                    fc.font_size,
                    text_color,
                    ctx.vp_w,
                    ctx.vp_h,
                    ctx.limits,
                    glyph_cache,
                    list,
                )?;
            }
        }
        FormControlKind::Checkbox { .. } => {}
    }

    list.push_item(DisplayItem::PopClip, ctx.limits)?;
    Ok(())
}

fn emit_linear_gradient_item(
    grad: &lumen_css::LinearGradient,
    border_rect: Rect,
    radii: BorderRadii,
    limits: &ResourceLimits,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    if border_rect.width <= 0.0 || border_rect.height <= 0.0 || grad.stops.is_empty() {
        return Ok(());
    }
    let rad = grad.angle_deg.to_radians();
    let dx = rad.sin();
    let dy = -rad.cos();
    let raw_w = border_rect.width.ceil().clamp(1.0, 256.0) as u32;
    let raw_h = border_rect.height.ceil().clamp(1.0, 256.0) as u32;
    let (img_w, img_h) = if dx.abs() < 1e-4 {
        (1, (border_rect.height.ceil() as u32).clamp(1, 512))
    } else if dy.abs() < 1e-4 {
        ((border_rect.width.ceil() as u32).clamp(1, 512), 1)
    } else {
        (raw_w, raw_h)
    };
    let total_len = (dx.abs() * border_rect.width + dy.abs() * border_rect.height).max(1e-4);
    let mut pixels = vec![0u8; (img_w as usize) * (img_h as usize) * 4];
    for py in 0..img_h {
        let ry = ((py as f32 + 0.5) / img_h as f32 - 0.5) * border_rect.height;
        for px in 0..img_w {
            let rx = ((px as f32 + 0.5) / img_w as f32 - 0.5) * border_rect.width;
            let proj = rx * dx + ry * dy;
            let t = (proj / total_len + 0.5).clamp(0.0, 1.0);
            let c = sample_gradient_stops(&grad.stops, t);
            let idx = ((py as usize) * (img_w as usize) + (px as usize)) * 4;
            pixels[idx] = c.r;
            pixels[idx + 1] = c.g;
            pixels[idx + 2] = c.b;
            pixels[idx + 3] = c.a;
        }
    }

    let rounded = has_radii(&radii);
    if rounded {
        list.push_item(
            DisplayItem::PushClip {
                rect: border_rect,
                radii,
            },
            limits,
        )?;
    }
    list.push_item(
        DisplayItem::DrawImage {
            rect: border_rect,
            width: img_w,
            height: img_h,
            rgba_pixels: pixels,
        },
        limits,
    )?;
    if rounded {
        list.push_item(DisplayItem::PopClip, limits)?;
    }
    Ok(())
}

fn sample_gradient_stops(stops: &[lumen_css::GradientStop], t: f32) -> lumen_css::ColorRgba {
    let first = stops[0];
    if t <= first.position {
        return first.color;
    }
    for win in stops.windows(2) {
        let a = win[0];
        let b = win[1];
        if t <= b.position {
            let span = (b.position - a.position).max(1e-6);
            let k = ((t - a.position) / span).clamp(0.0, 1.0);
            let lerp = |u: u8, v: u8| -> u8 {
                (f32::from(u) + (f32::from(v) - f32::from(u)) * k)
                    .round()
                    .clamp(0.0, 255.0) as u8
            };
            return lumen_css::ColorRgba::rgba(
                lerp(a.color.r, b.color.r),
                lerp(a.color.g, b.color.g),
                lerp(a.color.b, b.color.b),
                lerp(a.color.a, b.color.a),
            );
        }
    }
    stops.last().map_or(first.color, |s| s.color)
}

#[allow(clippy::too_many_arguments)]
fn emit_raw_image_item(
    ctx: &PaintCtx<'_>,
    content_rect: Rect,
    scroll_x: f32,
    scroll_y: f32,
    width: u32,
    height: u32,
    rgba_pixels: &[u8],
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    let expected_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4));
    if expected_len != Some(rgba_pixels.len()) {
        let _ = lumen_error::record(
            ErrorTier::Medium,
            Subsystem::Layout,
            "INVALID_IMAGE_PIXELS",
            format!(
                "image pixel buffer length {} does not match {}x{} RGBA",
                rgba_pixels.len(),
                width,
                height
            ),
        );
        return Ok(());
    }
    if width == 0 || height == 0 {
        return Ok(());
    }
    let translated = translate_rect(content_rect, scroll_x, scroll_y);
    if rect_intersects_viewport(translated, ctx.vp_w, ctx.vp_h) {
        list.push_item(
            DisplayItem::DrawImage {
                rect: translated,
                width,
                height,
                rgba_pixels: rgba_pixels.to_vec(),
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
