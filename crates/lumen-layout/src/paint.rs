#![forbid(unsafe_code)]

//! Display-list builder translating the laid-out [`InternalTree`] into a flat
//! sequence of [`lumen_display::DisplayItem`] commands and positioned glyphs,
//! supporting CSS `z-index` stacking contexts, `Position::Fixed`, `Overflow`
//! clipping & scrolling, form controls, and focus outlines.

mod text_area;

use std::collections::{HashMap, HashSet};

use lumen_display::{
    BorderRadii, BorderWidths, Color, DisplayItem, DisplayList, PositionedGlyph, Rect,
};
use lumen_dom::{CanvasSurface, Document, NodeId};
use lumen_error::{ErrorTier, LumenError, Subsystem};
use lumen_font::{Font, FontRegistry, FontRequest, RasterizedGlyph};
use lumen_limits::{check_limit, BudgetCounter, LimitKind, ResourceLimits};

use crate::tree::{
    parse_svg_viewbox, sanitize_finite, svg_intrinsic_dimensions, BoxContent, FormControlKind,
    FormControlPaint, InternalTree, LineCommand, PaintStyle,
};
use crate::{BoxGeometry, LayoutImage, ViewportScroll};

type FrameGlyphCache = HashMap<(usize, char, u32), (u16, RasterizedGlyph)>;

