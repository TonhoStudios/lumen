#![forbid(unsafe_code)]

//! Block Formatting Context (BFC), CSS box-model resolution, horizontal `auto`
//! margin centering, vertical sibling margin collapsing, and root tree orchestration.

use lumen_css::{ComputedStyle, Display};
use lumen_dom::{NodeId, NodeKind};

use crate::flex::{layout_flex_commit, measure_flex_content_height, measure_flex_intrinsic_widths};
use crate::inline::{
    layout_inline_run_commit, measure_inline_run_height, measure_inline_run_intrinsic_widths,
    IntrinsicWidths,
};
use crate::tree::{
    build_box_geometry, clamp_border_size, clamp_content_size, collapse_margins,
    dimension_to_content, is_body_tag, is_html_tag, is_ignored_node, is_img_tag,
    is_whitespace_only, resolve_block_level_width_and_h_margins, resolve_border_widths,
    resolve_dimension, resolve_img_content_size, resolve_img_height_at_content_width,
    resolve_margins_zero_auto, resolve_padding, BoxContent, BudgetTracker, InternalTree,
    LayoutReadCtx, MeasuredSize, PaintStyle,
};

#[derive(Debug)]
enum BlockRun {
    BlockChild(NodeId),
    InlineRun(Vec<NodeId>),
}

/// Entry point building the internal layout tree from `doc.root()`.
pub(crate) fn build_root_layout(
    ctx: &LayoutReadCtx<'_>,
    tree: &mut InternalTree,
    budget: &mut BudgetTracker,
) {
    let raw_children = ctx.doc.children(ctx.doc.root());
    let mut visible_children = Vec::new();
    for child_id in raw_children {
        if !budget.try_step() {
            break;
        }
        if is_ignored_node(ctx, child_id) {
            continue;
        }
        if let Some(NodeKind::Text(t)) = ctx.doc.node(child_id).map(|n| &n.kind) {
            if is_whitespace_only(t) {
                continue;
            }
        }
        visible_children.push(child_id);
    }

    if visible_children.is_empty() {
        return;
    }

    let icb_w = ctx.viewport_width;
    let icb_h = Some(ctx.viewport_height);

    // Common case: single root element (`<html>` or single `<div>` in unit tests).
    if visible_children.len() == 1 {
        let only_id = visible_children[0];
        if matches!(
            ctx.doc.node(only_id).map(|n| &n.kind),
            Some(NodeKind::Element(_))
        ) {
            let style = ctx.style_of(only_id);
            let padding = resolve_padding(style);
            let border = resolve_border_widths(style);
            let h_pad_border = padding.left + padding.right + border.left + border.right;
            let v_pad_border = padding.top + padding.bottom + border.top + border.bottom;
            let (content_w, ml, mr) = resolve_block_level_width_and_h_margins(
                ctx,
                only_id,
                style,
                icb_w,
                icb_h,
                h_pad_border,
                v_pad_border,
            );
            let mt = resolve_dimension(style.margin.top, Some(icb_w)).unwrap_or(0.0);
            let mb = resolve_dimension(style.margin.bottom, Some(icb_w)).unwrap_or(0.0);
            let border_w = content_w + h_pad_border;

            if let Some(root_idx) = layout_box_commit_at_position(
                ctx,
                only_id,
                ml,
                mt,
                icb_w,
                icb_h,
                Some(border_w),
                None,
                (mt, mr, mb, ml),
                tree,
                budget,
            ) {
                tree.root = Some(root_idx);
            }
            return;
        }
    }

    // Fragment fallback: multiple root elements or loose text directly under Document.
    let root_geom = build_box_geometry(
        0.0,
        0.0,
        icb_w,
        0.0,
        lumen_css::Edges::ZERO,
        lumen_css::Edges::ZERO,
        (0.0, 0.0, 0.0, 0.0),
    );
    let Some(root_idx) = tree.alloc_box(None, root_geom, PaintStyle::default(), budget) else {
        return;
    };
    tree.root = Some(root_idx);

    let default_style = ComputedStyle::default();
    let (children, contents, natural_h) = layout_block_children_commit(
        ctx,
        &visible_children,
        &default_style,
        0.0,
        0.0,
        icb_w,
        icb_h,
        false,
        tree,
        budget,
    );
    tree.boxes[root_idx].geometry = build_box_geometry(
        0.0,
        0.0,
        icb_w,
        natural_h,
        lumen_css::Edges::ZERO,
        lumen_css::Edges::ZERO,
        (0.0, 0.0, 0.0, 0.0),
    );
    tree.boxes[root_idx].children = children;
    tree.internal[root_idx].contents = contents;
}

