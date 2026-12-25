#![forbid(unsafe_code)]

//! Block Formatting Context (BFC), CSS box-model resolution, horizontal `auto`
//! margin centering, vertical sibling margin collapsing, out-of-flow positioning,
//! and root tree orchestration.

use lumen_css::{
    Clear, ComputedStyle, Dimension, Display, Edges, Float, Overflow, Position, PseudoElement,
};
use lumen_display::Rect;
use lumen_dom::{NodeId, NodeKind};

use crate::flex::{layout_flex_commit, measure_flex_content_height, measure_flex_intrinsic_widths};
use crate::grid::{layout_grid_commit, measure_grid_content_height, measure_grid_intrinsic_widths};
use crate::inline::{
    layout_inline_nodes_commit, layout_inline_run_commit, measure_inline_nodes_height,
    measure_inline_nodes_intrinsic_widths, InlineNode, IntrinsicWidths, RunIndent,
};
use crate::table::{
    layout_table_commit, measure_table_content_height, measure_table_intrinsic_widths,
};
use crate::tree::{
    build_box_geometry, clamp_border_size, clamp_content_size, collapse_margins,
    dimension_to_content, is_body_tag, is_button_tag, is_form_control_tag, is_html_tag,
    is_ignored_node, is_img_tag, is_out_of_flow, is_whitespace_only, ratio_content_height,
    ratio_content_width, ratio_height_grows, resolve_block_level_width_and_h_margins,
    resolve_border_widths, resolve_dimension, resolve_form_control_content_size,
    resolve_img_content_size, resolve_img_height_at_content_width, resolve_margins_zero_auto,
    resolve_padding, resolve_relative_offset, shift_box_subtree_recursive, BoxContent,
    BudgetTracker, DeferredPositioned, InternalTree, LayoutQueues, LayoutReadCtx, MeasuredSize,
    PaintStyle,
};

#[derive(Debug)]
enum BlockRun {
    BlockChild(NodeId),
    Float(NodeId),
    PseudoBlock(NodeId, PseudoElement),
    OutOfFlow(NodeId),
    /// An absolutely or fixed positioned `::before` / `::after`.
    PseudoOutOfFlow(NodeId, PseudoElement),
    InlineRun(Vec<InlineNode>, RunIndent),
}

#[derive(Debug, Clone, Default)]
pub(crate) struct FloatBandTracker {
    /// Active left floats: `(right_edge_x, bottom_y)`.
    left: Vec<(f32, f32)>,
    /// Active right floats: `(left_edge_x, bottom_y)`.
    right: Vec<(f32, f32)>,
}

impl FloatBandTracker {
    fn clear_y(&self, clear: Clear, y: f32) -> f32 {
        let mut target = y;
        if matches!(clear, Clear::Left | Clear::Both) {
            for &(_, bottom) in &self.left {
                target = target.max(bottom);
            }
        }
        if matches!(clear, Clear::Right | Clear::Both) {
            for &(_, bottom) in &self.right {
                target = target.max(bottom);
            }
        }
        target
    }

    fn available_band_at(&self, content_x: f32, content_w: f32, y: f32) -> (f32, f32) {
        let mut left_edge = content_x;
        let mut right_edge = content_x + content_w.max(0.0);
        for &(rx, bottom) in &self.left {
            if bottom > y + 1e-4 {
                left_edge = left_edge.max(rx);
            }
        }
        for &(lx, bottom) in &self.right {
            if bottom > y + 1e-4 {
                right_edge = right_edge.min(lx);
            }
        }
        (left_edge, (right_edge - left_edge).max(0.0))
    }

    /// The first nonempty horizontal interval at or below a line's top.
    /// Charge each inspected float to the layout budget, including retries.
    pub(crate) fn line_band(
        &self,
        x: f32,
        mut y: f32,
        width: f32,
        budget: &mut BudgetTracker,
    ) -> (f32, f32, f32) {
        loop {
            let mut left = x;
            let mut right = x + width;
            let mut next = f32::INFINITY;
            for (&(edge, bottom), is_left) in self
                .left
                .iter()
                .map(|f| (f, true))
                .chain(self.right.iter().map(|f| (f, false)))
            {
                if !budget.try_step() {
                    return (x, y, 0.0);
                }
                if bottom <= y + 1e-4 {
                    continue;
                }
                next = next.min(bottom);
                if is_left {
                    left = left.max(edge);
                } else {
                    right = right.min(edge);
                }
            }
            if right > left || !next.is_finite() || width <= 0.0 {
                return (left, y, (right - left).max(0.0));
            }
            y = next;
        }
    }

    fn next_step_y_after(&self, y: f32) -> Option<f32> {
        let mut next = f32::INFINITY;
        for &(_, bottom) in self.left.iter().chain(self.right.iter()) {
            if bottom > y + 1e-4 && bottom < next {
                next = bottom;
            }
        }
        next.is_finite().then_some(next)
    }

    fn place_float(
        &self,
        side: Float,
        content_x: f32,
        content_w: f32,
        min_y: f32,
        outer_w: f32,
    ) -> (f32, f32) {
        let mut y = min_y;
        for _ in 0..128 {
            let (band_x, band_w) = self.available_band_at(content_x, content_w, y);
            let has_active = band_x > content_x + 1e-4 || band_w < content_w - 1e-4;
            if !has_active || outer_w <= band_w + 0.5 {
                let outer_x = match side {
                    Float::Left => band_x,
                    Float::Right => band_x + band_w - outer_w,
                    Float::None => band_x,
                };
                return (outer_x, y);
            }
            let Some(next_y) = self.next_step_y_after(y) else {
                break;
            };
            y = next_y;
        }
        (content_x, y)
    }

    fn record_float(&mut self, side: Float, outer_x: f32, outer_w: f32, bottom_y: f32) {
        match side {
            Float::Left => self.left.push((outer_x + outer_w.max(0.0), bottom_y)),
            Float::Right => self.right.push((outer_x, bottom_y)),
            Float::None => {}
        }
    }

    /// Adds the floats that leave a box whose content starts at `(x, y)`.
    fn adopt(&mut self, escaped: &Self, x: f32, y: f32) {
        let moved = |&(edge, bottom): &(f32, f32)| (edge + x, bottom + y);
        self.left.extend(escaped.left.iter().map(moved));
        self.right.extend(escaped.right.iter().map(moved));
    }

    /// The lowest bottom edge of the floats, if there are any. Coordinates may be negative, as
    /// for a box placed above the page with `top: -1000px`.
    fn max_bottom(&self) -> Option<f32> {
        self.left
            .iter()
            .chain(self.right.iter())
            .map(|&(_, bottom)| bottom)
            .reduce(f32::max)
    }
}

fn establishes_bfc_for_floats(style: &ComputedStyle) -> bool {
    style.float != Float::None
        || style.flow_root
        || style.overflow != Overflow::Visible
        || matches!(
            style.display,
            Display::InlineBlock
                | Display::Flex
                | Display::Grid
                | Display::Table
                | Display::TableCell
        )
        || is_out_of_flow(style)
}

/// Whether the box of `node_id` holds the floats inside it. An item of a flex or grid
/// container always does.
fn contains_floats(
    ctx: &LayoutReadCtx<'_>,
    node_id: Option<NodeId>,
    style: &ComputedStyle,
) -> bool {
    establishes_bfc_for_floats(style)
        || node_id
            .and_then(|id| ctx.box_parent(id))
            .is_some_and(|parent| {
                matches!(ctx.style_of(parent).display, Display::Flex | Display::Grid)
            })
}

fn resolve_float_box_size(
    ctx: &LayoutReadCtx<'_>,
    child_id: NodeId,
    containing_w: f32,
    containing_h: Option<f32>,
    budget: &mut BudgetTracker,
) -> (f32, (f32, f32, f32, f32)) {
    let c_style = ctx.style_of(child_id);
    let c_pad = resolve_padding(c_style, Some(containing_w));
    let c_brd = resolve_border_widths(c_style);
    let c_h_pb = c_pad.left + c_pad.right + c_brd.left + c_brd.right;
    let margins = resolve_margins_zero_auto(c_style, containing_w);
    let border_w = if let Some(w_val) = resolve_dimension(c_style.width, Some(containing_w)) {
        let cw = dimension_to_content(w_val, c_h_pb, c_style.box_sizing);
        clamp_border_size(
            cw + c_h_pb,
            c_style.min_width,
            c_style.max_width,
            Some(containing_w),
            c_h_pb,
            c_style.box_sizing,
        )
    } else {
        let intr = measure_node_intrinsic_widths(ctx, child_id, budget);
        let avail = (containing_w - margins.1 - margins.3).max(0.0);
        let shrink = intr.max_content.min(avail.max(intr.min_content));
        clamp_border_size(
            shrink,
            c_style.min_width,
            c_style.max_width,
            Some(containing_w),
            c_h_pb,
            c_style.box_sizing,
        )
    };
    let _ = containing_h;
    (border_w, margins)
}

/// Returns the active generated pseudo-element style (`::before` / `::after`) for `owner`
/// when `owner` is a non-replaced element and `content` is specified with `display != none`.
pub(crate) fn active_pseudo_style<'a>(
    ctx: &'a LayoutReadCtx<'a>,
    owner: NodeId,
    pseudo: PseudoElement,
) -> Option<&'a ComputedStyle> {
    if is_ignored_node(ctx, owner)
        || is_img_tag(ctx.doc, owner)
        || is_form_control_tag(ctx.doc, owner)
    {
        return None;
    }
    let pstyle = ctx.pseudo_style(owner, pseudo)?;
    if pstyle.display == Display::None || pstyle.content.is_none() {
        return None;
    }
    Some(pstyle)
}