struct PaintCtx<'a> {
    doc: &'a Document,
    tree: &'a InternalTree,
    fonts: &'a FontRegistry,
    images: &'a HashMap<String, LayoutImage>,
    canvas_bg: Color,
    vp_w: f32,
    vp_h: f32,
    limits: &'a ResourceLimits,
    pub svg_elements_seen: usize,
    pub svg_elements_logged: bool,
    pub svg_segments_logged: bool,
    pub shadow_blur_logged: bool,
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
    eff_z != 0
        || paint.fixed_to_viewport
        || paint.overflow_clips
        || paint.opacity < 1.0 - 1e-6
        || !paint.transform.is_identity()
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
    fonts: &FontRegistry,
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
    let mut ctx = PaintCtx {
        doc,
        tree,
        fonts,
        images,
        canvas_bg,
        vp_w: viewport_width as f32,
        vp_h: viewport_height as f32,
        limits,
        svg_elements_seen: 0,
        svg_elements_logged: false,
        svg_segments_logged: false,
        shadow_blur_logged: false,
    };
    let scroll_x = sanitize_finite(scroll.scroll_x);
    let scroll_y = sanitize_finite(scroll.scroll_y);
    let empty_skip = HashSet::new();
    paint_box(
        &mut ctx,
        root_idx,
        scroll_x,
        scroll_y,
        true,
        &empty_skip,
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

#[derive(Clone, Copy)]
struct PaintBoxState {
    pushed_opacity: bool,
    pushed_clip: bool,
    box_in_viewport: bool,
    eff_scroll_x: f32,
    eff_scroll_y: f32,
    child_scroll_x: f32,
    child_scroll_y: f32,
}

#[inline(never)]
fn paint_box_chrome_and_clip(
    ctx: &mut PaintCtx<'_>,
    box_idx: usize,
    scroll_x: f32,
    scroll_y: f32,
    list: &mut DisplayList,
) -> Result<Option<PaintBoxState>, LumenError> {
    let tree = ctx.tree;
    let Some(lbox) = tree.boxes.get(box_idx) else {
        return Ok(None);
    };
    let Some(internal) = tree.internal.get(box_idx) else {
        return Ok(None);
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
        return Ok(None);
    }

    let box_in_viewport = rect_intersects_viewport(border_rect, ctx.vp_w, ctx.vp_h);

    let is_visible = paint.visibility == lumen_css::Visibility::Visible;
    let pushed_opacity = if is_visible && paint.opacity < 1.0 - 1e-6 {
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

    if is_visible {
        if let Some(bs) = paint.box_shadow {
            emit_box_shadow(
                ctx,
                geom.border_rect,
                paint.border_radii,
                &bs,
                eff_scroll_x,
                eff_scroll_y,
                list,
            )?;
        }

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
            if let Some(ref rg) = paint.background_radial_gradient {
                emit_radial_gradient_item(
                    ctx,
                    rg,
                    geom.border_rect,
                    paint.border_radii,
                    eff_scroll_x,
                    eff_scroll_y,
                    list,
                )?;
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

    Ok(Some(PaintBoxState {
        pushed_opacity,
        pushed_clip,
        box_in_viewport,
        eff_scroll_x,
        eff_scroll_y,
        child_scroll_x: eff_scroll_x + paint.scroll_offset.0,
        child_scroll_y: eff_scroll_y + paint.scroll_offset.1,
    }))
}

#[inline(never)]
fn paint_box_replaced_and_forms(
    ctx: &mut PaintCtx<'_>,
    box_idx: usize,
    state: &PaintBoxState,
    glyph_cache: &mut FrameGlyphCache,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    let tree = ctx.tree;
    let Some(lbox) = tree.boxes.get(box_idx) else {
        return Ok(());
    };
    let Some(internal) = tree.internal.get(box_idx) else {
        return Ok(());
    };
    let paint = &internal.paint;
    let geom = &lbox.geometry;

    if paint.visibility != lumen_css::Visibility::Visible {
        return Ok(());
    }

    if let Some(canvas_id) = paint.canvas_node {
        let doc = ctx.doc;
        if let Some(surface) = doc.canvas_surface(canvas_id) {
            emit_fitted_image_item(
                ctx,
                geom.content_rect,
                state.eff_scroll_x,
                state.eff_scroll_y,
                paint.object_fit,
                surface.width,
                surface.height,
                &surface.rgba_pixels,
                list,
            )?;
        }
    } else if let Some(svg_id) = paint.svg_node {
        emit_inline_svg_item(
            ctx,
            svg_id,
            geom.content_rect,
            paint.object_fit,
            state.eff_scroll_x,
            state.eff_scroll_y,
            list,
        )?;
    } else if let Some(ref src) = paint.image_src {
        let images = ctx.images;
        if let Some(img) = images.get(src) {
            emit_fitted_image_item(
                ctx,
                geom.content_rect,
                state.eff_scroll_x,
                state.eff_scroll_y,
                paint.object_fit,
                img.width,
                img.height,
                &img.rgba_pixels,
                list,
            )?;
        }
    }

    if state.box_in_viewport {
        if let Some(ref fc) = paint.form_control {
            let border_rect =
                translate_rect(geom.border_rect, state.eff_scroll_x, state.eff_scroll_y);
            let content_r =
                translate_rect(geom.content_rect, state.eff_scroll_x, state.eff_scroll_y);
            emit_form_control_text(
                ctx,
                fc,
                &FontRequest {
                    family: paint.font_family.as_deref(),
                    weight: paint.font_weight,
                    italic: paint.font_italic,
                },
                paint.text_shadow,
                border_rect,
                content_r,
                glyph_cache,
                list,
            )?;
        }
    }

    Ok(())
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn paint_inline_line_cmd(
    ctx: &mut PaintCtx<'_>,
    cmd: &LineCommand,
    child_scroll_x: f32,
    child_scroll_y: f32,
    text_shadow: Option<lumen_css::TextShadowSpec>,
    glyph_cache: &mut FrameGlyphCache,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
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
            let translated = translate_rect(*rect, child_scroll_x, child_scroll_y);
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
            let translated = translate_rect(*rect, child_scroll_x, child_scroll_y);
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
            font,
        } => {
            emit_glyph_run_with_shadow(
                ctx,
                font,
                *x - child_scroll_x,
                *baseline_y - child_scroll_y,
                text,
                *font_size,
                *color,
                text_shadow,
                glyph_cache,
                list,
            )?;
        }
        LineCommand::InlineBox(_) => {}
    }
    Ok(())
}

#[inline(never)]
fn paint_box_leave(
    ctx: &PaintCtx<'_>,
    box_idx: usize,
    state: &PaintBoxState,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    if state.pushed_clip {
        list.push_item(DisplayItem::PopClip, ctx.limits)?;
    }

    if let (Some(lbox), Some(internal)) =
        (ctx.tree.boxes.get(box_idx), ctx.tree.internal.get(box_idx))
    {
        let paint = &internal.paint;
        if paint.focused {
            let border_rect = translate_rect(
                lbox.geometry.border_rect,
                state.eff_scroll_x,
                state.eff_scroll_y,
            );
            if border_rect.width > 0.0 && border_rect.height > 0.0 {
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
        }
    }

    if state.pushed_opacity {
        list.push_item(DisplayItem::PopOpacity, ctx.limits)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn paint_box(
    ctx: &mut PaintCtx<'_>,
    box_idx: usize,
    scroll_x: f32,
    scroll_y: f32,
    is_sc_root: bool,
    hoisted_skip: &HashSet<usize>,
    empty_skip: &HashSet<usize>,
    glyph_cache: &mut FrameGlyphCache,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    let Some(state) = paint_box_chrome_and_clip(ctx, box_idx, scroll_x, scroll_y, list)? else {
        return Ok(());
    };

    let tree = ctx.tree;
    let Some(internal) = tree.internal.get(box_idx) else {
        return Ok(());
    };

    let sc_children = if is_sc_root {
        Some(Box::new(collect_stacking_children(tree, box_idx)))
    } else {
        None
    };
    let active_skip = sc_children.as_deref().map_or(hoisted_skip, |sc| &sc.2);

    if let Some(sc) = sc_children.as_deref() {
        for &neg_idx in &sc.0 {
            paint_box(
                ctx,
                neg_idx,
                state.child_scroll_x,
                state.child_scroll_y,
                true,
                empty_skip,
                empty_skip,
                glyph_cache,
                list,
            )?;
        }
    }

    paint_box_replaced_and_forms(ctx, box_idx, &state, glyph_cache, list)?;

    for content in &internal.contents {
        match content {
            BoxContent::ChildBox(child_idx) => {
                if active_skip.contains(child_idx) {
                    continue;
                }
                let child_is_sc = tree
                    .internal
                    .get(*child_idx)
                    .is_some_and(|d| creates_stacking_context(&d.paint));
                paint_box(
                    ctx,
                    *child_idx,
                    state.child_scroll_x,
                    state.child_scroll_y,
                    child_is_sc,
                    active_skip,
                    empty_skip,
                    glyph_cache,
                    list,
                )?;
            }
            BoxContent::InlineLines(lines) => {
                for line in lines {
                    for cmd in &line.commands {
                        if let LineCommand::InlineBox(ib_idx) = cmd {
                            if active_skip.contains(ib_idx) {
                                continue;
                            }
                            let child_is_sc = tree
                                .internal
                                .get(*ib_idx)
                                .is_some_and(|d| creates_stacking_context(&d.paint));
                            paint_box(
                                ctx,
                                *ib_idx,
                                state.child_scroll_x,
                                state.child_scroll_y,
                                child_is_sc,
                                active_skip,
                                empty_skip,
                                glyph_cache,
                                list,
                            )?;
                        } else if internal.paint.visibility == lumen_css::Visibility::Visible {
                            paint_inline_line_cmd(
                                ctx,
                                cmd,
                                state.child_scroll_x,
                                state.child_scroll_y,
                                internal.paint.text_shadow,
                                glyph_cache,
                                list,
                            )?;
                        }
                    }
                }
            }
        }
    }

    if let Some(sc) = sc_children.as_deref() {
        for &pos_idx in &sc.1 {
            paint_box(
                ctx,
                pos_idx,
                state.child_scroll_x,
                state.child_scroll_y,
                true,
                empty_skip,
                empty_skip,
                glyph_cache,
                list,
            )?;
        }
    }

    paint_box_leave(ctx, box_idx, &state, list)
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
    let radio_side = border_rect.width.min(border_rect.height);
    let default_radii = match fc.kind {
        FormControlKind::Checkbox { .. } => BorderRadii::uniform(2.0),
        FormControlKind::Radio { .. } => BorderRadii::uniform(radio_side * 0.5),
        FormControlKind::Button => BorderRadii::uniform(4.0),
        FormControlKind::TextInput | FormControlKind::TextArea | FormControlKind::Select => {
            BorderRadii::uniform(3.0)
        }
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
            | FormControlKind::Radio { .. }
            | FormControlKind::TextInput
            | FormControlKind::TextArea
            | FormControlKind::Select => Color::WHITE,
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
            FormControlKind::Checkbox { .. }
            | FormControlKind::Radio { .. }
            | FormControlKind::Select => Color::rgba(100, 116, 139, 255),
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

    match fc.kind {
        FormControlKind::Checkbox { checked: true } => {
            let inset = (radio_side * 0.2).clamp(2.0, 4.0);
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
        FormControlKind::Radio { checked: true } => {
            let inset = (radio_side * 0.25).clamp(2.0, 4.0);
            let dot_side = (radio_side - inset * 2.0).max(0.0);
            if dot_side > 0.0 {
                let dot_x = border_rect.x + (border_rect.width - dot_side) * 0.5;
                let dot_y = border_rect.y + (border_rect.height - dot_side) * 0.5;
                list.push_item(
                    DisplayItem::FillRect {
                        rect: Rect::new(dot_x, dot_y, dot_side, dot_side),
                        color: Color::rgba(2, 132, 199, 255),
                        radii: BorderRadii::uniform(dot_side * 0.5),
                    },
                    limits,
                )?;
            }
        }
        FormControlKind::Select if border_rect.width >= 18.0 && border_rect.height >= 10.0 => {
            let cx = border_rect.x + border_rect.width - 10.0;
            let cy = border_rect.y + border_rect.height * 0.5;
            let indicator_color = Color::rgba(71, 85, 105, 255);
            let bars = [(8.0_f32, -2.0_f32), (5.0, -0.5), (2.0, 1.0)];
            for (w, dy) in bars {
                list.push_item(
                    DisplayItem::FillRect {
                        rect: Rect::new(cx - w * 0.5, cy + dy, w, 1.5),
                        color: indicator_color,
                        radii: BorderRadii::ZERO,
                    },
                    limits,
                )?;
            }
        }
        _ => {}
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn emit_form_control_text(
    ctx: &mut PaintCtx<'_>,
    fc: &FormControlPaint,
    font_request: &FontRequest<'_>,
    text_shadow: Option<lumen_css::TextShadowSpec>,
    border_rect: Rect,
    content_rect: Rect,
    glyph_cache: &mut FrameGlyphCache,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    if (fc.display_text.is_empty() && fc.selection.is_none())
        || matches!(
            fc.kind,
            FormControlKind::Checkbox { .. } | FormControlKind::Radio { .. }
        )
    {
        return Ok(());
    }

    let text_color = if fc.is_placeholder {
        Color::rgba(100, 116, 139, 255)
    } else {
        fc.text_color
    };

    let has_custom_pad = (content_rect.x - border_rect.x).abs() > 1e-4;
    let clip_rect = if matches!(fc.kind, FormControlKind::Select) {
        let left = if has_custom_pad {
            content_rect.x
        } else {
            border_rect.x + 6.0
        };
        let top = if has_custom_pad {
            content_rect.y
        } else {
            border_rect.y + 2.0
        };
        let right = (border_rect.x + border_rect.width - 18.0).max(left);
        let bottom = if has_custom_pad {
            content_rect.y + content_rect.height
        } else {
            border_rect.y + border_rect.height - 2.0
        };
        Rect::new(left, top, (right - left).max(0.0), (bottom - top).max(0.0))
    } else if has_custom_pad {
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

    let resolved_font = &ctx.fonts.resolve(font_request);
    let asc = resolved_font.ascender(fc.font_size);
    let desc = resolved_font.descender(fc.font_size);

    match fc.kind {
        FormControlKind::Button => {
            let text_w = resolved_font.measure_text(&fc.display_text, fc.font_size);
            let start_x = border_rect.x + (border_rect.width - text_w) * 0.5;
            let baseline_y = border_rect.y + (border_rect.height - (asc - desc)) * 0.5 + asc;
            emit_glyph_run_with_shadow(
                ctx,
                resolved_font,
                start_x,
                baseline_y,
                &fc.display_text,
                fc.font_size,
                text_color,
                text_shadow,
                glyph_cache,
                list,
            )?;
        }
        FormControlKind::TextInput | FormControlKind::Select => {
            let baseline_y = border_rect.y + (border_rect.height - (asc - desc)) * 0.5 + asc;
            emit_glyph_run_with_shadow(
                ctx,
                resolved_font,
                clip_rect.x,
                baseline_y,
                &fc.display_text,
                fc.font_size,
                text_color,
                text_shadow,
                glyph_cache,
                list,
            )?;
        }
        FormControlKind::TextArea => text_area::emit(
            ctx,
            fc,
            resolved_font,
            clip_rect,
            text_color,
            text_shadow,
            glyph_cache,
            list,
        )?,
        FormControlKind::Checkbox { .. } | FormControlKind::Radio { .. } => {}
    }

    list.push_item(DisplayItem::PopClip, ctx.limits)?;
    Ok(())
}

fn validate_raster_buffer(limits: &ResourceLimits, width: u32, height: u32) -> Option<usize> {
    match limits.validate_image_dimensions(width, height) {
        Ok(len) => Some(len),
        Err(violation) => {
            let _ = lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Layout,
                violation.kind.as_str(),
                violation.to_string(),
            );
            None
        }
    }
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
    let Some(byte_len) = validate_raster_buffer(limits, img_w, img_h) else {
        return Ok(());
    };
    let total_len = (dx.abs() * border_rect.width + dy.abs() * border_rect.height).max(1e-4);
    let mut pixels = vec![0u8; byte_len];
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

fn emit_radial_gradient_item(
    ctx: &PaintCtx<'_>,
    rg: &lumen_css::RadialGradient,
    page_border_rect: Rect,
    radii: BorderRadii,
    scroll_x: f32,
    scroll_y: f32,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    if page_border_rect.width <= 0.0 || page_border_rect.height <= 0.0 || rg.stops.is_empty() {
        return Ok(());
    }
    let translated = translate_rect(page_border_rect, scroll_x, scroll_y);
    if !rect_intersects_viewport(translated, ctx.vp_w, ctx.vp_h) {
        return Ok(());
    }
    let img_w = page_border_rect.width.ceil().clamp(1.0, 256.0) as u32;
    let img_h = page_border_rect.height.ceil().clamp(1.0, 256.0) as u32;
    let Some(byte_len) = validate_raster_buffer(ctx.limits, img_w, img_h) else {
        return Ok(());
    };
    let cx = img_w as f32 * 0.5;
    let cy = img_h as f32 * 0.5;
    let rx = cx.max(1e-4);
    let ry = cy.max(1e-4);
    let mut pixels = vec![0u8; byte_len];
    for py in 0..img_h {
        let dy = (py as f32 + 0.5 - cy) / ry;
        for px in 0..img_w {
            let dx = (px as f32 + 0.5 - cx) / rx;
            let t = dx.hypot(dy).clamp(0.0, 1.0);
            let c = sample_gradient_stops(&rg.stops, t);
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
                rect: translated,
                radii,
            },
            ctx.limits,
        )?;
    }
    emit_raw_image_item(
        ctx,
        page_border_rect,
        scroll_x,
        scroll_y,
        img_w,
        img_h,
        &pixels,
        list,
    )?;
    if rounded {
        list.push_item(DisplayItem::PopClip, ctx.limits)?;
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

fn compute_object_fit_rect(
    content_rect: Rect,
    src_w: u32,
    src_h: u32,
    object_fit: lumen_css::ObjectFit,
) -> (Rect, bool) {
    if content_rect.width <= 0.0 || content_rect.height <= 0.0 || src_w == 0 || src_h == 0 {
        return (content_rect, false);
    }
    let cw = content_rect.width;
    let ch = content_rect.height;
    let sw = src_w as f32;
    let sh = src_h as f32;
    match object_fit {
        lumen_css::ObjectFit::Fill => (content_rect, false),
        lumen_css::ObjectFit::Contain => {
            let scale = (cw / sw).min(ch / sh);
            let dw = sw * scale;
            let dh = sh * scale;
            let dx = content_rect.x + (cw - dw) * 0.5;
            let dy = content_rect.y + (ch - dh) * 0.5;
            (Rect::new(dx, dy, dw, dh), false)
        }
        lumen_css::ObjectFit::Cover => {
            let scale = (cw / sw).max(ch / sh);
            let dw = sw * scale;
            let dh = sh * scale;
            let dx = content_rect.x + (cw - dw) * 0.5;
            let dy = content_rect.y + (ch - dh) * 0.5;
            (Rect::new(dx, dy, dw, dh), true)
        }
    }
}

fn validate_raw_image_pixels(width: u32, height: u32, rgba_pixels: &[u8]) -> bool {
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
        return false;
    }
    width > 0 && height > 0
}

#[allow(clippy::too_many_arguments)]
fn emit_fitted_image_item(
    ctx: &PaintCtx<'_>,
    content_rect: Rect,
    scroll_x: f32,
    scroll_y: f32,
    object_fit: lumen_css::ObjectFit,
    width: u32,
    height: u32,
    rgba_pixels: &[u8],
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    if !validate_raw_image_pixels(width, height, rgba_pixels) {
        return Ok(());
    }
    let (draw_rect, needs_clip) = compute_object_fit_rect(content_rect, width, height, object_fit);
    emit_object_fit_image(
        ctx,
        content_rect,
        draw_rect,
        needs_clip,
        scroll_x,
        scroll_y,
        width,
        height,
        rgba_pixels,
        list,
    )
}

#[allow(clippy::too_many_arguments)]
fn emit_object_fit_image(
    ctx: &PaintCtx<'_>,
    content_rect: Rect,
    draw_rect: Rect,
    needs_clip: bool,
    scroll_x: f32,
    scroll_y: f32,
    width: u32,
    height: u32,
    rgba_pixels: &[u8],
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    if !validate_raw_image_pixels(width, height, rgba_pixels) {
        return Ok(());
    }
    let clipped_content_rect = translate_rect(content_rect, scroll_x, scroll_y);
    let draw_vp_rect = translate_rect(draw_rect, scroll_x, scroll_y);
    if !rect_intersects_viewport(draw_vp_rect, ctx.vp_w, ctx.vp_h) {
        return Ok(());
    }
    if needs_clip {
        if !rect_intersects_viewport(clipped_content_rect, ctx.vp_w, ctx.vp_h) {
            return Ok(());
        }
        list.push_item(
            DisplayItem::PushClip {
                rect: clipped_content_rect,
                radii: BorderRadii::ZERO,
            },
            ctx.limits,
        )?;
    }
    list.push_item(
        DisplayItem::DrawImage {
            rect: draw_vp_rect,
            width,
            height,
            rgba_pixels: rgba_pixels.to_vec(),
        },
        ctx.limits,
    )?;
    if needs_clip {
        list.push_item(DisplayItem::PopClip, ctx.limits)?;
    }
    Ok(())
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
    if !validate_raw_image_pixels(width, height, rgba_pixels) {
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

#[derive(Clone, Copy)]
struct SvgViewTransform {
    vb_x: f32,
    vb_y: f32,
    scale_x: f32,
    scale_y: f32,
}

impl SvgViewTransform {
    fn map_x(self, px: f32) -> f32 {
        (px - self.vb_x) * self.scale_x
    }

    fn map_y(self, py: f32) -> f32 {
        (py - self.vb_y) * self.scale_y
    }

    fn map_w(self, pw: f32) -> f32 {
        pw * self.scale_x
    }

    fn map_h(self, ph: f32) -> f32 {
        ph * self.scale_y
    }

    fn map_radius(self, r: f32) -> f32 {
        r * ((self.scale_x + self.scale_y) * 0.5).max(0.0)
    }

    fn map_stroke_width(self, sw: f32) -> f32 {
        (sw * self.scale_x.min(self.scale_y)).clamp(1e-3, 64.0)
    }
}

#[derive(Clone, Copy)]
struct SvgStyleState {
    fill: Option<lumen_css::ColorRgba>,
    stroke: Option<lumen_css::ColorRgba>,
    stroke_width: f32,
    opacity: f32,
}

impl SvgStyleState {
    fn root_default() -> Self {
        Self {
            fill: Some(lumen_css::ColorRgba::BLACK),
            stroke: None,
            stroke_width: 1.0,
            opacity: 1.0,
        }
    }

    fn fill_rgba(self) -> Option<[u8; 4]> {
        self.fill.map(|c| apply_svg_opacity(c, self.opacity))
    }

    fn stroke_rgba(self) -> Option<[u8; 4]> {
        self.stroke.map(|c| apply_svg_opacity(c, self.opacity))
    }
}

fn apply_svg_opacity(c: lumen_css::ColorRgba, opacity: f32) -> [u8; 4] {
    let eff_a = (f32::from(c.a) * opacity.clamp(0.0, 1.0))
        .round()
        .clamp(0.0, 255.0) as u8;
    [c.r, c.g, c.b, eff_a]
}

fn parse_svg_paint_color(spec: &str) -> Option<Option<lumen_css::ColorRgba>> {
    let trimmed = spec.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("inherit") {
        return None;
    }
    if trimmed.eq_ignore_ascii_case("none") {
        return Some(None);
    }
    if trimmed.eq_ignore_ascii_case("transparent") {
        return Some(Some(lumen_css::ColorRgba::TRANSPARENT));
    }
    lumen_css::parse_css_color(trimmed).map(Some)
}

fn parse_svg_number(raw: &str) -> Option<f32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let slice = if trimmed.len() >= 2
        && trimmed.is_char_boundary(trimmed.len() - 2)
        && trimmed[trimmed.len() - 2..].eq_ignore_ascii_case("px")
    {
        trimmed[..trimmed.len() - 2].trim()
    } else {
        trimmed
    };
    let val = slice.parse::<f32>().ok()?;
    val.is_finite().then_some(val)
}

fn svg_prop(
    doc: &Document,
    node_id: NodeId,
    prop: &str,
    check_inline_style: bool,
) -> Option<String> {
    if check_inline_style {
        if let Some(v) = doc.get_inline_style_property(node_id, prop) {
            return Some(v);
        }
    }
    doc.get_attribute(node_id, prop).map(str::to_owned)
}

fn resolve_svg_style(
    doc: &Document,
    node_id: NodeId,
    parent: SvgStyleState,
    check_inline_opacity: bool,
) -> SvgStyleState {
    let mut next = parent;
    if let Some(fill_spec) = svg_prop(doc, node_id, "fill", true) {
        if let Some(parsed) = parse_svg_paint_color(&fill_spec) {
            next.fill = parsed;
        }
    }
    if let Some(stroke_spec) = svg_prop(doc, node_id, "stroke", true) {
        if let Some(parsed) = parse_svg_paint_color(&stroke_spec) {
            next.stroke = parsed;
        }
    }
    if let Some(sw_spec) = svg_prop(doc, node_id, "stroke-width", true) {
        if let Some(sw) = parse_svg_number(&sw_spec) {
            if sw >= 0.0 {
                next.stroke_width = sw;
            }
        }
    }
    if let Some(op_spec) = svg_prop(doc, node_id, "opacity", check_inline_opacity) {
        if let Some(op) = parse_svg_number(&op_spec) {
            next.opacity = (next.opacity * op.clamp(0.0, 1.0)).clamp(0.0, 1.0);
        }
    }
    next
}

fn step_svg_segment(ctx: &mut PaintCtx<'_>, seg_budget: &mut BudgetCounter) -> bool {
    if let Err(violation) = seg_budget.step() {
        if !ctx.svg_segments_logged {
            ctx.svg_segments_logged = true;
            let _ = lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Layout,
                violation.kind.as_str(),
                violation.to_string(),
            );
        }
        return false;
    }
    true
}

fn svg_attr_num(doc: &Document, node_id: NodeId, name: &str) -> Option<f32> {
    doc.get_attribute(node_id, name).and_then(parse_svg_number)
}

fn is_non_rendered_svg_container(tag: &str) -> bool {
    tag.eq_ignore_ascii_case("defs")
        || tag.eq_ignore_ascii_case("title")
        || tag.eq_ignore_ascii_case("desc")
        || tag.eq_ignore_ascii_case("metadata")
        || tag.eq_ignore_ascii_case("style")
        || tag.eq_ignore_ascii_case("script")
        || tag.eq_ignore_ascii_case("clippath")
        || tag.eq_ignore_ascii_case("mask")
        || tag.eq_ignore_ascii_case("lineargradient")
        || tag.eq_ignore_ascii_case("radialgradient")
        || tag.eq_ignore_ascii_case("pattern")
}

struct SvgNumberScanner<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> SvgNumberScanner<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws_commas(&mut self) {
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_whitespace() || b == b',' {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn is_eof(&mut self) -> bool {
        self.skip_ws_commas();
        self.pos >= self.bytes.len()
    }

    fn take_cmd(&mut self) -> Option<u8> {
        self.skip_ws_commas();
        let &b = self.bytes.get(self.pos)?;
        if b.is_ascii_alphabetic() {
            self.pos += 1;
            Some(b)
        } else {
            None
        }
    }

    fn next_number(&mut self) -> Option<f32> {
        self.skip_ws_commas();
        let start = self.pos;
        let &first = self.bytes.get(self.pos)?;
        if first.is_ascii_alphabetic() {
            return None;
        }
        if first == b'+' || first == b'-' {
            self.pos += 1;
        }
        let mut saw_digit = false;
        let mut saw_dot = false;
        while let Some(&b) = self.bytes.get(self.pos) {
            if b.is_ascii_digit() {
                saw_digit = true;
                self.pos += 1;
            } else if b == b'.' && !saw_dot {
                saw_dot = true;
                self.pos += 1;
            } else {
                break;
            }
        }
        if !saw_digit {
            self.pos = start;
            return None;
        }
        if let Some(&e) = self.bytes.get(self.pos) {
            if e == b'e' || e == b'E' {
                let exp_mark = self.pos;
                self.pos += 1;
                if let Some(&sign) = self.bytes.get(self.pos) {
                    if sign == b'+' || sign == b'-' {
                        self.pos += 1;
                    }
                }
                let mut exp_digits = 0usize;
                while let Some(&d) = self.bytes.get(self.pos) {
                    if d.is_ascii_digit() {
                        exp_digits += 1;
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                if exp_digits == 0 {
                    self.pos = exp_mark;
                }
            }
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos]).ok()?;
        let val = s.parse::<f32>().ok()?;
        if val.is_finite() {
            Some(val)
        } else {
            self.pos = start;
            None
        }
    }
}

fn finish_svg_path_paint(surface: &mut CanvasSurface, style: SvgStyleState, xf: SvgViewTransform) {
    if let Some(fill) = style.fill_rgba() {
        surface.fill_rgba = fill;
        surface.fill_path();
    }
    if style.stroke_width > 0.0 {
        if let Some(stroke) = style.stroke_rgba() {
            surface.stroke_rgba = stroke;
            surface.line_width = xf.map_stroke_width(style.stroke_width);
            surface.stroke_path();
        }
    }
}

fn rasterize_svg_rect(
    ctx: &mut PaintCtx<'_>,
    node_id: NodeId,
    style: SvgStyleState,
    xf: SvgViewTransform,
    seg_budget: &mut BudgetCounter,
    surface: &mut CanvasSurface,
) -> bool {
    let doc = ctx.doc;
    let x = svg_attr_num(doc, node_id, "x").unwrap_or(0.0);
    let y = svg_attr_num(doc, node_id, "y").unwrap_or(0.0);
    let w = svg_attr_num(doc, node_id, "width").unwrap_or(0.0);
    let h = svg_attr_num(doc, node_id, "height").unwrap_or(0.0);
    if w <= 0.0 || h <= 0.0 {
        return true;
    }
    if !step_svg_segment(ctx, seg_budget) {
        return false;
    }
    let rx = xf.map_x(x);
    let ry = xf.map_y(y);
    let rw = xf.map_w(w);
    let rh = xf.map_h(h);
    if let Some(fill) = style.fill_rgba() {
        surface.fill_rgba = fill;
        surface.fill_rect(rx, ry, rw, rh);
    }
    if style.stroke_width > 0.0 {
        if let Some(stroke) = style.stroke_rgba() {
            surface.stroke_rgba = stroke;
            surface.line_width = xf.map_stroke_width(style.stroke_width);
            surface.stroke_rect(rx, ry, rw, rh);
        }
    }
    true
}

fn rasterize_svg_circle(
    ctx: &mut PaintCtx<'_>,
    node_id: NodeId,
    style: SvgStyleState,
    xf: SvgViewTransform,
    seg_budget: &mut BudgetCounter,
    surface: &mut CanvasSurface,
) -> bool {
    let doc = ctx.doc;
    let cx = svg_attr_num(doc, node_id, "cx").unwrap_or(0.0);
    let cy = svg_attr_num(doc, node_id, "cy").unwrap_or(0.0);
    let r = svg_attr_num(doc, node_id, "r").unwrap_or(0.0);
    if r <= 0.0 {
        return true;
    }
    let mapped_r = xf.map_radius(r);
    if mapped_r <= 0.0 {
        return true;
    }
    if !step_svg_segment(ctx, seg_budget) {
        return false;
    }
    surface.begin_path();
    surface.arc(
        xf.map_x(cx),
        xf.map_y(cy),
        mapped_r,
        0.0,
        std::f32::consts::TAU,
    );
    finish_svg_path_paint(surface, style, xf);
    true
}

fn rasterize_svg_line(
    ctx: &mut PaintCtx<'_>,
    node_id: NodeId,
    style: SvgStyleState,
    xf: SvgViewTransform,
    seg_budget: &mut BudgetCounter,
    surface: &mut CanvasSurface,
) -> bool {
    let doc = ctx.doc;
    let x1 = svg_attr_num(doc, node_id, "x1").unwrap_or(0.0);
    let y1 = svg_attr_num(doc, node_id, "y1").unwrap_or(0.0);
    let x2 = svg_attr_num(doc, node_id, "x2").unwrap_or(0.0);
    let y2 = svg_attr_num(doc, node_id, "y2").unwrap_or(0.0);
    if !step_svg_segment(ctx, seg_budget) {
        return false;
    }
    if style.stroke_width > 0.0 {
        if let Some(stroke) = style.stroke_rgba() {
            surface.begin_path();
            surface.move_to(xf.map_x(x1), xf.map_y(y1));
            surface.line_to(xf.map_x(x2), xf.map_y(y2));
            surface.stroke_rgba = stroke;
            surface.line_width = xf.map_stroke_width(style.stroke_width);
            surface.stroke_path();
        }
    }
    true
}

fn rasterize_svg_poly(
    ctx: &mut PaintCtx<'_>,
    node_id: NodeId,
    style: SvgStyleState,
    xf: SvgViewTransform,
    close: bool,
    seg_budget: &mut BudgetCounter,
    surface: &mut CanvasSurface,
) -> bool {
    let Some(raw_points) = ctx.doc.get_attribute(node_id, "points") else {
        return true;
    };
    let mut scanner = SvgNumberScanner::new(raw_points);
    let Some(first_x) = scanner.next_number() else {
        return true;
    };
    let Some(first_y) = scanner.next_number() else {
        return true;
    };

    surface.begin_path();
    surface.move_to(xf.map_x(first_x), xf.map_y(first_y));
    let mut count = 1usize;
    let mut ok = true;
    while let (Some(px), Some(py)) = (scanner.next_number(), scanner.next_number()) {
        if !step_svg_segment(ctx, seg_budget) {
            ok = false;
            break;
        }
        surface.line_to(xf.map_x(px), xf.map_y(py));
        count += 1;
    }
    if ok && close && count >= 2 {
        if step_svg_segment(ctx, seg_budget) {
            surface.line_to(xf.map_x(first_x), xf.map_y(first_y));
        } else {
            ok = false;
        }
    }
    finish_svg_path_paint(surface, style, xf);
    ok
}

fn rasterize_svg_path(
    ctx: &mut PaintCtx<'_>,
    node_id: NodeId,
    style: SvgStyleState,
    xf: SvgViewTransform,
    seg_budget: &mut BudgetCounter,
    surface: &mut CanvasSurface,
) -> bool {
    let Some(d_attr) = ctx.doc.get_attribute(node_id, "d") else {
        return true;
    };
    let mut scanner = SvgNumberScanner::new(d_attr);
    surface.begin_path();

    let mut cur_x = 0.0_f32;
    let mut cur_y = 0.0_f32;
    let mut start_x = 0.0_f32;
    let mut start_y = 0.0_f32;
    let mut has_subpath = false;
    let mut pending_moveto = false;
    let mut active_cmd: Option<u8> = None;
    let mut ok = true;

    while !scanner.is_eof() {
        if let Some(cmd) = scanner.take_cmd() {
            if cmd == b'Z' || cmd == b'z' {
                if !step_svg_segment(ctx, seg_budget) {
                    ok = false;
                    break;
                }
                pending_moveto = false;
                if has_subpath {
                    surface.line_to(xf.map_x(start_x), xf.map_y(start_y));
                    cur_x = start_x;
                    cur_y = start_y;
                }
                active_cmd = None;
                continue;
            }
            active_cmd = Some(cmd);
        }

        let Some(cmd) = active_cmd else {
            break;
        };

        match cmd {
            b'M' | b'm' => {
                let (Some(x), Some(y)) = (scanner.next_number(), scanner.next_number()) else {
                    break;
                };
                if pending_moveto && !step_svg_segment(ctx, seg_budget) {
                    ok = false;
                    break;
                }
                let (nx, ny) = if cmd == b'm' {
                    (cur_x + x, cur_y + y)
                } else {
                    (x, y)
                };
                surface.move_to(xf.map_x(nx), xf.map_y(ny));
                cur_x = nx;
                cur_y = ny;
                start_x = nx;
                start_y = ny;
                has_subpath = true;
                pending_moveto = true;
                active_cmd = Some(if cmd == b'm' { b'l' } else { b'L' });
            }
            b'L' | b'l' => {
                let (Some(x), Some(y)) = (scanner.next_number(), scanner.next_number()) else {
                    break;
                };
                if !step_svg_segment(ctx, seg_budget) {
                    ok = false;
                    break;
                }
                pending_moveto = false;
                if !has_subpath {
                    surface.move_to(xf.map_x(cur_x), xf.map_y(cur_y));
                    start_x = cur_x;
                    start_y = cur_y;
                    has_subpath = true;
                }
                let (nx, ny) = if cmd == b'l' {
                    (cur_x + x, cur_y + y)
                } else {
                    (x, y)
                };
                surface.line_to(xf.map_x(nx), xf.map_y(ny));
                cur_x = nx;
                cur_y = ny;
            }
            b'H' | b'h' => {
                let Some(x) = scanner.next_number() else {
                    break;
                };
                if !step_svg_segment(ctx, seg_budget) {
                    ok = false;
                    break;
                }
                pending_moveto = false;
                if !has_subpath {
                    surface.move_to(xf.map_x(cur_x), xf.map_y(cur_y));
                    start_x = cur_x;
                    start_y = cur_y;
                    has_subpath = true;
                }
                let nx = if cmd == b'h' { cur_x + x } else { x };
                surface.line_to(xf.map_x(nx), xf.map_y(cur_y));
                cur_x = nx;
            }
            b'V' | b'v' => {
                let Some(y) = scanner.next_number() else {
                    break;
                };
                if !step_svg_segment(ctx, seg_budget) {
                    ok = false;
                    break;
                }
                pending_moveto = false;
                if !has_subpath {
                    surface.move_to(xf.map_x(cur_x), xf.map_y(cur_y));
                    start_x = cur_x;
                    start_y = cur_y;
                    has_subpath = true;
                }
                let ny = if cmd == b'v' { cur_y + y } else { y };
                surface.line_to(xf.map_x(cur_x), xf.map_y(ny));
                cur_y = ny;
            }
            b'C' | b'c' | b'S' | b's' | b'Q' | b'q' | b'T' | b't' | b'A' | b'a' => {
                let skip_count = match cmd {
                    b'C' | b'c' => 4,
                    b'S' | b's' | b'Q' | b'q' => 2,
                    b'A' | b'a' => 5,
                    _ => 0,
                };
                let mut valid = true;
                for _ in 0..skip_count {
                    if scanner.next_number().is_none() {
                        valid = false;
                        break;
                    }
                }
                if !valid {
                    break;
                }
                let (Some(x), Some(y)) = (scanner.next_number(), scanner.next_number()) else {
                    break;
                };
                if !step_svg_segment(ctx, seg_budget) {
                    ok = false;
                    break;
                }
                pending_moveto = false;
                if !has_subpath {
                    surface.move_to(xf.map_x(cur_x), xf.map_y(cur_y));
                    start_x = cur_x;
                    start_y = cur_y;
                    has_subpath = true;
                }
                let is_rel = cmd.is_ascii_lowercase();
                let (nx, ny) = if is_rel {
                    (cur_x + x, cur_y + y)
                } else {
                    (x, y)
                };
                surface.line_to(xf.map_x(nx), xf.map_y(ny));
                cur_x = nx;
                cur_y = ny;
            }
            _ => break,
        }
    }

    finish_svg_path_paint(surface, style, xf);
    ok
}

/// Rasterizes an `<svg>` element from `doc` into a bounded [`LayoutImage`] at its intrinsic
/// dimensions. Returns `None` if dimensions exceed `limits`.
pub(crate) fn rasterize_svg_document(
    doc: &Document,
    svg_id: NodeId,
    limits: &ResourceLimits,
) -> Option<LayoutImage> {
    let (w, h) = svg_intrinsic_dimensions(doc, svg_id);
    let tree = InternalTree::default();
    let fonts = FontRegistry::new(Font::builtin_test_font());
    let images = HashMap::new();
    let mut ctx = PaintCtx {
        doc,
        tree: &tree,
        fonts: &fonts,
        images: &images,
        canvas_bg: Color::rgba(0, 0, 0, 0),
        vp_w: w as f32,
        vp_h: h as f32,
        limits,
        svg_elements_seen: 0,
        svg_elements_logged: false,
        svg_segments_logged: false,
        shadow_blur_logged: false,
    };
    let surface = rasterize_svg_into_surface(&mut ctx, svg_id, w, h)?;
    Some(LayoutImage {
        width: surface.width,
        height: surface.height,
        rgba_pixels: surface.rgba_pixels,
    })
}

fn rasterize_svg_into_surface(
    ctx: &mut PaintCtx<'_>,
    svg_id: NodeId,
    w: u32,
    h: u32,
) -> Option<CanvasSurface> {
    let doc = ctx.doc;
    let byte_len = validate_raster_buffer(ctx.limits, w, h)?;
    let mut surface = CanvasSurface::new(w, h, byte_len);

    let xf = match parse_svg_viewbox(doc, svg_id) {
        Some((vx, vy, vw, vh)) if vw > 0.0 && vh > 0.0 => SvgViewTransform {
            vb_x: vx,
            vb_y: vy,
            scale_x: w as f32 / vw,
            scale_y: h as f32 / vh,
        },
        _ => SvgViewTransform {
            vb_x: 0.0,
            vb_y: 0.0,
            scale_x: 1.0,
            scale_y: 1.0,
        },
    };

    let root_style = resolve_svg_style(doc, svg_id, SvgStyleState::root_default(), false);
    let mut seg_budget =
        BudgetCounter::new(LimitKind::SvgPathSegments, ctx.limits.max_svg_path_segments);
    let mut stack: Vec<(NodeId, SvgStyleState)> = Vec::new();
    for child in doc.children(svg_id).into_iter().rev() {
        stack.push((child, root_style));
    }

    let max_visits = doc.node_count();
    let mut visited = 0usize;
    while let Some((node_id, parent_style)) = stack.pop() {
        if visited >= max_visits {
            break;
        }
        visited += 1;
        let Some(tag) = doc.tag_name(node_id) else {
            continue;
        };
        if is_non_rendered_svg_container(tag) {
            continue;
        }
        let style = resolve_svg_style(doc, node_id, parent_style, true);
        let keep_going = if tag.eq_ignore_ascii_case("rect") {
            rasterize_svg_rect(ctx, node_id, style, xf, &mut seg_budget, &mut surface)
        } else if tag.eq_ignore_ascii_case("circle") {
            rasterize_svg_circle(ctx, node_id, style, xf, &mut seg_budget, &mut surface)
        } else if tag.eq_ignore_ascii_case("line") {
            rasterize_svg_line(ctx, node_id, style, xf, &mut seg_budget, &mut surface)
        } else if tag.eq_ignore_ascii_case("polyline") {
            rasterize_svg_poly(
                ctx,
                node_id,
                style,
                xf,
                false,
                &mut seg_budget,
                &mut surface,
            )
        } else if tag.eq_ignore_ascii_case("polygon") {
            rasterize_svg_poly(ctx, node_id, style, xf, true, &mut seg_budget, &mut surface)
        } else if tag.eq_ignore_ascii_case("path") {
            rasterize_svg_path(ctx, node_id, style, xf, &mut seg_budget, &mut surface)
        } else {
            for child in doc.children(node_id).into_iter().rev() {
                stack.push((child, style));
            }
            true
        };
        if !keep_going {
            break;
        }
    }
    Some(surface)
}

fn emit_inline_svg_item(
    ctx: &mut PaintCtx<'_>,
    svg_id: NodeId,
    content_rect: Rect,
    object_fit: lumen_css::ObjectFit,
    scroll_x: f32,
    scroll_y: f32,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    ctx.svg_elements_seen = ctx.svg_elements_seen.saturating_add(1);
    if let Err(violation) = check_limit(
        LimitKind::SvgElements,
        ctx.svg_elements_seen,
        ctx.limits.max_svg_elements,
    ) {
        if !ctx.svg_elements_logged {
            ctx.svg_elements_logged = true;
            let _ = lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Layout,
                violation.kind.as_str(),
                violation.to_string(),
            );
        }
        return Ok(());
    }

    let (intr_w, intr_h) = svg_intrinsic_dimensions(ctx.doc, svg_id);
    let (draw_rect, needs_clip) = compute_object_fit_rect(content_rect, intr_w, intr_h, object_fit);
    let w = if draw_rect.width.is_finite() && draw_rect.width > 0.0 {
        draw_rect.width.round().max(1.0) as u32
    } else {
        intr_w
    };
    let h = if draw_rect.height.is_finite() && draw_rect.height > 0.0 {
        draw_rect.height.round().max(1.0) as u32
    } else {
        intr_h
    };

    let Some(surface) = rasterize_svg_into_surface(ctx, svg_id, w, h) else {
        return Ok(());
    };

    emit_object_fit_image(
        ctx,
        content_rect,
        draw_rect,
        needs_clip,
        scroll_x,
        scroll_y,
        surface.width,
        surface.height,
        &surface.rgba_pixels,
        list,
    )
}

fn clamp_shadow_blur(ctx: &mut PaintCtx<'_>, blur_radius: f32) -> f32 {
    let max_blur = ctx.limits.max_shadow_blur_px as f32;
    if (!blur_radius.is_finite() || blur_radius > max_blur) && !ctx.shadow_blur_logged {
        ctx.shadow_blur_logged = true;
        let requested = if blur_radius.is_finite() {
            blur_radius.max(0.0).ceil() as usize
        } else {
            usize::MAX
        };
        let msg = match check_limit(
            LimitKind::ShadowBlurPx,
            requested,
            ctx.limits.max_shadow_blur_px as usize,
        ) {
            Err(violation) => violation.to_string(),
            Ok(()) => format!(
                "limit {} exceeded: requested {blur_radius}, max {}",
                LimitKind::ShadowBlurPx.as_str(),
                ctx.limits.max_shadow_blur_px
            ),
        };
        let _ = lumen_error::record(
            ErrorTier::Medium,
            Subsystem::Layout,
            LimitKind::ShadowBlurPx.as_str(),
            msg,
        );
    }
    if blur_radius.is_nan() {
        0.0
    } else {
        blur_radius.clamp(0.0, max_blur)
    }
}

fn shadow_corner_radius(r: f32, spread: f32) -> f32 {
    if r <= 0.0 || !r.is_finite() {
        0.0
    } else {
        (r + spread).max(0.0)
    }
}

fn shadow_radii(radii: BorderRadii, spread: f32) -> BorderRadii {
    BorderRadii {
        top_left: shadow_corner_radius(radii.top_left, spread),
        top_right: shadow_corner_radius(radii.top_right, spread),
        bottom_right: shadow_corner_radius(radii.bottom_right, spread),
        bottom_left: shadow_corner_radius(radii.bottom_left, spread),
    }
}

fn clamp_rounded_rect_radii(radii: BorderRadii, width: f32, height: f32) -> BorderRadii {
    if width <= 0.0 || height <= 0.0 {
        return BorderRadii::ZERO;
    }
    let mut tl = radii.top_left.max(0.0);
    let mut tr = radii.top_right.max(0.0);
    let mut br = radii.bottom_right.max(0.0);
    let mut bl = radii.bottom_left.max(0.0);

    let mut scale = 1.0_f32;
    let top_sum = tl + tr;
    if top_sum > width && top_sum > 0.0 {
        scale = scale.min(width / top_sum);
    }
    let bottom_sum = bl + br;
    if bottom_sum > width && bottom_sum > 0.0 {
        scale = scale.min(width / bottom_sum);
    }
    let left_sum = tl + bl;
    if left_sum > height && left_sum > 0.0 {
        scale = scale.min(height / left_sum);
    }
    let right_sum = tr + br;
    if right_sum > height && right_sum > 0.0 {
        scale = scale.min(height / right_sum);
    }
    if scale < 1.0 {
        tl *= scale;
        tr *= scale;
        br *= scale;
        bl *= scale;
    }
    BorderRadii {
        top_left: tl,
        top_right: tr,
        bottom_right: br,
        bottom_left: bl,
    }
}

#[allow(clippy::too_many_arguments)]
fn distance_outside_rounded_rect(
    x: f32,
    y: f32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    r: BorderRadii,
) -> f32 {
    if x < x0 + r.top_left && y < y0 + r.top_left {
        ((x - (x0 + r.top_left)).hypot(y - (y0 + r.top_left)) - r.top_left).max(0.0)
    } else if x > x1 - r.top_right && y < y0 + r.top_right {
        ((x - (x1 - r.top_right)).hypot(y - (y0 + r.top_right)) - r.top_right).max(0.0)
    } else if x > x1 - r.bottom_right && y > y1 - r.bottom_right {
        ((x - (x1 - r.bottom_right)).hypot(y - (y1 - r.bottom_right)) - r.bottom_right).max(0.0)
    } else if x < x0 + r.bottom_left && y > y1 - r.bottom_left {
        ((x - (x0 + r.bottom_left)).hypot(y - (y1 - r.bottom_left)) - r.bottom_left).max(0.0)
    } else {
        let dx = (x0 - x).max(x - x1).max(0.0);
        let dy = (y0 - y).max(y - y1).max(0.0);
        dx.hypot(dy)
    }
}

fn emit_box_shadow(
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

    let sx = page_border_rect.x + offset_x - spread;
    let sy = page_border_rect.y + offset_y - spread;
    let sw = (page_border_rect.width + 2.0 * spread).max(0.0);
    let sh = (page_border_rect.height + 2.0 * spread).max(0.0);
    if sw <= 0.0 || sh <= 0.0 {
        return Ok(());
    }

    let s_radii = shadow_radii(border_radii, spread);
    if blur <= 0.5 {
        let vp_rect = translate_rect(Rect::new(sx, sy, sw, sh), scroll_x, scroll_y);
        if rect_intersects_viewport(vp_rect, ctx.vp_w, ctx.vp_h) {
            list.push_item(
                DisplayItem::FillRect {
                    rect: vp_rect,
                    color: Color::rgba(bs.color.r, bs.color.g, bs.color.b, bs.color.a),
                    radii: s_radii,
                },
                ctx.limits,
            )?;
        }
        return Ok(());
    }

    let w_f = (sw + 2.0 * blur).ceil().max(1.0);
    let h_f = (sh + 2.0 * blur).ceil().max(1.0);
    let w = if w_f.is_finite() && w_f <= u32::MAX as f32 {
        w_f as u32
    } else {
        u32::MAX
    };
    let h = if h_f.is_finite() && h_f <= u32::MAX as f32 {
        h_f as u32
    } else {
        u32::MAX
    };
    let dest_page_rect = Rect::new(sx - blur, sy - blur, w as f32, h as f32);
    let dest_vp_rect = translate_rect(dest_page_rect, scroll_x, scroll_y);
    if !rect_intersects_viewport(dest_vp_rect, ctx.vp_w, ctx.vp_h) {
        return Ok(());
    }

    let Some(byte_len) = validate_raster_buffer(ctx.limits, w, h) else {
        return Ok(());
    };

    let clamped_radii = clamp_rounded_rect_radii(s_radii, sw, sh);
    let mut pixels = vec![0u8; byte_len];
    for py in 0..h {
        let y = py as f32 + 0.5;
        for px in 0..w {
            let x = px as f32 + 0.5;
            let d = distance_outside_rounded_rect(
                x,
                y,
                blur,
                blur,
                blur + sw,
                blur + sh,
                clamped_radii,
            );
            let falloff = (1.0 - d / blur).clamp(0.0, 1.0);
            let alpha = (f32::from(bs.color.a) * falloff * falloff)
                .round()
                .clamp(0.0, 255.0) as u8;
            let idx = ((py as usize) * (w as usize) + (px as usize)) * 4;
            pixels[idx] = bs.color.r;
            pixels[idx + 1] = bs.color.g;
            pixels[idx + 2] = bs.color.b;
            pixels[idx + 3] = alpha;
        }
    }

    emit_raw_image_item(ctx, dest_page_rect, scroll_x, scroll_y, w, h, &pixels, list)
}

#[allow(clippy::too_many_arguments)]
fn emit_glyph_run_with_shadow(
    ctx: &mut PaintCtx<'_>,
    font: &Font,
    start_x: f32,
    baseline_y: f32,
    text: &str,
    font_size_px: f32,
    color: Color,
    text_shadow: Option<lumen_css::TextShadowSpec>,
    glyph_cache: &mut FrameGlyphCache,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    if let Some(ts) = text_shadow {
        if ts.color.a > 0 {
            let blur = clamp_shadow_blur(ctx, ts.blur_radius);
            let ox = start_x + sanitize_finite(ts.offset_x);
            let oy = baseline_y + sanitize_finite(ts.offset_y);
            if blur <= 0.5 {
                let shadow_color = Color::rgba(ts.color.r, ts.color.g, ts.color.b, ts.color.a);
                emit_glyph_run(
                    font,
                    ox,
                    oy,
                    text,
                    font_size_px,
                    shadow_color,
                    ctx.vp_w,
                    ctx.vp_h,
                    ctx.limits,
                    glyph_cache,
                    list,
                )?;
            } else {
                let r = (blur * 0.5).max(1.0);
                let tap_alpha = ((u16::from(ts.color.a) * 2) / 7).clamp(1, 255) as u8;
                let tap_color = Color::rgba(ts.color.r, ts.color.g, ts.color.b, tap_alpha);
                let offsets = [
                    (ox, oy),
                    (ox - r, oy),
                    (ox + r, oy),
                    (ox, oy - r),
                    (ox, oy + r),
                ];
                for (tx, ty) in offsets {
                    emit_glyph_run(
                        font,
                        tx,
                        ty,
                        text,
                        font_size_px,
                        tap_color,
                        ctx.vp_w,
                        ctx.vp_h,
                        ctx.limits,
                        glyph_cache,
                        list,
                    )?;
                }
            }
        }
    }

    emit_glyph_run(
        font,
        start_x,
        baseline_y,
        text,
        font_size_px,
        color,
        ctx.vp_w,
        ctx.vp_h,
        ctx.limits,
        glyph_cache,
        list,
    )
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
    let font_key = font.identity();

    for ch in text.chars() {
        if pen_x >= vp_w {
            break;
        }
        if ch == ' ' {
            pen_x += font.glyph_advance(' ', font_size_px);
            continue;
        }
        let key = (font_key, ch, size_bits);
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
        || paint.box_shadow.is_some()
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