/// Measures `(min_content, max_content)` border-box widths of `node_id`.
pub(crate) fn measure_node_intrinsic_widths(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    budget: &mut BudgetTracker,
) -> IntrinsicWidths {
    if !budget.try_step() || is_ignored_node(ctx, node_id) {
        return IntrinsicWidths::default();
    }
    let style = ctx.style_of(node_id);
    if style.display == Display::Flex {
        return measure_flex_intrinsic_widths(ctx, node_id, style, budget);
    }

    let padding = resolve_padding(style);
    let border = resolve_border_widths(style);
    let h_pad_border = padding.left + padding.right + border.left + border.right;

    if is_img_tag(ctx.doc, node_id) {
        let v_pad_border = padding.top + padding.bottom + border.top + border.bottom;
        let (cw, _) =
            resolve_img_content_size(ctx, node_id, style, None, None, h_pad_border, v_pad_border);
        let border_w = cw + h_pad_border;
        return IntrinsicWidths {
            min_content: border_w,
            max_content: border_w,
        };
    }

    if let Some(w_val) = resolve_dimension(style.width, None) {
        let content_w = dimension_to_content(w_val, h_pad_border, style.box_sizing);
        let border_w = clamp_border_size(
            content_w + h_pad_border,
            style.min_width,
            style.max_width,
            None,
            h_pad_border,
            style.box_sizing,
        );
        return IntrinsicWidths {
            min_content: border_w,
            max_content: border_w,
        };
    }

    let children = ctx.doc.children(node_id);
    let runs = partition_block_children(ctx, &children, budget);
    let mut min_content = 0.0_f32;
    let mut max_content = 0.0_f32;

    for run in runs {
        if !budget.try_step() {
            break;
        }
        match run {
            BlockRun::InlineRun(nodes) => {
                let intr = measure_inline_run_intrinsic_widths(ctx, &nodes, budget);
                min_content = min_content.max(intr.min_content);
                max_content = max_content.max(intr.max_content);
            }
            BlockRun::BlockChild(child_id) => {
                let c_style = ctx.style_of(child_id);
                let ml = resolve_dimension(c_style.margin.left, None).unwrap_or(0.0);
                let mr = resolve_dimension(c_style.margin.right, None).unwrap_or(0.0);
                let intr = measure_node_intrinsic_widths(ctx, child_id, budget);
                min_content = min_content.max((intr.min_content + ml + mr).max(0.0));
                max_content = max_content.max((intr.max_content + ml + mr).max(0.0));
            }
        }
    }

    let min_border = clamp_border_size(
        min_content + h_pad_border,
        style.min_width,
        style.max_width,
        None,
        h_pad_border,
        style.box_sizing,
    );
    let max_border = clamp_border_size(
        max_content + h_pad_border,
        style.min_width,
        style.max_width,
        None,
        h_pad_border,
        style.box_sizing,
    );
    IntrinsicWidths {
        min_content: min_border,
        max_content: max_border.max(min_border),
    }
}