fn is_pseudo_block_level(style: &ComputedStyle) -> bool {
    is_block_level(style)
}

/// Whether a box of this style stands on its own line rather than in a line of text.
fn is_block_level(style: &ComputedStyle) -> bool {
    !style.display_inline
        && matches!(
            style.display,
            Display::Block | Display::Flex | Display::Grid | Display::Table | Display::TableRow
        )
}

/// Entry point building the internal layout tree from `doc.root()`.
pub(crate) fn build_root_layout(
    ctx: &LayoutReadCtx<'_>,
    tree: &mut InternalTree,
    budget: &mut BudgetTracker,
) {
    let raw_children = ctx.children(ctx.doc.root());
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
    let icb_rect = Rect::new(0.0, 0.0, ctx.viewport_width, ctx.viewport_height);
    let mut queues = LayoutQueues::default();

    // Common case: single root element (`<html>` or single `<div>` in unit tests).
    if visible_children.len() == 1 {
        let only_id = visible_children[0];
        if matches!(
            ctx.doc.node(only_id).map(|n| &n.kind),
            Some(NodeKind::Element(_))
        ) {
            let style = ctx.style_of(only_id);
            let padding = resolve_padding(style, Some(icb_w));
            let border = resolve_border_widths(style);
            let h_pad_border = padding.left + padding.right + border.left + border.right;
            let v_pad_border = padding.top + padding.bottom + border.top + border.bottom;

            if is_out_of_flow(style) {
                let entry = DeferredPositioned {
                    node_id: only_id,
                    pseudo: None,
                    static_x: 0.0,
                    static_y: 0.0,
                };
                if let Some(root_idx) =
                    commit_positioned_box_only(ctx, entry, icb_rect, tree, &mut queues, budget)
                {
                    tree.root = Some(root_idx);
                    drain_root_queues(ctx, root_idx, icb_rect, tree, &mut queues, budget);
                }
                return;
            }

            let (content_w, ml, mr) = resolve_block_level_width_and_h_margins(
                ctx,
                only_id,
                style,
                icb_w,
                icb_h,
                h_pad_border,
                v_pad_border,
                budget,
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
                false,
                tree,
                &mut queues,
                budget,
                None,
            ) {
                tree.root = Some(root_idx);
                drain_root_queues(ctx, root_idx, icb_rect, tree, &mut queues, budget);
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
        None,
        &visible_children,
        &default_style,
        0.0,
        0.0,
        icb_w,
        icb_h,
        false,
        tree,
        &mut queues,
        budget,
        None,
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

    drain_root_queues(ctx, root_idx, icb_rect, tree, &mut queues, budget);
}

fn drain_root_queues(
    ctx: &LayoutReadCtx<'_>,
    root_idx: usize,
    icb_rect: Rect,
    tree: &mut InternalTree,
    queues: &mut LayoutQueues,
    budget: &mut BudgetTracker,
) {
    let abs_pending = std::mem::take(&mut queues.abs_queue);
    for entry in abs_pending {
        if budget.is_exhausted() {
            break;
        }
        commit_positioned_entry(ctx, entry, icb_rect, root_idx, tree, queues, budget);
    }

    while !queues.fixed_queue.is_empty() && !budget.is_exhausted() {
        if !budget.try_step() {
            break;
        }
        let fixed_pending = std::mem::take(&mut queues.fixed_queue);
        for entry in fixed_pending {
            if budget.is_exhausted() {
                break;
            }
            commit_positioned_entry(ctx, entry, icb_rect, root_idx, tree, queues, budget);
        }
    }
}

pub(crate) fn commit_positioned_entry(
    ctx: &LayoutReadCtx<'_>,
    entry: DeferredPositioned,
    cb_rect: Rect,
    parent_box_idx: usize,
    tree: &mut InternalTree,
    queues: &mut LayoutQueues,
    budget: &mut BudgetTracker,
) {
    if let Some(child_idx) = commit_positioned_box_only(ctx, entry, cb_rect, tree, queues, budget) {
        tree.boxes[parent_box_idx].children.push(child_idx);
        tree.internal[parent_box_idx]
            .contents
            .push(BoxContent::ChildBox(child_idx));
    }
}

pub(crate) fn commit_positioned_box_only(
    ctx: &LayoutReadCtx<'_>,
    entry: DeferredPositioned,
    cb_rect: Rect,
    tree: &mut InternalTree,
    queues: &mut LayoutQueues,
    budget: &mut BudgetTracker,
) -> Option<usize> {
    if is_ignored_node(ctx, entry.node_id) {
        return None;
    }
    if let Some(pseudo) = entry.pseudo {
        return crate::pseudo_positioned::commit(
            ctx,
            entry.node_id,
            pseudo,
            entry.static_x,
            entry.static_y,
            cb_rect,
            tree,
            queues,
            budget,
        );
    }
    let style = ctx.style_of(entry.node_id);
    let padding = resolve_padding(style, Some(cb_rect.width));
    let border = resolve_border_widths(style);
    let h_pb = padding.left + padding.right + border.left + border.right;
    let v_pb = padding.top + padding.bottom + border.top + border.bottom;

    let mt = resolve_dimension(style.margin.top, Some(cb_rect.width)).unwrap_or(0.0);
    let mr = resolve_dimension(style.margin.right, Some(cb_rect.width)).unwrap_or(0.0);
    let mb = resolve_dimension(style.margin.bottom, Some(cb_rect.width)).unwrap_or(0.0);
    let ml = resolve_dimension(style.margin.left, Some(cb_rect.width)).unwrap_or(0.0);

    let left_opt = resolve_dimension(style.left, Some(cb_rect.width));
    let right_opt = resolve_dimension(style.right, Some(cb_rect.width));
    let top_opt = resolve_dimension(style.top, Some(cb_rect.height));
    let bottom_opt = resolve_dimension(style.bottom, Some(cb_rect.height));

    let border_w = if is_img_tag(ctx.doc, entry.node_id) {
        let (cw, _) = resolve_img_content_size(
            ctx,
            entry.node_id,
            style,
            Some(cb_rect.width),
            Some(cb_rect.height),
            h_pb,
            v_pb,
        );
        cw + h_pb
    } else if is_form_control_tag(ctx.doc, entry.node_id) {
        let (cw, _) = resolve_form_control_content_size(
            ctx,
            entry.node_id,
            style,
            Some(cb_rect.width),
            Some(cb_rect.height),
            h_pb,
            v_pb,
            budget,
        );
        cw + h_pb
    } else if let Some(w_val) = resolve_dimension(style.width, Some(cb_rect.width)) {
        let cw = dimension_to_content(w_val, h_pb, style.box_sizing);
        clamp_border_size(
            cw + h_pb,
            style.min_width,
            style.max_width,
            Some(cb_rect.width),
            h_pb,
            style.box_sizing,
        )
    } else if let (Some(l), Some(r), false) =
        (left_opt, right_opt, is_button_tag(ctx.doc, entry.node_id))
    {
        let stretched = (cb_rect.width - l - r - ml - mr).max(h_pb);
        clamp_border_size(
            stretched,
            style.min_width,
            style.max_width,
            Some(cb_rect.width),
            h_pb,
            style.box_sizing,
        )
    } else {
        let intr = measure_node_intrinsic_widths(ctx, entry.node_id, budget);
        let avail = (cb_rect.width - ml - mr - left_opt.unwrap_or(0.0) - right_opt.unwrap_or(0.0))
            .max(h_pb);
        let shrink = intr.max_content.min(avail).max(intr.min_content);
        clamp_border_size(
            shrink,
            style.min_width,
            style.max_width,
            Some(cb_rect.width),
            h_pb,
            style.box_sizing,
        )
    };

    let (final_ml, final_mr, border_x) = if let Some(l) = left_opt {
        if let Some(r) = right_opt {
            if style.width != Dimension::Auto
                && style.margin.left == Dimension::Auto
                && style.margin.right == Dimension::Auto
            {
                let free = (cb_rect.width - l - r - border_w).max(0.0);
                let half = free * 0.5;
                (half, half, cb_rect.x + l + half)
            } else {
                (ml, mr, cb_rect.x + l + ml)
            }
        } else {
            (ml, mr, cb_rect.x + l + ml)
        }
    } else if let Some(r) = right_opt {
        (ml, mr, cb_rect.x + cb_rect.width - border_w - r - mr)
    } else {
        (ml, mr, entry.static_x + ml)
    };

    let forced_border_h = if is_img_tag(ctx.doc, entry.node_id) {
        let content_w = (border_w - h_pb).max(0.0);
        let ch = resolve_img_height_at_content_width(
            ctx,
            entry.node_id,
            style,
            content_w,
            Some(cb_rect.height),
            v_pb,
        );
        Some(ch + v_pb)
    } else if is_form_control_tag(ctx.doc, entry.node_id) {
        let (_, ch) = resolve_form_control_content_size(
            ctx,
            entry.node_id,
            style,
            Some(cb_rect.width),
            Some(cb_rect.height),
            h_pb,
            v_pb,
            budget,
        );
        Some(ch + v_pb)
    } else if let Some(h_val) = resolve_dimension(style.height, Some(cb_rect.height)) {
        let ch = dimension_to_content(h_val, v_pb, style.box_sizing);
        Some(clamp_border_size(
            ch + v_pb,
            style.min_height,
            style.max_height,
            Some(cb_rect.height),
            v_pb,
            style.box_sizing,
        ))
    } else if let (Some(t), Some(b)) = (top_opt, bottom_opt) {
        let stretched = (cb_rect.height - t - b - mt - mb).max(v_pb);
        Some(clamp_border_size(
            stretched,
            style.min_height,
            style.max_height,
            Some(cb_rect.height),
            v_pb,
            style.box_sizing,
        ))
    } else if top_opt.is_none() && bottom_opt.is_some() {
        Some(measure_node_border_height_at_border_width(
            ctx,
            entry.node_id,
            border_w,
            Some(cb_rect.width),
            Some(cb_rect.height),
            budget,
        ))
    } else {
        None
    };

    let border_y = if let Some(t) = top_opt {
        cb_rect.y + t + mt
    } else if let Some(b) = bottom_opt {
        let bh = forced_border_h.unwrap_or(0.0);
        cb_rect.y + cb_rect.height - bh - b - mb
    } else {
        entry.static_y + mt
    };

    layout_box_commit_at_position(
        ctx,
        entry.node_id,
        border_x,
        border_y,
        cb_rect.width,
        Some(cb_rect.height),
        Some(border_w),
        forced_border_h,
        (mt, final_mr, mb, final_ml),
        false,
        tree,
        queues,
        budget,
        None,
    )
}

/// Measures the `(min_content, max_content)` widths of the content of block container
/// `node_id`, ignoring the box's own `width`, padding and border.
pub(crate) fn measure_children_intrinsic_widths(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    budget: &mut BudgetTracker,
) -> (f32, f32) {
    let children = ctx.children(node_id);
    let runs = partition_block_children(ctx, Some(node_id), &children, budget);
    let mut min_content = 0.0_f32;
    let mut max_content = 0.0_f32;
    let trailing_float = trailing_float_pair(ctx, &runs);

    for run in runs {
        if !budget.try_step() {
            break;
        }
        match run {
            BlockRun::OutOfFlow(_) | BlockRun::PseudoOutOfFlow(..) => {}
            BlockRun::InlineRun(nodes, indent) => {
                let intr = measure_inline_nodes_intrinsic_widths(ctx, &nodes, indent, budget);
                min_content = min_content.max(intr.min_content);
                max_content = max_content.max(intr.max_content);
            }
            BlockRun::BlockChild(child_id) | BlockRun::Float(child_id) => {
                let c_style = ctx.style_of(child_id);
                let ml = resolve_dimension(c_style.margin.left, None).unwrap_or(0.0);
                let mr = resolve_dimension(c_style.margin.right, None).unwrap_or(0.0);
                let intr = measure_node_intrinsic_widths(ctx, child_id, budget);
                min_content = min_content.max((intr.min_content + ml + mr).max(0.0));
                let outer = (intr.max_content + ml + mr).max(0.0);
                if trailing_float {
                    max_content += outer;
                } else {
                    max_content = max_content.max(outer);
                }
            }
            BlockRun::PseudoBlock(owner, pseudo) => {
                if let Some(p_style) = ctx.pseudo_style(owner, pseudo) {
                    let ml = resolve_dimension(p_style.margin.left, None).unwrap_or(0.0);
                    let mr = resolve_dimension(p_style.margin.right, None).unwrap_or(0.0);
                    let intr = measure_pseudo_intrinsic_widths(ctx, owner, pseudo, p_style, budget);
                    min_content = min_content.max((intr.min_content + ml + mr).max(0.0));
                    max_content = max_content.max((intr.max_content + ml + mr).max(0.0));
                }
            }
        }
    }

    (min_content, max_content)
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
    if let Some(widths) = budget.measured.widths(node_id) {
        return widths;
    }
    let widths = intrinsic_widths(ctx, node_id, budget);
    if !budget.is_exhausted() {
        budget.measured.keep_widths(node_id, widths);
    }
    widths
}

fn intrinsic_widths(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    budget: &mut BudgetTracker,
) -> IntrinsicWidths {
    let style = ctx.style_of(node_id);
    if let Some(widths) = contained_intrinsic_widths(style) {
        return widths;
    }
    match style.display {
        Display::Flex => return measure_flex_intrinsic_widths(ctx, node_id, style, budget),
        Display::Grid => return measure_grid_intrinsic_widths(ctx, node_id, style, budget),
        Display::Table => return measure_table_intrinsic_widths(ctx, node_id, style, budget),
        _ => {}
    }

    let padding = resolve_padding(style, None);
    let border = resolve_border_widths(style);
    let h_pad_border = padding.left + padding.right + border.left + border.right;

    if is_img_tag(ctx.doc, node_id) {
        let v_pad_border = padding.top + padding.bottom + border.top + border.bottom;
        let (cw, _) =
            resolve_img_content_size(ctx, node_id, style, None, None, h_pad_border, v_pad_border);
        let border_w = cw + h_pad_border;
        // An image sized by its container does not make the container wider.
        let shrinks = [style.width, style.max_width].iter().any(|width| {
            matches!(
                width,
                Dimension::Percent(_) | Dimension::Calc { .. } | Dimension::Bounded(_)
            )
        });
        return IntrinsicWidths {
            min_content: if shrinks { h_pad_border } else { border_w },
            max_content: border_w,
        };
    }

    if is_form_control_tag(ctx.doc, node_id) {
        let v_pad_border = padding.top + padding.bottom + border.top + border.bottom;
        let (cw, _) = resolve_form_control_content_size(
            ctx,
            node_id,
            style,
            None,
            None,
            h_pad_border,
            v_pad_border,
            budget,
        );
        let border_w = cw + h_pad_border;
        return IntrinsicWidths {
            min_content: border_w,
            max_content: border_w,
        };
    }

    if let Some(content_w) = fixed_intrinsic_content_width(style, &padding, &border) {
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

    let (min_content, max_content) = measure_children_intrinsic_widths(ctx, node_id, budget);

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
    match style.width {
        Dimension::MaxContent => IntrinsicWidths {
            min_content: max_border.max(min_border),
            max_content: max_border.max(min_border),
        },
        Dimension::MinContent => IntrinsicWidths {
            min_content: min_border,
            max_content: min_border,
        },
        _ => IntrinsicWidths {
            min_content: min_border,
            max_content: max_border.max(min_border),
        },
    }
}

/// Measures shrink-to-fit `(border_width, border_height)` for a `Display::InlineBlock`
/// or inline-level replaced/grid/table box.
pub(crate) fn measure_box_for_inline_block(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    avail_width: f32,
    budget: &mut BudgetTracker,
) -> MeasuredSize {
    let style = ctx.style_of(node_id);
    let padding = resolve_padding(style, Some(avail_width));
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

    if is_form_control_tag(ctx.doc, node_id) {
        let v_pad_border = padding.top + padding.bottom + border.top + border.bottom;
        let (cw, ch) = resolve_form_control_content_size(
            ctx,
            node_id,
            style,
            Some(avail_width),
            None,
            h_pad_border,
            v_pad_border,
            budget,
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
    } else if matches!(
        style.width,
        Dimension::MinContent | Dimension::MaxContent | Dimension::FitContent
    ) {
        let intr = measure_node_intrinsic_widths(ctx, node_id, budget);
        let avail_border = (avail_width - margins.1 - margins.3).max(h_pad_border);
        let raw_w = match style.width {
            Dimension::MinContent => intr.min_content,
            Dimension::MaxContent => intr.max_content,
            Dimension::FitContent => intr.max_content.min(avail_border).max(intr.min_content),
            _ => unreachable!(),
        };
        clamp_border_size(
            raw_w,
            style.min_width,
            style.max_width,
            Some(avail_width),
            h_pad_border,
            style.box_sizing,
        )
    } else if is_block_level(style)
        && style.display != Display::Table
        && !is_button_tag(ctx.doc, node_id)
    {
        // A block among inline elements is as wide as the line.
        clamp_border_size(
            (avail_width - margins.1 - margins.3).max(h_pad_border),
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

    let border_h = measure_node_border_height_at_border_width(
        ctx,
        node_id,
        border_w,
        Some(avail_width),
        None,
        budget,
    );
    MeasuredSize {
        border_width: border_w,
        border_height: border_h,
    }
}

/// Measures the border-box height of `node_id` given a fixed border-box width, in a containing
/// block `containing_w` wide (`None` when only intrinsic sizes are known) and `containing_h`
/// tall.
pub(crate) fn measure_node_border_height_at_border_width(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    border_w: f32,
    containing_w: Option<f32>,
    containing_h: Option<f32>,
    budget: &mut BudgetTracker,
) -> f32 {
    if !budget.try_step() || is_ignored_node(ctx, node_id) {
        return 0.0;
    }
    let containing = (containing_w, containing_h);
    if let Some(height) = budget.measured.height(node_id, border_w, containing) {
        return height;
    }
    let height = border_height(ctx, node_id, border_w, containing_w, containing_h, budget);
    if !budget.is_exhausted() {
        budget
            .measured
            .keep_height(node_id, border_w, containing, height);
    }
    height
}

fn border_height(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    border_w: f32,
    containing_w: Option<f32>,
    containing_h: Option<f32>,
    budget: &mut BudgetTracker,
) -> f32 {
    let style = ctx.style_of(node_id);
    let padding = resolve_padding(style, containing_w);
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
    if is_form_control_tag(ctx.doc, node_id) {
        let (_, ch) = resolve_form_control_content_size(
            ctx,
            node_id,
            style,
            Some(content_w),
            eff_containing_h,
            h_pad_border,
            v_pad_border,
            budget,
        );
        return ch + v_pad_border;
    }

    let definite_content_h = resolve_definite_content_height(
        style,
        eff_containing_h,
        content_w,
        h_pad_border,
        v_pad_border,
    );

    match style.display {
        Display::Flex => {
            let content_h = measure_flex_content_height(
                ctx,
                node_id,
                style,
                padding,
                content_w,
                definite_content_h,
                eff_containing_h,
                budget,
            );
            return content_h + v_pad_border;
        }
        Display::Grid => {
            let content_h = measure_grid_content_height(
                ctx,
                node_id,
                style,
                padding,
                content_w,
                definite_content_h,
                eff_containing_h,
                budget,
            );
            return content_h + v_pad_border;
        }
        Display::Table => {
            let content_h = measure_table_content_height(
                ctx,
                node_id,
                style,
                padding,
                content_w,
                definite_content_h,
                eff_containing_h,
                budget,
            );
            return content_h + v_pad_border;
        }
        _ => {}
    }

    let ratio_min_h = ratio_minimum_height(style, definite_content_h);
    if let (Some(ch), None) = (definite_content_h, ratio_min_h) {
        return ch + v_pad_border;
    }

    let children = ctx.children(node_id);
    let mut runs = partition_block_children(ctx, Some(node_id), &children, budget);
    place_trailing_float(ctx, &mut runs, content_w, budget);
    let mut cursor_y = 0.0_f32;
    let mut pending_margin: Option<f32> = None;
    let mut floats = FloatBandTracker::default();

    for run in runs {
        if !budget.try_step() {
            break;
        }
        match run {
            BlockRun::OutOfFlow(_) | BlockRun::PseudoOutOfFlow(..) => {}
            BlockRun::Float(child_id) => {
                let c_style = ctx.style_of(child_id);
                let (border_w, margins) =
                    resolve_float_box_size(ctx, child_id, content_w, eff_containing_h, budget);
                let outer_w = border_w + margins.1 + margins.3;
                let min_y = floats.clear_y(c_style.clear, cursor_y + pending_margin.unwrap_or(0.0));
                let (outer_x, outer_y) =
                    floats.place_float(c_style.float, 0.0, content_w, min_y, outer_w);
                let c_border_h = measure_node_border_height_at_border_width(
                    ctx,
                    child_id,
                    border_w,
                    Some(content_w),
                    None,
                    budget,
                );
                let bottom_y = outer_y + margins.0 + c_border_h + margins.2;
                floats.record_float(c_style.float, outer_x, outer_w, bottom_y);
            }
            BlockRun::InlineRun(nodes, indent) => {
                let run_y = cursor_y + pending_margin.unwrap_or(0.0);
                let h = measure_inline_nodes_height(
                    ctx,
                    &nodes,
                    style,
                    indent,
                    content_w,
                    run_y,
                    Some(&floats),
                    budget,
                );
                if h > 0.0 {
                    if let Some(prev_mb) = pending_margin.take() {
                        cursor_y += prev_mb;
                    }
                    cursor_y += h;
                }
            }
            BlockRun::BlockChild(child_id) => {
                let c_style = ctx.style_of(child_id);
                let cleared_y = floats.clear_y(c_style.clear, cursor_y);
                if cleared_y > cursor_y + 1e-4 {
                    cursor_y = cleared_y;
                    pending_margin = None;
                }
                let c_pad = resolve_padding(c_style, Some(content_w));
                let c_brd = resolve_border_widths(c_style);
                let c_h_pb = c_pad.left + c_pad.right + c_brd.left + c_brd.right;
                let c_v_pb = c_pad.top + c_pad.bottom + c_brd.top + c_brd.bottom;
                let (c_content_w, c_ml, _) = resolve_block_level_width_and_h_margins(
                    ctx, child_id, c_style, content_w, None, c_h_pb, c_v_pb, budget,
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
                    Some(content_w),
                    None,
                    budget,
                );
                let containing = (Some(content_w), None);
                if let Some(escaped) =
                    budget
                        .measured
                        .escaped_floats(child_id, c_content_w + c_h_pb, containing)
                {
                    floats.adopt(
                        escaped,
                        c_ml + c_brd.left + c_pad.left,
                        cursor_y + gap + c_brd.top + c_pad.top,
                    );
                }
                cursor_y += gap + c_border_h;
                pending_margin = Some(c_mb);
            }
            BlockRun::PseudoBlock(owner, pseudo) => {
                if let Some(p_style) = ctx.pseudo_style(owner, pseudo) {
                    let p_pad = resolve_padding(p_style, Some(content_w));
                    let p_brd = resolve_border_widths(p_style);
                    let p_h_pb = p_pad.left + p_pad.right + p_brd.left + p_brd.right;
                    let (p_content_w, _, _) = resolve_pseudo_width_and_h_margins(
                        ctx, owner, pseudo, p_style, content_w, p_h_pb, budget,
                    );
                    let p_mt =
                        resolve_dimension(p_style.margin.top, Some(content_w)).unwrap_or(0.0);
                    let p_mb =
                        resolve_dimension(p_style.margin.bottom, Some(content_w)).unwrap_or(0.0);
                    let gap = match pending_margin {
                        Some(prev_mb) => collapse_margins(prev_mb, p_mt),
                        None => p_mt,
                    };
                    let p_border_h = measure_pseudo_border_height(
                        ctx,
                        owner,
                        pseudo,
                        p_style,
                        p_content_w + p_h_pb,
                        Some(content_w),
                        budget,
                    );
                    let cleared_y = floats.clear_y(p_style.clear, cursor_y);
                    let (eff_y, eff_gap) = if cleared_y > cursor_y + 1e-4 {
                        (cleared_y, p_mt)
                    } else {
                        (cursor_y, gap)
                    };
                    cursor_y = eff_y + eff_gap + p_border_h;
                    pending_margin = Some(p_mb);
                }
            }
        }
    }

    if let Some(last_mb) = pending_margin {
        cursor_y += last_mb;
    }
    if crate::markers::enabled(ctx, node_id) && !style.list_style_inside {
        cursor_y = cursor_y.max(crate::markers::height(ctx, node_id));
    }
    if let Some(bottom) = floats.max_bottom() {
        if contains_floats(ctx, Some(node_id), style) {
            cursor_y = cursor_y.max(bottom);
        } else if !budget.is_exhausted() {
            let containing = (containing_w, containing_h);
            budget
                .measured
                .keep_escaped_floats(node_id, border_w, containing, floats);
        }
    }

    let content_h = clamp_content_size(
        cursor_y.max(0.0),
        style.min_height,
        style.max_height,
        eff_containing_h,
        v_pad_border,
        style.box_sizing,
    );
    content_h.max(ratio_min_h.unwrap_or(0.0)) + v_pad_border
}

/// Commits a block, flex, grid, table, inline-block, or replaced box at the specified border-box origin.
#[inline(never)]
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
    is_flex_or_grid_item: bool,
    tree: &mut InternalTree,
    queues: &mut LayoutQueues,
    budget: &mut BudgetTracker,
    inherited_floats: Option<&mut FloatBandTracker>,
) -> Option<usize> {
    if is_ignored_node(ctx, node_id) {
        return None;
    }
    let style = ctx.style_of(node_id);
    let padding = resolve_padding(style, Some(containing_w));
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
            budget,
        );
        cw
    };

    let eff_containing_h = effective_containing_height(ctx, node_id, containing_h);
    let is_html = is_html_tag(ctx.doc, node_id);
    let is_body = is_body_tag(ctx.doc, node_id);
    let queue_mark = queues.abs_queue.len();
    let fixed_mark = queues.fixed_queue.len();

    let box_idx = if is_img_tag(ctx.doc, node_id)
        || is_form_control_tag(ctx.doc, node_id)
        || matches!(
            style.display,
            Display::Flex | Display::Grid | Display::Table
        ) {
        commit_specialized_box(
            ctx,
            node_id,
            style,
            is_html,
            is_body,
            border_x,
            border_y,
            containing_w,
            eff_containing_h,
            content_w,
            padding,
            border,
            h_pad_border,
            v_pad_border,
            forced_border_h,
            margins,
            is_flex_or_grid_item,
            tree,
            queues,
            budget,
        )?
    } else {
        let definite_content_h = forced_border_h
            .map(|bh| (bh - v_pad_border).max(0.0))
            .or_else(|| {
                resolve_definite_content_height(
                    style,
                    eff_containing_h,
                    content_w,
                    h_pad_border,
                    v_pad_border,
                )
            });
        let content_x = border_x + border.left + padding.left;
        let content_y = border_y + border.top + padding.top;
        let idx = alloc_dom_box(
            ctx,
            node_id,
            is_html,
            is_body,
            style,
            build_box_geometry(
                content_x,
                content_y,
                content_w,
                definite_content_h.unwrap_or(0.0),
                padding,
                border,
                margins,
            ),
            margins,
            is_flex_or_grid_item,
            tree,
            budget,
        )?;

        let raw_children = ctx.children(node_id);
        let (children_indices, contents, natural_h) = layout_block_children_commit(
            ctx,
            Some(node_id),
            &raw_children,
            style,
            content_x,
            content_y,
            content_w,
            definite_content_h,
            is_html,
            tree,
            queues,
            budget,
            inherited_floats,
        );

        let final_content_h = final_block_content_height(
            style,
            definite_content_h,
            forced_border_h.is_some(),
            natural_h,
            eff_containing_h,
            v_pad_border,
        );

        tree.boxes[idx].children = children_indices;
        tree.internal[idx].contents = contents;
        if is_button_tag(ctx.doc, node_id) && final_content_h > natural_h {
            shift_box_subtree_recursive(tree, idx, 0.0, (final_content_h - natural_h) * 0.5);
        }
        tree.boxes[idx].geometry = build_box_geometry(
            content_x,
            content_y,
            content_w,
            final_content_h,
            padding,
            border,
            margins,
        );
        idx
    };

    match style.position {
        Position::Relative => {
            let (dx, dy) = resolve_relative_offset(style, containing_w, eff_containing_h);
            shift_box_subtree_recursive(tree, box_idx, dx, dy);
        }
        Position::Sticky => tree.sticky.push(crate::sticky::StickyBox {
            box_idx,
            insets: [style.top, style.right, style.bottom, style.left],
        }),
        _ => {}
    }

    let marks = (queue_mark, fixed_mark);
    commit_contained(ctx, style, box_idx, marks, tree, queues, budget);

    Some(box_idx)
}

/// Lays out in the box `box_idx` the out-of-flow boxes left in the queues past `marks` that
/// it is the containing block of.
#[inline(never)]
fn commit_contained(
    ctx: &LayoutReadCtx<'_>,
    style: &ComputedStyle,
    box_idx: usize,
    (queue_mark, fixed_mark): (usize, usize),
    tree: &mut InternalTree,
    queues: &mut LayoutQueues,
    budget: &mut BudgetTracker,
) {
    let transformed = style.is_transformed();
    if style.position == Position::Static && !transformed {
        return;
    }
    let pending_abs: Vec<DeferredPositioned> = queues.abs_queue.drain(queue_mark..).collect();
    let cb_rect = tree.boxes[box_idx].geometry.padding_rect;
    for entry in pending_abs {
        if budget.is_exhausted() {
            break;
        }
        commit_positioned_entry(ctx, entry, cb_rect, box_idx, tree, queues, budget);
    }
    // A transformed box takes the place of the viewport for the fixed boxes in it. Laying one
    // out may leave more of them.
    while transformed && queues.fixed_queue.len() > fixed_mark && !budget.is_exhausted() {
        let pending: Vec<DeferredPositioned> = queues.fixed_queue.drain(fixed_mark..).collect();
        for entry in pending {
            let first_new = tree.boxes[box_idx].children.len();
            commit_positioned_entry(ctx, entry, cb_rect, box_idx, tree, queues, budget);
            if let Some(&fixed) = tree.boxes[box_idx].children.get(first_new) {
                let paint = &mut tree.internal[fixed].paint;
                paint.fixed_to_viewport = false;
                paint.isolate = true;
            }
        }
    }
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn alloc_dom_box(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    is_html: bool,
    is_body: bool,
    style: &ComputedStyle,
    geom: crate::BoxGeometry,
    margins: (f32, f32, f32, f32),
    is_flex_or_grid_item: bool,
    tree: &mut InternalTree,
    budget: &mut BudgetTracker,
) -> Option<usize> {
    let paint = PaintStyle::from_node_with_ctx(
        ctx,
        node_id,
        is_html,
        is_body,
        style,
        margins,
        is_flex_or_grid_item,
        budget,
    );
    tree.alloc_box(Some(node_id), geom, paint, budget)
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn commit_specialized_box(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    style: &ComputedStyle,
    is_html: bool,
    is_body: bool,
    border_x: f32,
    border_y: f32,
    containing_w: f32,
    eff_containing_h: Option<f32>,
    content_w: f32,
    padding: lumen_css::Edges,
    border: lumen_css::Edges,
    h_pad_border: f32,
    v_pad_border: f32,
    forced_border_h: Option<f32>,
    margins: (f32, f32, f32, f32),
    is_flex_or_grid_item: bool,
    tree: &mut InternalTree,
    queues: &mut LayoutQueues,
    budget: &mut BudgetTracker,
) -> Option<usize> {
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
        return alloc_dom_box(
            ctx,
            node_id,
            is_html,
            is_body,
            style,
            geom,
            margins,
            is_flex_or_grid_item,
            tree,
            budget,
        );
    }
    if is_form_control_tag(ctx.doc, node_id) {
        let content_x = border_x + border.left + padding.left;
        let content_y = border_y + border.top + padding.top;
        let final_content_h = forced_border_h
            .map(|bh| (bh - v_pad_border).max(0.0))
            .unwrap_or_else(|| {
                resolve_form_control_content_size(
                    ctx,
                    node_id,
                    style,
                    Some(containing_w),
                    eff_containing_h,
                    h_pad_border,
                    v_pad_border,
                    budget,
                )
                .1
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
        return alloc_dom_box(
            ctx,
            node_id,
            is_html,
            is_body,
            style,
            geom,
            margins,
            is_flex_or_grid_item,
            tree,
            budget,
        );
    }

    let definite_content_h = forced_border_h
        .map(|bh| (bh - v_pad_border).max(0.0))
        .or_else(|| {
            resolve_definite_content_height(
                style,
                eff_containing_h,
                content_w,
                h_pad_border,
                v_pad_border,
            )
        });

    match style.display {
        Display::Flex => {
            let idx = layout_flex_commit(
                ctx,
                node_id,
                style,
                padding,
                is_html,
                is_body,
                border_x,
                border_y,
                content_w,
                definite_content_h,
                eff_containing_h,
                margins,
                tree,
                queues,
                budget,
            )?;
            tree.internal[idx].paint.can_stack_z =
                tree.internal[idx].paint.is_positioned || is_flex_or_grid_item;
            Some(idx)
        }
        Display::Grid => {
            let idx = layout_grid_commit(
                ctx,
                node_id,
                style,
                padding,
                is_html,
                is_body,
                border_x,
                border_y,
                content_w,
                definite_content_h,
                eff_containing_h,
                margins,
                tree,
                queues,
                budget,
            )?;
            tree.internal[idx].paint.can_stack_z =
                tree.internal[idx].paint.is_positioned || is_flex_or_grid_item;
            Some(idx)
        }
        Display::Table => {
            let idx = layout_table_commit(
                ctx,
                node_id,
                style,
                padding,
                is_html,
                is_body,
                border_x,
                border_y,
                content_w,
                definite_content_h,
                eff_containing_h,
                margins,
                tree,
                queues,
                budget,
            )?;
            tree.internal[idx].paint.can_stack_z =
                tree.internal[idx].paint.is_positioned || is_flex_or_grid_item;
            Some(idx)
        }
        _ => None,
    }
}

/// Commits an anonymous flex/grid item generated from a direct non-whitespace text node.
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
    // An anonymous box takes the inherited properties of its parent: `visibility: hidden`
    // on a flex container hides its loose text too.
    let paint = PaintStyle {
        visibility: style.visibility,
        ..PaintStyle::default()
    };
    let box_idx = tree.alloc_box(None, geom, paint, budget)?;
    let mut dummy_queues = LayoutQueues::default();
    let (lines, children, _h) = layout_inline_run_commit(
        ctx,
        &[text_node_id],
        style,
        rect.x,
        rect.y,
        rect.width,
        tree,
        &mut dummy_queues,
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

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn commit_pseudo_block_in_block(
    ctx: &LayoutReadCtx<'_>,
    owner: NodeId,
    pseudo: PseudoElement,
    content_x: f32,
    cursor_y: f32,
    content_w: f32,
    pending_margin: &mut Option<f32>,
    children_indices: &mut Vec<usize>,
    contents: &mut Vec<BoxContent>,
    tree: &mut InternalTree,
    queues: &mut LayoutQueues,
    budget: &mut BudgetTracker,
) -> f32 {
    let Some(p_style) = ctx.pseudo_style(owner, pseudo) else {
        return cursor_y;
    };
    let p_pad = resolve_padding(p_style, Some(content_w));
    let p_brd = resolve_border_widths(p_style);
    let p_h_pb = p_pad.left + p_pad.right + p_brd.left + p_brd.right;
    let (p_content_w, p_ml, p_mr) =
        resolve_pseudo_width_and_h_margins(ctx, owner, pseudo, p_style, content_w, p_h_pb, budget);
    let p_mt = resolve_dimension(p_style.margin.top, Some(content_w)).unwrap_or(0.0);
    let p_mb = resolve_dimension(p_style.margin.bottom, Some(content_w)).unwrap_or(0.0);
    let y_gap = match *pending_margin {
        Some(prev_mb) => collapse_margins(prev_mb, p_mt),
        None => p_mt,
    };
    let child_border_x = content_x + p_ml;
    let child_border_y = cursor_y + y_gap;
    if let Some(child_idx) = layout_pseudo_box_commit_at_position(
        ctx,
        owner,
        pseudo,
        child_border_x,
        child_border_y,
        content_w,
        Some(p_content_w + p_h_pb),
        None,
        (p_mt, p_mr, p_mb, p_ml),
        tree,
        queues,
        budget,
    ) {
        let child_border_h = tree.boxes[child_idx].geometry.border_rect.height;
        *pending_margin = Some(p_mb);
        children_indices.push(child_idx);
        contents.push(BoxContent::ChildBox(child_idx));
        child_border_y + child_border_h
    } else {
        cursor_y
    }
}

struct PreparedBlockChild {
    border_x: f32,
    border_y: f32,
    containing_h: Option<f32>,
    border_w: f32,
    margins: (f32, f32, f32, f32),
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn prepare_block_child(
    ctx: &LayoutReadCtx<'_>,
    child_id: NodeId,
    content_x: f32,
    cursor_y: f32,
    content_w: f32,
    definite_content_h: Option<f32>,
    parent_is_html: bool,
    pending_margin: Option<f32>,
    budget: &mut BudgetTracker,
) -> PreparedBlockChild {
    let c_style = ctx.style_of(child_id);
    let c_pad = resolve_padding(c_style, Some(content_w));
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
        budget,
    );
    let c_mt = resolve_dimension(c_style.margin.top, Some(content_w)).unwrap_or(0.0);
    let c_mb = resolve_dimension(c_style.margin.bottom, Some(content_w)).unwrap_or(0.0);
    let y_gap = match pending_margin {
        Some(prev_mb) => collapse_margins(prev_mb, c_mt),
        None => c_mt,
    };
    let child_containing_h =
        if parent_is_html && definite_content_h.is_none() && is_body_tag(ctx.doc, child_id) {
            Some(ctx.viewport_height)
        } else {
            definite_content_h
        };
    PreparedBlockChild {
        border_x: content_x + c_ml,
        border_y: cursor_y + y_gap,
        containing_h: child_containing_h,
        border_w: c_content_w + c_h_pb,
        margins: (c_mt, c_mr, c_mb, c_ml),
    }
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn layout_block_children_commit(
    ctx: &LayoutReadCtx<'_>,
    parent_owner: Option<NodeId>,
    raw_children: &[NodeId],
    container_style: &ComputedStyle,
    content_x: f32,
    content_y: f32,
    content_w: f32,
    definite_content_h: Option<f32>,
    parent_is_html: bool,
    tree: &mut InternalTree,
    queues: &mut LayoutQueues,
    budget: &mut BudgetTracker,
    inherited_floats: Option<&mut FloatBandTracker>,
) -> (Vec<usize>, Vec<BoxContent>, f32) {
    let mut runs = partition_block_children(ctx, parent_owner, raw_children, budget);
    place_trailing_float(ctx, &mut runs, content_w, budget);
    let mut children_indices = Vec::new();
    let mut contents = Vec::new();
    let mut cursor_y = content_y;
    let mut pending_margin: Option<f32> = None;
    // Ordinary nested blocks share the float exclusions of their formatting context.
    let mut local = FloatBandTracker::default();
    let floats = inherited_floats.unwrap_or(&mut local);

    for run in runs {
        if budget.is_exhausted() {
            break;
        }
        match run {
            BlockRun::OutOfFlow(child_id) => {
                let static_x = content_x;
                let static_y = cursor_y + pending_margin.unwrap_or(0.0);
                let entry = DeferredPositioned {
                    node_id: child_id,
                    pseudo: None,
                    static_x,
                    static_y,
                };
                if ctx.style_of(child_id).position == Position::Fixed {
                    queues.fixed_queue.push(entry);
                } else {
                    queues.abs_queue.push(entry);
                }
            }
            BlockRun::PseudoOutOfFlow(owner, pseudo) => {
                let entry = DeferredPositioned {
                    node_id: owner,
                    pseudo: Some(pseudo),
                    static_x: content_x,
                    static_y: cursor_y + pending_margin.unwrap_or(0.0),
                };
                let fixed = ctx
                    .pseudo_style(owner, pseudo)
                    .is_some_and(|s| s.position == Position::Fixed);
                if fixed {
                    queues.fixed_queue.push(entry);
                } else {
                    queues.abs_queue.push(entry);
                }
            }
            BlockRun::Float(child_id) => {
                let c_style = ctx.style_of(child_id);
                let (border_w, margins) =
                    resolve_float_box_size(ctx, child_id, content_w, definite_content_h, budget);
                let outer_w = border_w + margins.1 + margins.3;
                let min_y = floats.clear_y(c_style.clear, cursor_y + pending_margin.unwrap_or(0.0));
                let (outer_x, outer_y) =
                    floats.place_float(c_style.float, content_x, content_w, min_y, outer_w);
                let border_x = outer_x + margins.3;
                let border_y = outer_y + margins.0;
                if let Some(child_idx) = layout_box_commit_at_position(
                    ctx,
                    child_id,
                    border_x,
                    border_y,
                    content_w,
                    definite_content_h,
                    Some(border_w),
                    None,
                    margins,
                    false,
                    tree,
                    queues,
                    budget,
                    None,
                ) {
                    let child_border_h = tree.boxes[child_idx].geometry.border_rect.height;
                    let bottom_y = border_y + child_border_h + margins.2;
                    floats.record_float(c_style.float, outer_x, outer_w, bottom_y);
                    children_indices.push(child_idx);
                    contents.push(BoxContent::ChildBox(child_idx));
                }
            }
            BlockRun::InlineRun(nodes, indent) => {
                let run_y = cursor_y + pending_margin.unwrap_or(0.0);
                let (lines, inline_children, run_h) = layout_inline_nodes_commit(
                    ctx,
                    &nodes,
                    container_style,
                    indent,
                    content_x,
                    run_y,
                    content_w,
                    Some(floats),
                    tree,
                    queues,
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
                let cleared_y = floats.clear_y(ctx.style_of(child_id).clear, cursor_y);
                if cleared_y > cursor_y + 1e-4 {
                    cursor_y = cleared_y;
                    pending_margin = None;
                }
                let prep = prepare_block_child(
                    ctx,
                    child_id,
                    content_x,
                    cursor_y,
                    content_w,
                    definite_content_h,
                    parent_is_html,
                    pending_margin,
                    budget,
                );

                if let Some(child_idx) = layout_box_commit_at_position(
                    ctx,
                    child_id,
                    prep.border_x,
                    prep.border_y,
                    content_w,
                    prep.containing_h,
                    Some(prep.border_w),
                    None,
                    prep.margins,
                    false,
                    tree,
                    queues,
                    budget,
                    (!establishes_bfc_for_floats(ctx.style_of(child_id))).then_some(&mut *floats),
                ) {
                    let child_border_h = tree.boxes[child_idx].geometry.border_rect.height;
                    cursor_y = prep.border_y + child_border_h;
                    pending_margin = Some(prep.margins.2);
                    children_indices.push(child_idx);
                    contents.push(BoxContent::ChildBox(child_idx));
                }
            }
            BlockRun::PseudoBlock(owner, pseudo) => {
                if let Some(p_style) = ctx.pseudo_style(owner, pseudo) {
                    let cleared_y = floats.clear_y(p_style.clear, cursor_y);
                    if cleared_y > cursor_y + 1e-4 {
                        cursor_y = cleared_y;
                        pending_margin = None;
                    }
                }
                cursor_y = commit_pseudo_block_in_block(
                    ctx,
                    owner,
                    pseudo,
                    content_x,
                    cursor_y,
                    content_w,
                    &mut pending_margin,
                    &mut children_indices,
                    &mut contents,
                    tree,
                    queues,
                    budget,
                );
            }
        }
    }

    if let Some(last_mb) = pending_margin {
        cursor_y += last_mb;
    }
    if contains_floats(ctx, parent_owner, container_style) {
        if let Some(bottom) = floats.max_bottom() {
            cursor_y = cursor_y.max(bottom);
        }
    }

    if let Some(id) = parent_owner {
        if crate::markers::enabled(ctx, id)
            && !container_style.list_style_inside
            && budget.try_step()
        {
            contents.insert(0, crate::markers::outside(ctx, id, content_x, content_y));
            cursor_y = cursor_y.max(content_y + crate::markers::height(ctx, id));
        }
    }
    let natural_h = (cursor_y - content_y).max(0.0);
    (children_indices, contents, natural_h)
}

pub(crate) fn measure_pseudo_intrinsic_widths(
    ctx: &LayoutReadCtx<'_>,
    owner: NodeId,
    pseudo: PseudoElement,
    pstyle: &ComputedStyle,
    budget: &mut BudgetTracker,
) -> IntrinsicWidths {
    let padding = resolve_padding(pstyle, None);
    let border = resolve_border_widths(pstyle);
    let h_pb = padding.left + padding.right + border.left + border.right;

    if let Some(w_val) = resolve_dimension(pstyle.width, None) {
        let cw = dimension_to_content(w_val, h_pb, pstyle.box_sizing);
        let bw = clamp_border_size(
            cw + h_pb,
            pstyle.min_width,
            pstyle.max_width,
            None,
            h_pb,
            pstyle.box_sizing,
        );
        return IntrinsicWidths {
            min_content: bw,
            max_content: bw,
        };
    }

    let intr = if pstyle.content.as_deref().is_some_and(|s| !s.is_empty()) {
        measure_inline_nodes_intrinsic_widths(
            ctx,
            &[InlineNode::PseudoText(owner, pseudo)],
            pstyle.text_indent.into(),
            budget,
        )
    } else {
        IntrinsicWidths::default()
    };
    let min_b = clamp_border_size(
        intr.min_content + h_pb,
        pstyle.min_width,
        pstyle.max_width,
        None,
        h_pb,
        pstyle.box_sizing,
    );
    let max_b = clamp_border_size(
        intr.max_content + h_pb,
        pstyle.min_width,
        pstyle.max_width,
        None,
        h_pb,
        pstyle.box_sizing,
    );
    IntrinsicWidths {
        min_content: min_b,
        max_content: max_b.max(min_b),
    }
}

fn resolve_pseudo_width_and_h_margins(
    ctx: &LayoutReadCtx<'_>,
    owner: NodeId,
    pseudo: PseudoElement,
    pstyle: &ComputedStyle,
    containing_w: f32,
    h_pad_border: f32,
    budget: &mut BudgetTracker,
) -> (f32, f32, f32) {
    let ml_auto = matches!(pstyle.margin.left, Dimension::Auto);
    let mr_auto = matches!(pstyle.margin.right, Dimension::Auto);
    let raw_ml = resolve_dimension(pstyle.margin.left, Some(containing_w)).unwrap_or(0.0);
    let raw_mr = resolve_dimension(pstyle.margin.right, Some(containing_w)).unwrap_or(0.0);

    if let Some(w_val) = resolve_dimension(pstyle.width, Some(containing_w)) {
        let base_cw = dimension_to_content(w_val, h_pad_border, pstyle.box_sizing);
        let cw = clamp_content_size(
            base_cw,
            pstyle.min_width,
            pstyle.max_width,
            Some(containing_w),
            h_pad_border,
            pstyle.box_sizing,
        );
        let remaining = (containing_w - (cw + h_pad_border) - raw_ml - raw_mr).max(0.0);
        let (ml, mr) = match (ml_auto, mr_auto) {
            (true, true) => (remaining * 0.5, remaining * 0.5),
            (true, false) => (remaining, raw_mr),
            (false, true) => (raw_ml, remaining),
            (false, false) => (raw_ml, raw_mr),
        };
        return (cw, ml, mr);
    }

    if !is_pseudo_block_level(pstyle) {
        let intr = measure_pseudo_intrinsic_widths(ctx, owner, pseudo, pstyle, budget);
        let avail_border = (containing_w - raw_ml - raw_mr).max(h_pad_border);
        let border_w = intr.max_content.min(avail_border).max(intr.min_content);
        let cw = clamp_content_size(
            (border_w - h_pad_border).max(0.0),
            pstyle.min_width,
            pstyle.max_width,
            Some(containing_w),
            h_pad_border,
            pstyle.box_sizing,
        );
        return (cw, raw_ml, raw_mr);
    }

    let auto_border_w = (containing_w - raw_ml - raw_mr).max(h_pad_border);
    let cw = clamp_content_size(
        (auto_border_w - h_pad_border).max(0.0),
        pstyle.min_width,
        pstyle.max_width,
        Some(containing_w),
        h_pad_border,
        pstyle.box_sizing,
    );
    (cw, raw_ml, raw_mr)
}

pub(crate) fn measure_pseudo_border_height(
    ctx: &LayoutReadCtx<'_>,
    owner: NodeId,
    pseudo: PseudoElement,
    pstyle: &ComputedStyle,
    border_w: f32,
    containing_w: Option<f32>,
    budget: &mut BudgetTracker,
) -> f32 {
    let padding = resolve_padding(pstyle, containing_w);
    let border = resolve_border_widths(pstyle);
    let h_pb = padding.left + padding.right + border.left + border.right;
    let v_pb = padding.top + padding.bottom + border.top + border.bottom;
    let content_w = (border_w - h_pb).max(0.0);

    if let Some(ch) = resolve_definite_content_height(pstyle, None, content_w, h_pb, v_pb) {
        return ch + v_pb;
    }

    let natural_h = if pstyle.content.as_deref().is_some_and(|s| !s.is_empty()) {
        measure_inline_nodes_height(
            ctx,
            &[InlineNode::PseudoText(owner, pseudo)],
            pstyle,
            pstyle.text_indent.into(),
            content_w,
            0.0,
            None,
            budget,
        )
    } else {
        0.0
    };
    clamp_content_size(
        natural_h,
        pstyle.min_height,
        pstyle.max_height,
        None,
        v_pb,
        pstyle.box_sizing,
    ) + v_pb
}

pub(crate) fn measure_pseudo_inline_block(
    ctx: &LayoutReadCtx<'_>,
    owner: NodeId,
    pseudo: PseudoElement,
    avail_width: f32,
    budget: &mut BudgetTracker,
) -> MeasuredSize {
    let Some(pstyle) = ctx.pseudo_style(owner, pseudo) else {
        return MeasuredSize::default();
    };
    let padding = resolve_padding(pstyle, Some(avail_width));
    let border = resolve_border_widths(pstyle);
    let h_pb = padding.left + padding.right + border.left + border.right;
    let margins = resolve_margins_zero_auto(pstyle, avail_width);

    let border_w = if let Some(w_val) = resolve_dimension(pstyle.width, Some(avail_width)) {
        let cw = dimension_to_content(w_val, h_pb, pstyle.box_sizing);
        clamp_border_size(
            cw + h_pb,
            pstyle.min_width,
            pstyle.max_width,
            Some(avail_width),
            h_pb,
            pstyle.box_sizing,
        )
    } else {
        let intr = measure_pseudo_intrinsic_widths(ctx, owner, pseudo, pstyle, budget);
        let avail_border = (avail_width - margins.1 - margins.3).max(h_pb);
        let shrink = intr.max_content.min(avail_border).max(intr.min_content);
        clamp_border_size(
            shrink,
            pstyle.min_width,
            pstyle.max_width,
            Some(avail_width),
            h_pb,
            pstyle.box_sizing,
        )
    };

    let border_h = measure_pseudo_border_height(
        ctx,
        owner,
        pseudo,
        pstyle,
        border_w,
        Some(avail_width),
        budget,
    );
    MeasuredSize {
        border_width: border_w,
        border_height: border_h,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_pseudo_box_commit_at_position(
    ctx: &LayoutReadCtx<'_>,
    owner: NodeId,
    pseudo: PseudoElement,
    border_x: f32,
    border_y: f32,
    containing_w: f32,
    forced_border_w: Option<f32>,
    forced_border_h: Option<f32>,
    margins: (f32, f32, f32, f32),
    tree: &mut InternalTree,
    queues: &mut LayoutQueues,
    budget: &mut BudgetTracker,
) -> Option<usize> {
    let pstyle = ctx.pseudo_style(owner, pseudo)?;
    let padding = resolve_padding(pstyle, Some(containing_w));
    let border = resolve_border_widths(pstyle);
    let h_pb = padding.left + padding.right + border.left + border.right;
    let v_pb = padding.top + padding.bottom + border.top + border.bottom;

    let content_w = if let Some(bw) = forced_border_w {
        (bw - h_pb).max(0.0)
    } else {
        resolve_pseudo_width_and_h_margins(ctx, owner, pseudo, pstyle, containing_w, h_pb, budget).0
    };
    let definite_content_h = forced_border_h
        .map(|bh| (bh - v_pb).max(0.0))
        .or_else(|| resolve_definite_content_height(pstyle, None, content_w, h_pb, v_pb));

    let content_x = border_x + border.left + padding.left;
    let content_y = border_y + border.top + padding.top;
    let initial_geom = build_box_geometry(
        content_x,
        content_y,
        content_w,
        definite_content_h.unwrap_or(0.0),
        padding,
        border,
        margins,
    );
    let paint = PaintStyle::from_pseudo_style(pstyle, margins);
    let idx = tree.alloc_box(None, initial_geom, paint, budget)?;
    tree.internal[idx].document_order = ctx.document_order.of_pseudo(owner, pseudo);
    tree.internal[idx].pseudo_owner = Some(owner);

    let mut natural_h = 0.0_f32;
    if pstyle.content.as_deref().is_some_and(|s| !s.is_empty()) {
        let (lines, children_indices, run_h) = layout_inline_nodes_commit(
            ctx,
            &[InlineNode::PseudoText(owner, pseudo)],
            pstyle,
            pstyle.text_indent.into(),
            content_x,
            content_y,
            content_w,
            None,
            tree,
            queues,
            budget,
        );
        natural_h = run_h;
        tree.boxes[idx].children = children_indices;
        if !lines.is_empty() {
            tree.internal[idx]
                .contents
                .push(BoxContent::InlineLines(lines));
        }
    }

    let final_content_h = definite_content_h.unwrap_or_else(|| {
        clamp_content_size(
            natural_h,
            pstyle.min_height,
            pstyle.max_height,
            None,
            v_pb,
            pstyle.box_sizing,
        )
    });
    tree.boxes[idx].geometry = build_box_geometry(
        content_x,
        content_y,
        content_w,
        final_content_h,
        padding,
        border,
        margins,
    );

    match pstyle.position {
        Position::Relative => {
            let (dx, dy) = resolve_relative_offset(pstyle, containing_w, None);
            shift_box_subtree_recursive(tree, idx, dx, dy);
        }
        Position::Sticky => tree.sticky.push(crate::sticky::StickyBox {
            box_idx: idx,
            insets: [pstyle.top, pstyle.right, pstyle.bottom, pstyle.left],
        }),
        _ => {}
    }

    Some(idx)
}

fn trailing_float_pair(ctx: &LayoutReadCtx<'_>, runs: &[BlockRun]) -> bool {
    matches!(runs, [BlockRun::InlineRun(..), BlockRun::Float(id)] if ctx.style_of(*id).clear == Clear::None)
}

// Reserve the float band before laying out its inline sibling, but only
// when the entire preceding run fits. Otherwise keep the normal source order.
fn place_trailing_float(
    ctx: &LayoutReadCtx<'_>,
    runs: &mut [BlockRun],
    width: f32,
    budget: &mut BudgetTracker,
) {
    if !trailing_float_pair(ctx, runs) {
        return;
    }
    if let [BlockRun::InlineRun(nodes, indent), BlockRun::Float(id)] = runs {
        let (border, margins) = resolve_float_box_size(ctx, *id, width, None, budget);
        let available = width - border - margins.1 - margins.3;
        if available > 0.0
            && crate::inline::fits_beside_float(ctx, nodes, *indent, width, available, budget)
        {
            runs.swap(0, 1);
        }
    }
}

fn partition_block_children(
    ctx: &LayoutReadCtx<'_>,
    parent_owner: Option<NodeId>,
    raw_children: &[NodeId],
    budget: &mut BudgetTracker,
) -> Vec<BlockRun> {
    let mut runs = Vec::new();
    let mut inline_buf: Vec<InlineNode> = Vec::new();
    let mut has_any_block = false;

    if let Some(owner) = parent_owner {
        let style = ctx.style_of(owner);
        if style.list_style_inside && crate::markers::enabled(ctx, owner) {
            inline_buf.push(InlineNode::Marker(owner));
        }
        if let Some(before) = active_pseudo_style(ctx, owner, PseudoElement::Before) {
            if is_out_of_flow(before) {
                runs.push(BlockRun::PseudoOutOfFlow(owner, PseudoElement::Before));
            } else if is_pseudo_block_level(before) {
                has_any_block = true;
                runs.push(BlockRun::PseudoBlock(owner, PseudoElement::Before));
            } else {
                inline_buf.push(InlineNode::Pseudo(owner, PseudoElement::Before));
            }
        }
    }

    let mut visible = Vec::with_capacity(raw_children.len());
    for &child_id in raw_children {
        if !budget.try_step() {
            break;
        }
        if is_ignored_node(ctx, child_id) {
            continue;
        }
        let is_block = is_block_level_node(ctx, child_id);
        let oof = is_element_out_of_flow(ctx, child_id);
        let floated = !oof && is_floated_node(ctx, child_id);
        if (is_block || floated) && !oof {
            has_any_block = true;
        }
        visible.push((child_id, is_block, oof, floated));
    }

    for (child_id, is_block, oof, floated) in visible {
        if oof && is_block {
            flush_inline_run_buf(ctx, &mut inline_buf, true, &mut runs);
            runs.push(BlockRun::OutOfFlow(child_id));
        } else if floated {
            flush_inline_run_buf(ctx, &mut inline_buf, true, &mut runs);
            runs.push(BlockRun::Float(child_id));
        } else if is_block {
            flush_inline_run_buf(ctx, &mut inline_buf, true, &mut runs);
            runs.push(BlockRun::BlockChild(child_id));
        } else {
            inline_buf.push(InlineNode::Dom(child_id));
        }
    }

    if let Some(owner) = parent_owner {
        if let Some(after) = active_pseudo_style(ctx, owner, PseudoElement::After) {
            if is_out_of_flow(after) {
                flush_inline_run_buf(ctx, &mut inline_buf, true, &mut runs);
                runs.push(BlockRun::PseudoOutOfFlow(owner, PseudoElement::After));
            } else if is_pseudo_block_level(after) {
                has_any_block = true;
                flush_inline_run_buf(ctx, &mut inline_buf, true, &mut runs);
                runs.push(BlockRun::PseudoBlock(owner, PseudoElement::After));
            } else {
                inline_buf.push(InlineNode::Pseudo(owner, PseudoElement::After));
            }
        }
    }

    flush_inline_run_buf(ctx, &mut inline_buf, has_any_block, &mut runs);

    // Only the first in-flow child can start the block's first formatted line.
    // A float or an absolutely positioned sibling does not consume the indent.
    if let Some(owner) = parent_owner {
        let style = ctx.style_of(owner).text_indent;
        if style != Default::default() {
            let mut continuation = false;
            for run in &mut runs {
                match run {
                    BlockRun::OutOfFlow(_) | BlockRun::PseudoOutOfFlow(..) | BlockRun::Float(_) => {
                        continue
                    }
                    BlockRun::InlineRun(_, indent) => {
                        *indent = RunIndent {
                            style,
                            continuation,
                        }
                    }
                    BlockRun::BlockChild(_) | BlockRun::PseudoBlock(..) => {}
                }
                continuation = true;
            }
        }
    }
    runs
}

fn is_element_out_of_flow(ctx: &LayoutReadCtx<'_>, node_id: NodeId) -> bool {
    matches!(
        ctx.doc.node(node_id).map(|n| &n.kind),
        Some(NodeKind::Element(_))
    ) && is_out_of_flow(ctx.style_of(node_id))
}

fn is_floated_node(ctx: &LayoutReadCtx<'_>, node_id: NodeId) -> bool {
    matches!(
        ctx.doc.node(node_id).map(|n| &n.kind),
        Some(NodeKind::Element(_))
    ) && ctx.style_of(node_id).float != Float::None
}

fn flush_inline_run_buf(
    ctx: &LayoutReadCtx<'_>,
    buf: &mut Vec<InlineNode>,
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
            .position(|node| !is_whitespace_inline_node(ctx, *node))
            .unwrap_or(slice.len());
        let end = slice
            .iter()
            .rposition(|node| !is_whitespace_inline_node(ctx, *node))
            .map_or(start, |idx| (idx + 1).max(start));
        slice = slice[start..end].to_vec();
    }
    if !slice.is_empty() {
        runs.push(BlockRun::InlineRun(slice, RunIndent::default()));
    }
}

fn is_whitespace_inline_node(ctx: &LayoutReadCtx<'_>, node: InlineNode) -> bool {
    match node {
        InlineNode::Dom(node_id) => matches!(
            ctx.doc.node(node_id).map(|n| &n.kind),
            Some(NodeKind::Text(t)) if is_whitespace_only(t)
        ),
        InlineNode::Marker(..) | InlineNode::Pseudo(..) | InlineNode::PseudoText(..) => false,
    }
}

fn is_block_level_node(ctx: &LayoutReadCtx<'_>, node_id: NodeId) -> bool {
    let Some(node) = ctx.doc.node(node_id) else {
        return false;
    };
    match &node.kind {
        NodeKind::Element(_) => is_block_level(ctx.style_of(node_id)),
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

/// The content width a box has whatever its content: its `width`, or one
/// that its `aspect-ratio` gives from a fixed height. Kept out of line so the
/// recursive measuring frames stay small.
#[inline(never)]
fn fixed_intrinsic_content_width(
    style: &ComputedStyle,
    padding: &Edges,
    border: &Edges,
) -> Option<f32> {
    let h_pad_border = padding.left + padding.right + border.left + border.right;
    let v_pad_border = padding.top + padding.bottom + border.top + border.bottom;
    resolve_dimension(style.width, None)
        .map(|w_val| dimension_to_content(w_val, h_pad_border, style.box_sizing))
        .or_else(|| ratio_content_width(style, None, h_pad_border, v_pad_border))
}

/// A query container's content does not size it along the axes its
/// `container-type` contains: an `inline-size` or `size` container with
/// `width: auto` is as wide as if it were empty.
#[inline(never)]
fn contained_intrinsic_widths(style: &ComputedStyle) -> Option<IntrinsicWidths> {
    if !style.container.is_container() || style.width != Dimension::Auto {
        return None;
    }
    let padding = resolve_padding(style, None);
    let border = resolve_border_widths(style);
    let h_pad_border = padding.left + padding.right + border.left + border.right;
    let border_w = clamp_border_size(
        h_pad_border,
        style.min_width,
        style.max_width,
        None,
        h_pad_border,
        style.box_sizing,
    );
    Some(IntrinsicWidths {
        min_content: border_w,
        max_content: border_w,
    })
}

/// The height an `aspect-ratio` gives a box that may still grow to fit its
/// content.
#[inline(never)]
fn ratio_minimum_height(style: &ComputedStyle, definite_content_h: Option<f32>) -> Option<f32> {
    definite_content_h.filter(|_| ratio_height_grows(style))
}

/// The content height of a block once its children are laid out.
#[inline(never)]
fn final_block_content_height(
    style: &ComputedStyle,
    definite_content_h: Option<f32>,
    forced: bool,
    natural_h: f32,
    eff_containing_h: Option<f32>,
    v_pad_border: f32,
) -> f32 {
    match definite_content_h {
        Some(h) if !forced && ratio_height_grows(style) => h.max(natural_h),
        Some(h) => h,
        None => clamp_content_size(
            natural_h,
            style.min_height,
            style.max_height,
            eff_containing_h,
            v_pad_border,
            style.box_sizing,
        ),
    }
}

#[inline(never)]
fn resolve_definite_content_height(
    style: &ComputedStyle,
    eff_containing_h: Option<f32>,
    content_w: f32,
    h_pad_border: f32,
    v_pad_border: f32,
) -> Option<f32> {
    let content_h = match resolve_dimension(style.height, eff_containing_h) {
        Some(h_val) => dimension_to_content(h_val, v_pad_border, style.box_sizing),
        // A `size` container is as tall as if it were empty.
        None if style.container.kind() == lumen_css::ContainerType::Size => 0.0,
        None => ratio_content_height(style, content_w, h_pad_border, v_pad_border)?,
    };
    Some(clamp_content_size(
        content_h,
        style.min_height,
        style.max_height,
        eff_containing_h,
        v_pad_border,
        style.box_sizing,
    ))
}