/// Measures shrink-to-fit `(border_width, border_height)` for a `Display::InlineBlock`.
pub(crate) fn measure_box_for_inline_block(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    avail_width: f32,
    budget: &mut BudgetTracker,
) -> MeasuredSize {
    let style = ctx.style_of(node_id);
    let padding = resolve_padding(style);
    let border = resolve_border_widths(style);
    let h_pad_border = padding.left + padding.right + border.left + border.right;

    if is_img_tag(ctx.doc, node_id) {
        let v_pad_border = padding.top + padding.bottom + border.top + border.bottom;
        let (cw, ch) = resolve_img_content_size(
            ctx,
            node_id,
            style,
            Some(avail_width),
            None,
            h_pad_border,
            v_pad_border,
        );
        return MeasuredSize {
            border_width: cw + h_pad_border,
            border_height: ch + v_pad_border,
        };
    }

    let margins = resolve_margins_zero_auto(style, avail_width);

    let border_w = if let Some(w_val) = resolve_dimension(style.width, Some(avail_width)) {
        let cw = dimension_to_content(w_val, h_pad_border, style.box_sizing);
        clamp_border_size(
            cw + h_pad_border,
            style.min_width,
            style.max_width,
            Some(avail_width),
            h_pad_border,
            style.box_sizing,
        )
    } else {
        let intr = measure_node_intrinsic_widths(ctx, node_id, budget);
        let avail_border = (avail_width - margins.1 - margins.3).max(h_pad_border);
        let shrink = intr.max_content.min(avail_border).max(intr.min_content);
        clamp_border_size(
            shrink,
            style.min_width,
            style.max_width,
            Some(avail_width),
            h_pad_border,
            style.box_sizing,
        )
    };

    let border_h = measure_node_border_height_at_border_width(ctx, node_id, border_w, None, budget);
    MeasuredSize {
        border_width: border_w,
        border_height: border_h,
    }
}

/// Measures the border-box height of `node_id` given a fixed border-box width.
pub(crate) fn measure_node_border_height_at_border_width(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    border_w: f32,
    containing_h: Option<f32>,
    budget: &mut BudgetTracker,
) -> f32 {
    if !budget.try_step() || is_ignored_node(ctx, node_id) {
        return 0.0;
    }

    let style = ctx.style_of(node_id);
    let padding = resolve_padding(style);
    let border = resolve_border_widths(style);
    let h_pad_border = padding.left + padding.right + border.left + border.right;
    let v_pad_border = padding.top + padding.bottom + border.top + border.bottom;
    let content_w = (border_w - h_pad_border).max(0.0);

    let eff_containing_h = effective_containing_height(ctx, node_id, containing_h);
    if is_img_tag(ctx.doc, node_id) {
        let content_h = resolve_img_height_at_content_width(
            ctx,
            node_id,
            style,
            content_w,
            eff_containing_h,
            v_pad_border,
        );
        return content_h + v_pad_border;
    }
    let definite_content_h = resolve_definite_content_height(style, eff_containing_h, v_pad_border);

    if style.display == Display::Flex {
        let content_h = measure_flex_content_height(
            ctx,
            node_id,
            style,
            content_w,
            definite_content_h,
            eff_containing_h,
            budget,
        );
        return content_h + v_pad_border;
    }

    if let Some(ch) = definite_content_h {
        return ch + v_pad_border;
    }

    let children = ctx.doc.children(node_id);
    let runs = partition_block_children(ctx, &children, budget);
    let mut cursor_y = 0.0_f32;
    let mut pending_margin: Option<f32> = None;

    for run in runs {
        if !budget.try_step() {
            break;
        }
        match run {
            BlockRun::InlineRun(nodes) => {
                let h = measure_inline_run_height(ctx, &nodes, style, content_w, budget);
                if h > 0.0 {
                    if let Some(prev_mb) = pending_margin.take() {
                        cursor_y += prev_mb;
                    }
                    cursor_y += h;
                }
            }
            BlockRun::BlockChild(child_id) => {
                let c_style = ctx.style_of(child_id);
                let c_pad = resolve_padding(c_style);
                let c_brd = resolve_border_widths(c_style);
                let c_h_pb = c_pad.left + c_pad.right + c_brd.left + c_brd.right;
                let c_v_pb = c_pad.top + c_pad.bottom + c_brd.top + c_brd.bottom;
                let (c_content_w, _, _) = resolve_block_level_width_and_h_margins(
                    ctx, child_id, c_style, content_w, None, c_h_pb, c_v_pb,
                );
                let c_mt = resolve_dimension(c_style.margin.top, Some(content_w)).unwrap_or(0.0);
                let c_mb = resolve_dimension(c_style.margin.bottom, Some(content_w)).unwrap_or(0.0);

                let gap = match pending_margin {
                    Some(prev_mb) => collapse_margins(prev_mb, c_mt),
                    None => c_mt,
                };
                let c_border_h = measure_node_border_height_at_border_width(
                    ctx,
                    child_id,
                    c_content_w + c_h_pb,
                    None,
                    budget,
                );
                cursor_y += gap + c_border_h;
                pending_margin = Some(c_mb);
            }
        }
    }

    if let Some(last_mb) = pending_margin {
        cursor_y += last_mb;
    }

    let content_h = clamp_content_size(
        cursor_y.max(0.0),
        style.min_height,
        style.max_height,
        eff_containing_h,
        v_pad_border,
        style.box_sizing,
    );
    content_h + v_pad_border
}

/// Commits a block, flex, or inline-block box at the specified border-box origin.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_box_commit_at_position(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    border_x: f32,
    border_y: f32,
    containing_w: f32,
    containing_h: Option<f32>,
    forced_border_w: Option<f32>,
    forced_border_h: Option<f32>,
    margins: (f32, f32, f32, f32),
    tree: &mut InternalTree,
    budget: &mut BudgetTracker,
) -> Option<usize> {
    if is_ignored_node(ctx, node_id) {
        return None;
    }
    let style = ctx.style_of(node_id);
    let padding = resolve_padding(style);
    let border = resolve_border_widths(style);
    let h_pad_border = padding.left + padding.right + border.left + border.right;
    let v_pad_border = padding.top + padding.bottom + border.top + border.bottom;

    let content_w = if let Some(bw) = forced_border_w {
        (bw - h_pad_border).max(0.0)
    } else {
        let (cw, _, _) = resolve_block_level_width_and_h_margins(
            ctx,
            node_id,
            style,
            containing_w,
            containing_h,
            h_pad_border,
            v_pad_border,
        );
        cw
    };

    let eff_containing_h = effective_containing_height(ctx, node_id, containing_h);
    let is_html = is_html_tag(ctx.doc, node_id);
    let is_body = is_body_tag(ctx.doc, node_id);

    if is_img_tag(ctx.doc, node_id) {
        let content_x = border_x + border.left + padding.left;
        let content_y = border_y + border.top + padding.top;
        let final_content_h = forced_border_h
            .map(|bh| (bh - v_pad_border).max(0.0))
            .unwrap_or_else(|| {
                resolve_img_height_at_content_width(
                    ctx,
                    node_id,
                    style,
                    content_w,
                    eff_containing_h,
                    v_pad_border,
                )
            });
        let geom = build_box_geometry(
            content_x,
            content_y,
            content_w,
            final_content_h,
            padding,
            border,
            margins,
        );
        let paint =
            PaintStyle::from_node_computed(ctx.doc, node_id, is_html, is_body, style, margins);
        return tree.alloc_box(Some(node_id), geom, paint, budget);
    }

    let definite_content_h = forced_border_h
        .map(|bh| (bh - v_pad_border).max(0.0))
        .or_else(|| resolve_definite_content_height(style, eff_containing_h, v_pad_border));

    if style.display == Display::Flex {
        return layout_flex_commit(
            ctx,
            node_id,
            style,
            is_html,
            is_body,
            border_x,
            border_y,
            content_w,
            definite_content_h,
            eff_containing_h,
            margins,
            tree,
            budget,
        );
    }

    let content_x = border_x + border.left + padding.left;
    let content_y = border_y + border.top + padding.top;
    let initial_h = definite_content_h.unwrap_or(0.0);
    let initial_geom = build_box_geometry(
        content_x, content_y, content_w, initial_h, padding, border, margins,
    );
    let paint = PaintStyle::from_computed(is_html, is_body, style, margins);
    let box_idx = tree.alloc_box(Some(node_id), initial_geom, paint, budget)?;

    let raw_children = ctx.doc.children(node_id);
    let (children_indices, contents, natural_h) = layout_block_children_commit(
        ctx,
        &raw_children,
        style,
        content_x,
        content_y,
        content_w,
        definite_content_h,
        is_html,
        tree,
        budget,
    );

    let final_content_h = definite_content_h.unwrap_or_else(|| {
        clamp_content_size(
            natural_h,
            style.min_height,
            style.max_height,
            eff_containing_h,
            v_pad_border,
            style.box_sizing,
        )
    });

    tree.boxes[box_idx].geometry = build_box_geometry(
        content_x,
        content_y,
        content_w,
        final_content_h,
        padding,
        border,
        margins,
    );
    tree.boxes[box_idx].children = children_indices;
    tree.internal[box_idx].contents = contents;
    Some(box_idx)
}

/// Commits an anonymous flex item generated from a direct non-whitespace text node
/// inside a `Display::Flex` container.
pub(crate) fn layout_anon_text_commit_at_position(
    ctx: &LayoutReadCtx<'_>,
    text_node_id: NodeId,
    rect: lumen_display::Rect,
    tree: &mut InternalTree,
    budget: &mut BudgetTracker,
) -> Option<usize> {
    let style = ctx.style_of(text_node_id);
    let geom = build_box_geometry(
        rect.x,
        rect.y,
        rect.width,
        rect.height,
        lumen_css::Edges::ZERO,
        lumen_css::Edges::ZERO,
        (0.0, 0.0, 0.0, 0.0),
    );
    let box_idx = tree.alloc_box(None, geom, PaintStyle::default(), budget)?;
    let (lines, children, _h) = layout_inline_run_commit(
        ctx,
        &[text_node_id],
        style,
        rect.x,
        rect.y,
        rect.width,
        tree,
        budget,
    );
    tree.boxes[box_idx].children = children;
    if !lines.is_empty() {
        tree.internal[box_idx]
            .contents
            .push(BoxContent::InlineLines(lines));
    }
    Some(box_idx)
}

#[allow(clippy::too_many_arguments)]
fn layout_block_children_commit(
    ctx: &LayoutReadCtx<'_>,
    raw_children: &[NodeId],
    container_style: &ComputedStyle,
    content_x: f32,
    content_y: f32,
    content_w: f32,
    definite_content_h: Option<f32>,
    parent_is_html: bool,
    tree: &mut InternalTree,
    budget: &mut BudgetTracker,
) -> (Vec<usize>, Vec<BoxContent>, f32) {
    let runs = partition_block_children(ctx, raw_children, budget);
    let mut children_indices = Vec::new();
    let mut contents = Vec::new();
    let mut cursor_y = content_y;
    let mut pending_margin: Option<f32> = None;

    for run in runs {
        if budget.is_exhausted() {
            break;
        }
        match run {
            BlockRun::InlineRun(nodes) => {
                let run_y = cursor_y + pending_margin.unwrap_or(0.0);
                let (lines, inline_children, run_h) = layout_inline_run_commit(
                    ctx,
                    &nodes,
                    container_style,
                    content_x,
                    run_y,
                    content_w,
                    tree,
                    budget,
                );
                if !lines.is_empty() || !inline_children.is_empty() {
                    pending_margin = None;
                    cursor_y = run_y + run_h;
                    children_indices.extend(inline_children);
                    if !lines.is_empty() {
                        contents.push(BoxContent::InlineLines(lines));
                    }
                }
            }
            BlockRun::BlockChild(child_id) => {
                let c_style = ctx.style_of(child_id);
                let c_pad = resolve_padding(c_style);
                let c_brd = resolve_border_widths(c_style);
                let c_h_pb = c_pad.left + c_pad.right + c_brd.left + c_brd.right;
                let c_v_pb = c_pad.top + c_pad.bottom + c_brd.top + c_brd.bottom;
                let (c_content_w, c_ml, c_mr) = resolve_block_level_width_and_h_margins(
                    ctx,
                    child_id,
                    c_style,
                    content_w,
                    definite_content_h,
                    c_h_pb,
                    c_v_pb,
                );
                let c_mt = resolve_dimension(c_style.margin.top, Some(content_w)).unwrap_or(0.0);
                let c_mb = resolve_dimension(c_style.margin.bottom, Some(content_w)).unwrap_or(0.0);

                let y_gap = match pending_margin {
                    Some(prev_mb) => collapse_margins(prev_mb, c_mt),
                    None => c_mt,
                };
                let child_border_x = content_x + c_ml;
                let child_border_y = cursor_y + y_gap;
                let child_containing_h = if parent_is_html
                    && definite_content_h.is_none()
                    && is_body_tag(ctx.doc, child_id)
                {
                    Some(ctx.viewport_height)
                } else {
                    definite_content_h
                };

                if let Some(child_idx) = layout_box_commit_at_position(
                    ctx,
                    child_id,
                    child_border_x,
                    child_border_y,
                    content_w,
                    child_containing_h,
                    Some(c_content_w + c_h_pb),
                    None,
                    (c_mt, c_mr, c_mb, c_ml),
                    tree,
                    budget,
                ) {
                    let child_border_h = tree.boxes[child_idx].geometry.border_rect.height;
                    cursor_y = child_border_y + child_border_h;
                    pending_margin = Some(c_mb);
                    children_indices.push(child_idx);
                    contents.push(BoxContent::ChildBox(child_idx));
                }
            }
        }
    }

    if let Some(last_mb) = pending_margin {
        cursor_y += last_mb;
    }

    let natural_h = (cursor_y - content_y).max(0.0);
    (children_indices, contents, natural_h)
}

fn partition_block_children(
    ctx: &LayoutReadCtx<'_>,
    raw_children: &[NodeId],
    budget: &mut BudgetTracker,
) -> Vec<BlockRun> {
    let mut visible = Vec::with_capacity(raw_children.len());
    let mut has_any_block = false;

    for &child_id in raw_children {
        if !budget.try_step() {
            break;
        }
        if is_ignored_node(ctx, child_id) {
            continue;
        }
        let is_block = is_block_level_node(ctx, child_id);
        if is_block {
            has_any_block = true;
        }
        visible.push((child_id, is_block));
    }

    let mut runs = Vec::new();
    let mut inline_buf: Vec<NodeId> = Vec::new();

    for (child_id, is_block) in visible {
        if is_block {
            flush_inline_run_buf(ctx, &mut inline_buf, true, &mut runs);
            runs.push(BlockRun::BlockChild(child_id));
        } else {
            inline_buf.push(child_id);
        }
    }
    flush_inline_run_buf(ctx, &mut inline_buf, has_any_block, &mut runs);

    runs
}

fn flush_inline_run_buf(
    ctx: &LayoutReadCtx<'_>,
    buf: &mut Vec<NodeId>,
    trim_edge_whitespace: bool,
    runs: &mut Vec<BlockRun>,
) {
    if buf.is_empty() {
        return;
    }
    let mut slice = std::mem::take(buf);
    if trim_edge_whitespace {
        let start = slice
            .iter()
            .position(|&id| !is_whitespace_text_node(ctx, id))
            .unwrap_or(slice.len());
        let end = slice
            .iter()
            .rposition(|&id| !is_whitespace_text_node(ctx, id))
            .map_or(start, |idx| (idx + 1).max(start));
        slice = slice[start..end].to_vec();
    }
    if !slice.is_empty() {
        runs.push(BlockRun::InlineRun(slice));
    }
}

fn is_whitespace_text_node(ctx: &LayoutReadCtx<'_>, node_id: NodeId) -> bool {
    matches!(
        ctx.doc.node(node_id).map(|n| &n.kind),
        Some(NodeKind::Text(t)) if is_whitespace_only(t)
    )
}

fn is_block_level_node(ctx: &LayoutReadCtx<'_>, node_id: NodeId) -> bool {
    let Some(node) = ctx.doc.node(node_id) else {
        return false;
    };
    match &node.kind {
        NodeKind::Element(_) => matches!(
            ctx.style_of(node_id).display,
            Display::Block | Display::Flex
        ),
        _ => false,
    }
}

fn effective_containing_height(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    containing_h: Option<f32>,
) -> Option<f32> {
    if containing_h.is_some() {
        containing_h
    } else if is_html_tag(ctx.doc, node_id) || is_body_tag(ctx.doc, node_id) {
        Some(ctx.viewport_height)
    } else {
        None
    }
}

fn resolve_definite_content_height(
    style: &ComputedStyle,
    eff_containing_h: Option<f32>,
    v_pad_border: f32,
) -> Option<f32> {
    let h_val = resolve_dimension(style.height, eff_containing_h)?;
    let content_h = dimension_to_content(h_val, v_pad_border, style.box_sizing);
    Some(clamp_content_size(
        content_h,
        style.min_height,
        style.max_height,
        eff_containing_h,
        v_pad_border,
        style.box_sizing,
    ))
}
