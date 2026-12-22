#![forbid(unsafe_code)]

//! Two-pass Flexbox layout (`Display::Flex`): `Row` / `Column`, `NoWrap` / `Wrap`,
//! `flex-basis`, `flex-grow`, `flex-shrink`, `gap`, `justify-content`, `align-items`,
//! and nested flex containers.

use lumen_css::{
    AlignItems, ComputedStyle, Dimension, Edges, FlexWrap, JustifyContent, PseudoElement,
};
use lumen_dom::{NodeId, NodeKind};

use crate::pseudo_items as pseudo;

use crate::block::{
    layout_anon_text_commit_at_position, layout_box_commit_at_position,
    layout_pseudo_box_commit_at_position, measure_children_intrinsic_widths,
    measure_node_border_height_at_border_width, measure_node_intrinsic_widths,
};
use crate::distribution::distribute;
use crate::inline::{
    measure_inline_run_height, measure_inline_run_intrinsic_widths, IntrinsicWidths,
};
use crate::tree::{
    build_box_geometry, clamp_border_size, clamp_content_size, dimension_to_content,
    effective_gaps, img_has_definite_height, img_has_definite_width, is_checkbox_input,
    is_form_control_tag, is_ignored_node, is_img_tag, is_out_of_flow, is_radio_input,
    is_whitespace_only, resolve_border_widths, resolve_dimension, resolve_padding,
    sanitize_non_neg, BoxContent, BudgetTracker, DeferredPositioned, InternalTree, LayoutQueues,
    LayoutReadCtx, PaintStyle,
};

#[derive(Debug, Clone, Copy)]
enum FlexItemSource {
    Element(NodeId),
    AnonText(NodeId),
    /// A `::before` / `::after` of the container.
    Pseudo(NodeId, PseudoElement),
}

impl FlexItemSource {
    fn style<'a>(self, ctx: &'a LayoutReadCtx<'_>) -> &'a ComputedStyle {
        match self {
            Self::Element(id) | Self::AnonText(id) => ctx.style_of(id),
            Self::Pseudo(owner, which) => pseudo::style(ctx, owner, which),
        }
    }
}

#[derive(Debug, Clone)]
struct FlexItem {
    source: FlexItemSource,
    // Resolved margin values (Auto starts as 0.0 and may absorb free space).
    mt: f32,
    mr: f32,
    mb: f32,
    ml: f32,
    mt_auto: bool,
    mr_auto: bool,
    mb_auto: bool,
    ml_auto: bool,
    h_pad_border: f32,
    main_pad_border: f32,
    cross_pad_border: f32,
    flex_grow: f32,
    flex_shrink: f32,
    flex_base_size: f32,
    hypothetical_main: f32,
    resolved_main: f32,
    hypothetical_cross: f32,
    final_cross: f32,
    cross_is_auto: bool,
    min_main_dim: Dimension,
    max_main_dim: Dimension,
    min_cross_dim: Dimension,
    max_cross_dim: Dimension,
    box_sizing: lumen_css::BoxSizing,
    /// The automatic minimum main size (CSS Flexbox 4.5), border box; 0 when `min-width` /
    /// `min-height` is not `auto` or the item is a scroll container.
    auto_min_main: f32,
}

impl FlexItem {
    fn main_margins(&self, is_row: bool) -> (f32, f32, bool, bool) {
        if is_row {
            (self.ml, self.mr, self.ml_auto, self.mr_auto)
        } else {
            (self.mt, self.mb, self.mt_auto, self.mb_auto)
        }
    }

    fn cross_margins(&self, is_row: bool) -> (f32, f32, bool, bool) {
        if is_row {
            (self.mt, self.mb, self.mt_auto, self.mb_auto)
        } else {
            (self.ml, self.mr, self.ml_auto, self.mr_auto)
        }
    }

    /// Swaps the left and right margins (`horizontal`) or the top and bottom ones.
    fn swap_margins(&mut self, horizontal: bool) {
        if horizontal {
            std::mem::swap(&mut self.ml, &mut self.mr);
            std::mem::swap(&mut self.ml_auto, &mut self.mr_auto);
        } else {
            std::mem::swap(&mut self.mt, &mut self.mb);
            std::mem::swap(&mut self.mt_auto, &mut self.mb_auto);
        }
    }

    fn main_margin_sum(&self, is_row: bool) -> f32 {
        let (a, b, _, _) = self.main_margins(is_row);
        a + b
    }

    fn cross_margin_sum(&self, is_row: bool) -> f32 {
        let (a, b, _, _) = self.cross_margins(is_row);
        a + b
    }

    fn resolved_outer_main(&self, is_row: bool) -> f32 {
        self.resolved_main + self.main_margin_sum(is_row)
    }

    fn hypothetical_outer_main(&self, is_row: bool) -> f32 {
        self.hypothetical_main + self.main_margin_sum(is_row)
    }

    fn hypothetical_outer_cross(&self, is_row: bool) -> f32 {
        self.hypothetical_cross + self.cross_margin_sum(is_row)
    }
}

#[derive(Debug, Clone)]
struct FlexLine {
    item_indices: Vec<usize>,
    cross_size: f32,
}

#[derive(Debug, Clone)]
struct FlexPlacement {
    source: FlexItemSource,
    border_x: f32,
    border_y: f32,
    border_w: f32,
    border_h: f32,
    margins: (f32, f32, f32, f32),
}

#[derive(Debug)]
struct FlexSolution {
    resolved_content_h: f32,
    placements: Vec<FlexPlacement>,
    out_of_flow: Vec<(NodeId, Option<PseudoElement>)>,
}

/// Measures the `(min_content, max_content)` border-box widths of a flex container.
pub(crate) fn measure_flex_intrinsic_widths(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    style: &ComputedStyle,
    budget: &mut BudgetTracker,
) -> IntrinsicWidths {
    let padding = resolve_padding(style, None);
    let border = resolve_border_widths(style);
    let h_pad_border = padding.left + padding.right + border.left + border.right;

    if let Some(w) = resolve_dimension(style.width, None) {
        let content_w = dimension_to_content(w, h_pad_border, style.box_sizing);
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

    let (sources, _) = collect_flex_sources(ctx, node_id, budget);
    let (_, col_gap) = effective_gaps(style);
    let is_row = style.flex_direction.is_row();

    let mut min_w = 0.0_f32;
    let mut max_w = 0.0_f32;
    let mut count = 0usize;

    for src in sources {
        if !budget.try_step() {
            break;
        }
        let item_intr = match src {
            FlexItemSource::AnonText(id) => measure_inline_run_intrinsic_widths(ctx, &[id], budget),
            FlexItemSource::Element(_) | FlexItemSource::Pseudo(..) => {
                let st = src.style(ctx);
                let ml = resolve_dimension(st.margin.left, None).unwrap_or(0.0);
                let mr = resolve_dimension(st.margin.right, None).unwrap_or(0.0);
                let mut w = match src {
                    FlexItemSource::Pseudo(owner, which) => {
                        pseudo::intrinsic(ctx, owner, which, budget)
                    }
                    FlexItemSource::Element(id) | FlexItemSource::AnonText(id) => {
                        measure_node_intrinsic_widths(ctx, id, budget)
                    }
                };
                w.min_content = (w.min_content + ml + mr).max(0.0);
                w.max_content = (w.max_content + ml + mr).max(0.0);
                w
            }
        };
        if is_row {
            max_w += item_intr.max_content;
            if style.flex_wrap.wraps() {
                min_w = min_w.max(item_intr.min_content);
            } else {
                min_w += item_intr.min_content;
            }
            count += 1;
        } else {
            min_w = min_w.max(item_intr.min_content);
            max_w = max_w.max(item_intr.max_content);
        }
    }

    if is_row && count > 1 {
        let gap_sum = col_gap * (count - 1) as f32;
        max_w += gap_sum;
        if style.flex_wrap == FlexWrap::NoWrap {
            min_w += gap_sum;
        }
    }

    let min_border = clamp_border_size(
        min_w + h_pad_border,
        style.min_width,
        style.max_width,
        None,
        h_pad_border,
        style.box_sizing,
    );
    let max_border = clamp_border_size(
        max_w + h_pad_border,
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

/// Measures the content-box height of a flex container at a given `content_w`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn measure_flex_content_height(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    style: &ComputedStyle,
    padding: Edges,
    content_w: f32,
    definite_content_h: Option<f32>,
    containing_h: Option<f32>,
    budget: &mut BudgetTracker,
) -> f32 {
    let solution = solve_flex_layout(
        ctx,
        node_id,
        style,
        padding,
        0.0,
        0.0,
        content_w,
        definite_content_h,
        containing_h,
        budget,
    );
    solution.resolved_content_h
}

/// Lays out a flex container and commits both the container box and all child
/// flex items (Pass 2) into `tree`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_flex_commit(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    style: &ComputedStyle,
    padding: Edges,
    is_html: bool,
    is_body: bool,
    border_x: f32,
    border_y: f32,
    content_w: f32,
    definite_content_h: Option<f32>,
    containing_h: Option<f32>,
    margins: (f32, f32, f32, f32),
    tree: &mut InternalTree,
    queues: &mut LayoutQueues,
    budget: &mut BudgetTracker,
) -> Option<usize> {
    let border = resolve_border_widths(style);
    let content_x = border_x + border.left + padding.left;
    let content_y = border_y + border.top + padding.top;

    // Pass 1: solve flex sizes, lines, and final positions without allocating boxes.
    let solution = solve_flex_layout(
        ctx,
        node_id,
        style,
        padding,
        content_x,
        content_y,
        content_w,
        definite_content_h,
        containing_h,
        budget,
    );

    let geom = build_box_geometry(
        content_x,
        content_y,
        content_w,
        solution.resolved_content_h,
        padding,
        border,
        margins,
    );
    let paint = PaintStyle::from_node_with_ctx(
        ctx, node_id, is_html, is_body, style, margins, false, budget,
    );
    let box_idx = tree.alloc_box(Some(node_id), geom, paint, budget)?;

    let mut children_indices = Vec::with_capacity(solution.placements.len());
    let mut contents = Vec::with_capacity(solution.placements.len());
    let child_containing_h = Some(solution.resolved_content_h);

    // Pass 2: commit each flex item at its exact resolved coordinates and dimensions.
    for placement in solution.placements {
        if budget.is_exhausted() {
            break;
        }
        let child_box_opt = match placement.source {
            FlexItemSource::Element(child_id) => layout_box_commit_at_position(
                ctx,
                child_id,
                placement.border_x,
                placement.border_y,
                content_w,
                child_containing_h,
                Some(placement.border_w),
                Some(placement.border_h),
                placement.margins,
                true,
                tree,
                queues,
                budget,
                None,
            ),
            FlexItemSource::Pseudo(owner, which) => layout_pseudo_box_commit_at_position(
                ctx,
                owner,
                which,
                placement.border_x,
                placement.border_y,
                content_w,
                Some(placement.border_w),
                Some(placement.border_h),
                placement.margins,
                tree,
                queues,
                budget,
            ),
            FlexItemSource::AnonText(text_id) => layout_anon_text_commit_at_position(
                ctx,
                text_id,
                lumen_display::Rect::new(
                    placement.border_x,
                    placement.border_y,
                    placement.border_w,
                    placement.border_h,
                ),
                tree,
                budget,
            ),
        };
        if let Some(child_idx) = child_box_opt {
            children_indices.push(child_idx);
            contents.push(BoxContent::ChildBox(child_idx));
        }
    }

    for (oof_id, oof_pseudo) in solution.out_of_flow {
        let entry = DeferredPositioned {
            node_id: oof_id,
            pseudo: oof_pseudo,
            static_x: content_x,
            static_y: content_y,
        };
        let oof_style = match oof_pseudo {
            Some(which) => pseudo::style(ctx, oof_id, which),
            None => ctx.style_of(oof_id),
        };
        if oof_style.position == lumen_css::Position::Fixed {
            queues.fixed_queue.push(entry);
        } else {
            queues.abs_queue.push(entry);
        }
    }

    tree.boxes[box_idx].children = children_indices;
    tree.internal[box_idx].contents = contents;
    Some(box_idx)
}

fn collect_flex_sources(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    budget: &mut BudgetTracker,
) -> (Vec<FlexItemSource>, Vec<(NodeId, Option<PseudoElement>)>) {
    let mut sources = Vec::new();
    let mut out_of_flow = Vec::new();
    let mut add_pseudo =
        |sources: &mut Vec<FlexItemSource>, which: PseudoElement| match pseudo::placement(
            ctx, node_id, which,
        ) {
            Some(pseudo::Placement::Item) => sources.push(FlexItemSource::Pseudo(node_id, which)),
            Some(pseudo::Placement::OutOfFlow) => out_of_flow.push((node_id, Some(which))),
            None => {}
        };
    add_pseudo(&mut sources, PseudoElement::Before);
    let mut children_oof = Vec::new();
    for child_id in ctx.children(node_id) {
        if !budget.try_step() {
            break;
        }
        if is_ignored_node(ctx, child_id) {
            continue;
        }
        let Some(node) = ctx.doc.node(child_id) else {
            continue;
        };
        match &node.kind {
            NodeKind::Text(t) => {
                if !is_whitespace_only(t) {
                    sources.push(FlexItemSource::AnonText(child_id));
                }
            }
            NodeKind::Element(_) => {
                if is_out_of_flow(ctx.style_of(child_id)) {
                    children_oof.push((child_id, None));
                } else {
                    sources.push(FlexItemSource::Element(child_id));
                }
            }
            NodeKind::Document | NodeKind::Comment(_) => {}
        }
    }
    add_pseudo(&mut sources, PseudoElement::After);
    // Positioned boxes keep document order: ::before, children, ::after.
    let after_oof = out_of_flow.split_off(
        out_of_flow.len().min(
            out_of_flow
                .iter()
                .position(|(_, p)| *p == Some(PseudoElement::After))
                .unwrap_or(out_of_flow.len()),
        ),
    );
    out_of_flow.extend(children_oof);
    out_of_flow.extend(after_oof);
    // Items of the same order stay in the order of the document.
    sources.sort_by_key(|source| match source {
        FlexItemSource::Element(_) | FlexItemSource::Pseudo(..) => source.style(ctx).order,
        FlexItemSource::AnonText(_) => 0,
    });
    (sources, out_of_flow)
}

#[allow(clippy::too_many_arguments)]
fn solve_flex_layout(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    style: &ComputedStyle,
    padding: Edges,
    content_x: f32,
    content_y: f32,
    content_w: f32,
    definite_content_h: Option<f32>,
    containing_h: Option<f32>,
    budget: &mut BudgetTracker,
) -> FlexSolution {
    let is_row = style.flex_direction.is_row();
    let (row_gap, col_gap) = effective_gaps(style);
    let main_gap = if is_row { col_gap } else { row_gap };
    let cross_gap = if is_row { row_gap } else { col_gap };

    let v_pad_border = {
        let b = resolve_border_widths(style);
        padding.top + padding.bottom + b.top + b.bottom
    };

    let (sources, out_of_flow) = collect_flex_sources(ctx, node_id, budget);
    if sources.is_empty() {
        let natural_h = 0.0;
        let resolved_h = definite_content_h.unwrap_or_else(|| {
            clamp_content_size(
                natural_h,
                style.min_height,
                style.max_height,
                containing_h,
                v_pad_border,
                style.box_sizing,
            )
        });
        return FlexSolution {
            resolved_content_h: resolved_h,
            placements: Vec::new(),
            out_of_flow,
        };
    }

    let container_main_size = if is_row {
        Some(content_w)
    } else {
        definite_content_h
    };
    let container_cross_size = if is_row {
        definite_content_h
    } else {
        Some(content_w)
    };

    // Pass 1A: build FlexItems and measure base + hypothetical main sizes.
    let mut items = Vec::with_capacity(sources.len());
    for src in sources {
        if !budget.try_step() {
            break;
        }
        items.push(build_flex_item(
            ctx,
            src,
            style,
            is_row,
            content_w,
            definite_content_h,
            container_main_size,
            container_cross_size,
            budget,
        ));
    }

    // Wrap limit along main axis.
    let wrap_limit = if style.flex_wrap.wraps() {
        if is_row {
            Some(content_w)
        } else {
            definite_content_h.or_else(|| {
                resolve_dimension(style.max_height, containing_h)
                    .map(|v| dimension_to_content(v, v_pad_border, style.box_sizing))
            })
        }
    } else {
        None
    };

    let mut lines = collect_flex_lines(&items, is_row, main_gap, wrap_limit);

    // If `Column` has `height: Auto` and a `min-height` larger than its natural main size
    // in `NoWrap` mode, use `min_height` as effective main size so `flex-grow` and
    // `justify-content` behave per CSS Flexbox §9.3.
    let mut effective_main_size = container_main_size;
    if !is_row && effective_main_size.is_none() && lines.len() == 1 {
        if let Some(min_h_raw) = resolve_dimension(style.min_height, containing_h) {
            let min_content_h = dimension_to_content(min_h_raw, v_pad_border, style.box_sizing);
            let natural_main = compute_line_hypothetical_main(&items, &lines[0], is_row, main_gap);
            if min_content_h > natural_main {
                effective_main_size = Some(min_content_h);
            }
        }
    }

    // Pass 1B: resolve flex-grow / flex-shrink along main axis for each line.
    for line in &lines {
        resolve_line_flexible_lengths(&mut items, line, is_row, main_gap, effective_main_size);
    }

    // Pass 1C: resolve hypothetical cross sizes at resolved main sizes, then line cross sizes.
    for item in &mut items {
        resolve_item_hypothetical_cross(
            ctx,
            item,
            style,
            is_row,
            content_w,
            definite_content_h,
            container_cross_size,
            budget,
        );
    }

    for line in &mut lines {
        let mut max_cross = 0.0_f32;
        for &idx in &line.item_indices {
            max_cross = max_cross.max(items[idx].hypothetical_outer_cross(is_row));
        }
        line.cross_size = max_cross;
    }

    // Stretch single-line NoWrap container or multi-line Wrap container to definite cross size.
    // The space before the first line and what is added between lines.
    let mut line_space = (0.0, 0.0);
    if let Some(c_cross) = container_cross_size {
        if style.flex_wrap == FlexWrap::NoWrap && lines.len() == 1 {
            lines[0].cross_size = c_cross;
        } else if style.flex_wrap.wraps() && !lines.is_empty() {
            let gaps_cross = cross_gap * (lines.len().saturating_sub(1) as f32);
            let sum_lines: f32 = lines.iter().map(|l| l.cross_size).sum();
            if c_cross > sum_lines + gaps_cross {
                let free = c_cross - sum_lines - gaps_cross;
                line_space = share_between_lines(&mut lines, style, free);
            }
        }
    }

    // Compute final container content height (and handle min-height/max-height on Row flex).
    let resolved_content_h = if is_row {
        let gaps_cross = cross_gap * (lines.len().saturating_sub(1) as f32);
        let natural_cross: f32 = lines.iter().map(|l| l.cross_size).sum::<f32>() + gaps_cross;
        let final_h = definite_content_h.unwrap_or_else(|| {
            clamp_content_size(
                natural_cross,
                style.min_height,
                style.max_height,
                containing_h,
                v_pad_border,
                style.box_sizing,
            )
        });
        if definite_content_h.is_none() && final_h > natural_cross && !lines.is_empty() {
            line_space = share_between_lines(&mut lines, style, final_h - natural_cross);
        }
        final_h
    } else {
        let mut max_col_main = 0.0_f32;
        for line in &lines {
            let gaps_main = main_gap * (line.item_indices.len().saturating_sub(1) as f32);
            let sum_main: f32 = line
                .item_indices
                .iter()
                .map(|&idx| items[idx].resolved_outer_main(false))
                .sum();
            max_col_main = max_col_main.max(sum_main + gaps_main);
        }
        definite_content_h.unwrap_or_else(|| {
            clamp_content_size(
                max_col_main,
                style.min_height,
                style.max_height,
                containing_h,
                v_pad_border,
                style.box_sizing,
            )
        })
    };

    // Pass 1D: justify-content, align-items, auto margins -> exact FlexPlacements.
    // A reversed axis (`row-reverse`, `column-reverse`, `wrap-reverse` across lines) is laid out
    // from its start with the start and end margins swapped, then mirrored in the container.
    let main_reversed = style.flex_direction.is_reversed();
    let cross_reversed = style.flex_wrap == FlexWrap::WrapReverse;
    let swap_h = (main_reversed && is_row) || (cross_reversed && !is_row);
    let swap_v = (main_reversed && !is_row) || (cross_reversed && is_row);
    if swap_h || swap_v {
        for item in &mut items {
            if swap_h {
                item.swap_margins(true);
            }
            if swap_v {
                item.swap_margins(false);
            }
        }
    }
    let (main_extent, cross_extent) = if is_row {
        (content_w, resolved_content_h)
    } else {
        (resolved_content_h, content_w)
    };
    let mut placements = Vec::with_capacity(items.len());
    let mut cross_cursor = line_space.0;
    let container_main_for_justify = if is_row {
        Some(content_w)
    } else {
        definite_content_h.or(effective_main_size)
    };

    for (line_idx, line) in lines.iter().enumerate() {
        if line_idx > 0 {
            cross_cursor += cross_gap + line_space.1;
        }
        let k = line.item_indices.len();
        let gaps_total = main_gap * (k.saturating_sub(1) as f32);
        let items_main_sum: f32 = line
            .item_indices
            .iter()
            .map(|&idx| items[idx].resolved_outer_main(is_row))
            .sum();

        let mut leftover = container_main_for_justify.map_or(0.0, |c_main| {
            (c_main - items_main_sum - gaps_total).max(0.0)
        });

        // Distribute positive free space to `auto` main margins before justify-content.
        let auto_main_count: usize = line
            .item_indices
            .iter()
            .map(|&idx| {
                let (_, _, a_s, a_e) = items[idx].main_margins(is_row);
                usize::from(a_s) + usize::from(a_e)
            })
            .sum();

        if auto_main_count > 0 && leftover > 0.0 {
            let share = leftover / auto_main_count as f32;
            for &idx in &line.item_indices {
                if is_row {
                    if items[idx].ml_auto {
                        items[idx].ml = share;
                    }
                    if items[idx].mr_auto {
                        items[idx].mr = share;
                    }
                } else {
                    if items[idx].mt_auto {
                        items[idx].mt = share;
                    }
                    if items[idx].mb_auto {
                        items[idx].mb = share;
                    }
                }
            }
            leftover = 0.0;
        }

        let (start_offset, extra_between) = distribute(style.justify_content, leftover, k);

        let mut main_cursor = start_offset;
        for (pos_in_line, &idx) in line.item_indices.iter().enumerate() {
            if pos_in_line > 0 {
                main_cursor += main_gap + extra_between;
            }
            let item = &mut items[idx];
            let alignment = match item.source {
                FlexItemSource::Element(_) | FlexItemSource::Pseudo(..) => {
                    item.source.style(ctx).align_self
                }
                FlexItemSource::AnonText(_) => None,
            }
            .unwrap_or(style.align_items);
            let (m_main_start, _m_main_end, _, _) = item.main_margins(is_row);
            let (mut m_cross_start, mut m_cross_end, cross_start_auto, cross_end_auto) =
                item.cross_margins(is_row);

            // Resolve cross size (`Stretch` if `cross_is_auto` and no cross auto margins).
            let has_cross_auto_margin = cross_start_auto || cross_end_auto;
            let final_cross =
                if !has_cross_auto_margin && alignment == AlignItems::Stretch && item.cross_is_auto
                {
                    let stretched = (line.cross_size - (m_cross_start + m_cross_end))
                        .max(item.cross_pad_border);
                    clamp_border_size(
                        stretched,
                        item.min_cross_dim,
                        item.max_cross_dim,
                        container_cross_size,
                        item.cross_pad_border,
                        item.box_sizing,
                    )
                } else {
                    item.hypothetical_cross
                };
            item.final_cross = final_cross;

            let cross_free = line.cross_size - (final_cross + m_cross_start + m_cross_end);
            let cross_offset = if has_cross_auto_margin {
                let free_pos = cross_free.max(0.0);
                match (cross_start_auto, cross_end_auto) {
                    (true, true) => {
                        m_cross_start = free_pos * 0.5;
                        m_cross_end = free_pos * 0.5;
                        0.0
                    }
                    (true, false) => {
                        m_cross_start = free_pos;
                        0.0
                    }
                    (false, true) => {
                        m_cross_end = free_pos;
                        0.0
                    }
                    (false, false) => 0.0,
                }
            } else {
                match alignment {
                    AlignItems::Stretch | AlignItems::FlexStart => 0.0,
                    AlignItems::Center => cross_free * 0.5,
                    AlignItems::FlexEnd => cross_free,
                }
            };

            if is_row {
                item.mt = m_cross_start;
                item.mb = m_cross_end;
            } else {
                item.ml = m_cross_start;
                item.mr = m_cross_end;
            }

            let mut border_main = main_cursor + m_main_start;
            let mut border_cross = cross_cursor + cross_offset + m_cross_start;
            if main_reversed {
                border_main = main_extent - border_main - item.resolved_main;
            }
            if cross_reversed {
                border_cross = cross_extent - border_cross - final_cross;
            }
            let (mut mt, mut mr, mut mb, mut ml) = (item.mt, item.mr, item.mb, item.ml);
            if swap_h {
                std::mem::swap(&mut ml, &mut mr);
            }
            if swap_v {
                std::mem::swap(&mut mt, &mut mb);
            }

            let (border_x, border_y, border_w, border_h) = if is_row {
                (
                    content_x + border_main,
                    content_y + border_cross,
                    item.resolved_main,
                    final_cross,
                )
            } else {
                (
                    content_x + border_cross,
                    content_y + border_main,
                    final_cross,
                    item.resolved_main,
                )
            };

            placements.push(FlexPlacement {
                source: item.source,
                border_x,
                border_y,
                border_w,
                border_h,
                margins: (mt, mr, mb, ml),
            });

            main_cursor += item.resolved_outer_main(is_row);
        }

        cross_cursor += line.cross_size;
    }

    FlexSolution {
        resolved_content_h,
        placements,
        out_of_flow,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_flex_item(
    ctx: &LayoutReadCtx<'_>,
    source: FlexItemSource,
    container_style: &ComputedStyle,
    is_row: bool,
    content_w: f32,
    definite_content_h: Option<f32>,
    container_main_size: Option<f32>,
    container_cross_size: Option<f32>,
    budget: &mut BudgetTracker,
) -> FlexItem {
    let item_style = source.style(ctx);
    let is_anon_text = matches!(source, FlexItemSource::AnonText(_));

    let (mt_auto, mr_auto, mb_auto, ml_auto) = if is_anon_text {
        (false, false, false, false)
    } else {
        (
            item_style.margin.top == Dimension::Auto,
            item_style.margin.right == Dimension::Auto,
            item_style.margin.bottom == Dimension::Auto,
            item_style.margin.left == Dimension::Auto,
        )
    };

    let (mt, mr, mb, ml) = if is_anon_text {
        (0.0, 0.0, 0.0, 0.0)
    } else {
        (
            resolve_dimension(item_style.margin.top, Some(content_w)).unwrap_or(0.0),
            resolve_dimension(item_style.margin.right, Some(content_w)).unwrap_or(0.0),
            resolve_dimension(item_style.margin.bottom, Some(content_w)).unwrap_or(0.0),
            resolve_dimension(item_style.margin.left, Some(content_w)).unwrap_or(0.0),
        )
    };

    let (padding, border) = if is_anon_text {
        (lumen_css::Edges::ZERO, lumen_css::Edges::ZERO)
    } else {
        (
            resolve_padding(item_style, Some(content_w)),
            resolve_border_widths(item_style),
        )
    };
    let h_pad_border = padding.left + padding.right + border.left + border.right;
    let v_pad_border = padding.top + padding.bottom + border.top + border.bottom;
    let main_pad_border = if is_row { h_pad_border } else { v_pad_border };
    let cross_pad_border = if is_row { v_pad_border } else { h_pad_border };

    let (min_main_dim, max_main_dim, min_cross_dim, max_cross_dim) = if is_anon_text {
        (
            Dimension::Auto,
            Dimension::Auto,
            Dimension::Auto,
            Dimension::Auto,
        )
    } else if is_row {
        (
            item_style.min_width,
            item_style.max_width,
            item_style.min_height,
            item_style.max_height,
        )
    } else {
        (
            item_style.min_height,
            item_style.max_height,
            item_style.min_width,
            item_style.max_width,
        )
    };

    let basis_dim = if is_anon_text {
        Dimension::Auto
    } else if item_style.flex_basis != Dimension::Auto {
        item_style.flex_basis
    } else if is_row {
        item_style.width
    } else {
        item_style.height
    };

    let box_sizing = if is_anon_text {
        lumen_css::BoxSizing::ContentBox
    } else {
        item_style.box_sizing
    };

    let flex_base_size =
        if let Some(resolved_basis) = resolve_dimension(basis_dim, container_main_size) {
            dimension_to_content(resolved_basis, main_pad_border, box_sizing) + main_pad_border
        } else {
            // Intrinsic content measurement for `Auto` basis.
            let measured = match source {
                FlexItemSource::AnonText(id) => {
                    if is_row {
                        measure_inline_run_intrinsic_widths(ctx, &[id], budget).max_content
                    } else {
                        let avail = (content_w - ml - mr).max(0.0);
                        measure_inline_run_height(ctx, &[id], item_style, avail, budget)
                    }
                }
                FlexItemSource::Pseudo(owner, which) => {
                    if is_row {
                        pseudo::intrinsic(ctx, owner, which, budget).max_content
                    } else {
                        let border_w = pseudo::column_width(
                            ctx,
                            owner,
                            which,
                            container_style,
                            content_w,
                            ml + mr,
                            h_pad_border,
                            ml_auto || mr_auto,
                            budget,
                        );
                        pseudo::height_at(ctx, owner, which, border_w, content_w, budget)
                    }
                }
                FlexItemSource::Element(id) => {
                    if is_row {
                        measure_node_intrinsic_widths(ctx, id, budget).max_content
                    } else {
                        let avail_border_w = compute_column_item_border_width(
                            ctx,
                            id,
                            item_style,
                            container_style,
                            content_w,
                            ml + mr,
                            h_pad_border,
                            ml_auto || mr_auto,
                            budget,
                        );
                        measure_node_border_height_at_border_width(
                            ctx,
                            id,
                            avail_border_w,
                            Some(content_w),
                            definite_content_h,
                            budget,
                        )
                    }
                }
            };
            measured.max(main_pad_border)
        };

    // Automatic minimum size: a flex item does not shrink below its content (its min-content
    // width in a row, its content height in a column) unless it is a scroll container or
    // sets an explicit minimum. A definite specified size caps that minimum.
    let auto_min_main = if min_main_dim != Dimension::Auto
        || (!is_anon_text && item_style.overflow != lumen_css::Overflow::Visible)
    {
        0.0
    } else {
        let content_min = match source {
            FlexItemSource::AnonText(id) if is_row => {
                measure_inline_run_intrinsic_widths(ctx, &[id], budget).min_content
            }
            FlexItemSource::Element(id) if is_row => {
                // The content's min-content width, not the item's own `width`.
                let has_width = resolve_dimension(item_style.width, None).is_some();
                let plain_block = matches!(
                    item_style.display,
                    lumen_css::Display::Block | lumen_css::Display::InlineBlock
                ) && !is_img_tag(ctx.doc, id)
                    && !is_form_control_tag(ctx.doc, id);
                if has_width && plain_block {
                    measure_children_intrinsic_widths(ctx, id, budget).0 + h_pad_border
                } else if has_width {
                    0.0
                } else {
                    measure_node_intrinsic_widths(ctx, id, budget).min_content
                }
            }
            FlexItemSource::Pseudo(owner, which) if is_row => {
                if resolve_dimension(item_style.width, None).is_some() {
                    0.0
                } else {
                    pseudo::intrinsic(ctx, owner, which, budget).min_content
                }
            }
            _ if basis_dim == Dimension::Auto || is_anon_text => flex_base_size,
            FlexItemSource::Pseudo(owner, which) => {
                let border_w = pseudo::column_width(
                    ctx,
                    owner,
                    which,
                    container_style,
                    content_w,
                    ml + mr,
                    h_pad_border,
                    ml_auto || mr_auto,
                    budget,
                );
                pseudo::height_at(ctx, owner, which, border_w, content_w, budget)
            }
            FlexItemSource::Element(id) | FlexItemSource::AnonText(id) => {
                let border_w = compute_column_item_border_width(
                    ctx,
                    id,
                    item_style,
                    container_style,
                    content_w,
                    ml + mr,
                    h_pad_border,
                    ml_auto || mr_auto,
                    budget,
                );
                measure_node_border_height_at_border_width(
                    ctx,
                    id,
                    border_w,
                    Some(content_w),
                    definite_content_h,
                    budget,
                )
            }
        };
        let main_dim = if is_anon_text {
            Dimension::Auto
        } else if is_row {
            item_style.width
        } else {
            item_style.height
        };
        let specified = resolve_dimension(main_dim, container_main_size)
            .map(|v| dimension_to_content(v, main_pad_border, box_sizing) + main_pad_border);
        let mut minimum = specified.map_or(content_min, |v| v.min(content_min));
        if let Some(max) = resolve_dimension(max_main_dim, container_main_size) {
            minimum = minimum
                .min(dimension_to_content(max, main_pad_border, box_sizing) + main_pad_border);
        }
        minimum.max(main_pad_border)
    };

    let hypothetical_main = clamp_border_size(
        flex_base_size,
        min_main_dim,
        max_main_dim,
        container_main_size,
        main_pad_border,
        box_sizing,
    )
    .max(auto_min_main);

    let cross_dim = if is_anon_text {
        Dimension::Auto
    } else if is_row {
        item_style.height
    } else {
        item_style.width
    };
    let cross_is_auto = match source {
        FlexItemSource::AnonText(_) => true,
        FlexItemSource::Element(id) if is_img_tag(ctx.doc, id) => {
            if is_row {
                !img_has_definite_height(ctx.doc, id, item_style, container_cross_size)
            } else {
                !img_has_definite_width(ctx.doc, id, item_style, container_cross_size)
            }
        }
        FlexItemSource::Element(id)
            if is_checkbox_input(ctx.doc, id) || is_radio_input(ctx.doc, id) =>
        {
            false
        }
        FlexItemSource::Element(_) | FlexItemSource::Pseudo(..) => {
            resolve_dimension(cross_dim, container_cross_size).is_none()
        }
    };

    FlexItem {
        source,
        mt,
        mr,
        mb,
        ml,
        mt_auto,
        mr_auto,
        mb_auto,
        ml_auto,
        h_pad_border,
        main_pad_border,
        cross_pad_border,
        flex_grow: if is_anon_text {
            0.0
        } else {
            sanitize_non_neg(item_style.flex_grow)
        },
        flex_shrink: if is_anon_text {
            1.0
        } else {
            sanitize_non_neg(item_style.flex_shrink)
        },
        flex_base_size,
        hypothetical_main,
        resolved_main: hypothetical_main,
        hypothetical_cross: cross_pad_border,
        final_cross: cross_pad_border,
        cross_is_auto,
        min_main_dim,
        max_main_dim,
        min_cross_dim,
        max_cross_dim,
        box_sizing,
        auto_min_main,
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_column_item_border_width(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    item_style: &ComputedStyle,
    container_style: &ComputedStyle,
    container_content_w: f32,
    h_margins: f32,
    h_pad_border: f32,
    has_h_auto_margin: bool,
    budget: &mut BudgetTracker,
) -> f32 {
    if let Some(w_val) = resolve_dimension(item_style.width, Some(container_content_w)) {
        let cw = dimension_to_content(w_val, h_pad_border, item_style.box_sizing);
        return clamp_border_size(
            cw + h_pad_border,
            item_style.min_width,
            item_style.max_width,
            Some(container_content_w),
            h_pad_border,
            item_style.box_sizing,
        );
    }

    if is_img_tag(ctx.doc, node_id)
        && img_has_definite_width(ctx.doc, node_id, item_style, Some(container_content_w))
    {
        let intr = measure_node_intrinsic_widths(ctx, node_id, budget);
        return clamp_border_size(
            intr.max_content,
            item_style.min_width,
            item_style.max_width,
            Some(container_content_w),
            h_pad_border,
            item_style.box_sizing,
        );
    }

    let avail = (container_content_w - h_margins).max(h_pad_border);
    let alignment = item_style.align_self.unwrap_or(container_style.align_items);
    let raw_w = if !has_h_auto_margin && alignment == AlignItems::Stretch {
        avail
    } else {
        let intr = measure_node_intrinsic_widths(ctx, node_id, budget);
        intr.max_content.min(avail).max(intr.min_content)
    };
    clamp_border_size(
        raw_w,
        item_style.min_width,
        item_style.max_width,
        Some(container_content_w),
        h_pad_border,
        item_style.box_sizing,
    )
}

/// Does what `align-content` says with the `free` space across the lines: they grow, or it goes
/// before and between them.
fn share_between_lines(lines: &mut [FlexLine], style: &ComputedStyle, free: f32) -> (f32, f32) {
    let count = lines.len();
    if style.flex_wrap == FlexWrap::NoWrap || style.align_content == JustifyContent::Normal {
        for line in lines {
            line.cross_size += free / count as f32;
        }
        return (0.0, 0.0);
    }
    distribute(style.align_content, free, count)
}

fn collect_flex_lines(
    items: &[FlexItem],
    is_row: bool,
    main_gap: f32,
    wrap_limit: Option<f32>,
) -> Vec<FlexLine> {
    let mut lines = Vec::new();
    let mut cur_indices = Vec::new();
    let mut cur_sum = 0.0_f32;

    for (idx, item) in items.iter().enumerate() {
        let outer = item.hypothetical_outer_main(is_row);
        if let Some(limit) = wrap_limit {
            if !cur_indices.is_empty() && cur_sum + main_gap + outer > limit + 1e-3 {
                lines.push(FlexLine {
                    item_indices: std::mem::take(&mut cur_indices),
                    cross_size: 0.0,
                });
                cur_sum = 0.0;
            }
        }
        if !cur_indices.is_empty() {
            cur_sum += main_gap;
        }
        cur_sum += outer;
        cur_indices.push(idx);
    }

    if !cur_indices.is_empty() {
        lines.push(FlexLine {
            item_indices: cur_indices,
            cross_size: 0.0,
        });
    }
    lines
}

fn compute_line_hypothetical_main(
    items: &[FlexItem],
    line: &FlexLine,
    is_row: bool,
    main_gap: f32,
) -> f32 {
    let gaps = main_gap * (line.item_indices.len().saturating_sub(1) as f32);
    let sum: f32 = line
        .item_indices
        .iter()
        .map(|&idx| items[idx].hypothetical_outer_main(is_row))
        .sum();
    sum + gaps
}

fn resolve_line_flexible_lengths(
    items: &mut [FlexItem],
    line: &FlexLine,
    is_row: bool,
    main_gap: f32,
    container_main_size: Option<f32>,
) {
    let Some(c_main) = container_main_size else {
        for &idx in &line.item_indices {
            items[idx].resolved_main = items[idx].hypothetical_main;
        }
        return;
    };

    let k = line.item_indices.len();
    if k == 0 {
        return;
    }
    let gaps_total = main_gap * (k.saturating_sub(1) as f32);
    let avail_items_main = c_main - gaps_total;

    let hypothetical_sum: f32 = line
        .item_indices
        .iter()
        .map(|&idx| items[idx].hypothetical_outer_main(is_row))
        .sum();
    let grow_mode = hypothetical_sum < avail_items_main;

    let mut frozen = vec![false; k];
    let mut target_sizes = vec![0.0_f32; k];

    for (pos, &idx) in line.item_indices.iter().enumerate() {
        let item = &items[idx];
        let inflexible = if grow_mode {
            item.flex_grow <= 0.0
        } else {
            item.flex_shrink <= 0.0
        };
        let base_violates = if grow_mode {
            item.flex_base_size > item.hypothetical_main
        } else {
            item.flex_base_size < item.hypothetical_main
        };
        if inflexible || base_violates {
            frozen[pos] = true;
            target_sizes[pos] = item.hypothetical_main;
        } else {
            target_sizes[pos] = item.flex_base_size;
        }
    }

    for _ in 0..=k {
        let mut used_frozen = 0.0_f32;
        let mut used_unfrozen_base = 0.0_f32;
        let mut sum_factors = 0.0_f32;
        let mut sum_scaled_shrink = 0.0_f32;
        let mut unfrozen_count = 0usize;

        for (pos, &idx) in line.item_indices.iter().enumerate() {
            let item = &items[idx];
            let m_sum = item.main_margin_sum(is_row);
            if frozen[pos] {
                used_frozen += target_sizes[pos] + m_sum;
            } else {
                used_unfrozen_base += item.flex_base_size + m_sum;
                if grow_mode {
                    sum_factors += item.flex_grow;
                } else {
                    sum_factors += item.flex_shrink;
                    sum_scaled_shrink += item.flex_shrink * item.flex_base_size;
                }
                unfrozen_count += 1;
            }
        }

        if unfrozen_count == 0 {
            break;
        }

        let remaining_free = avail_items_main - used_frozen - used_unfrozen_base;
        let mut any_clamped = false;

        for (pos, &idx) in line.item_indices.iter().enumerate() {
            if frozen[pos] {
                continue;
            }
            let item = &items[idx];
            let raw = if grow_mode {
                if sum_factors > 0.0 && remaining_free > 0.0 {
                    let factor = if sum_factors < 1.0 { sum_factors } else { 1.0 };
                    item.flex_base_size + (remaining_free * factor) * (item.flex_grow / sum_factors)
                } else {
                    item.flex_base_size
                }
            } else if sum_scaled_shrink > 0.0 && remaining_free < 0.0 {
                let factor = if sum_factors < 1.0 { sum_factors } else { 1.0 };
                let deficit = (-remaining_free) * factor;
                let ratio = (item.flex_shrink * item.flex_base_size) / sum_scaled_shrink;
                (item.flex_base_size - deficit * ratio).max(item.main_pad_border)
            } else {
                item.flex_base_size
            };

            let clamped = clamp_border_size(
                raw,
                item.min_main_dim,
                item.max_main_dim,
                container_main_size,
                item.main_pad_border,
                item.box_sizing,
            )
            .max(item.auto_min_main);
            target_sizes[pos] = clamped;
            if (clamped - raw).abs() > 1e-4 {
                frozen[pos] = true;
                any_clamped = true;
            }
        }

        if !any_clamped {
            break;
        }
    }

    for (pos, &idx) in line.item_indices.iter().enumerate() {
        items[idx].resolved_main = target_sizes[pos].max(items[idx].main_pad_border);
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_item_hypothetical_cross(
    ctx: &LayoutReadCtx<'_>,
    item: &mut FlexItem,
    container_style: &ComputedStyle,
    is_row: bool,
    content_w: f32,
    definite_content_h: Option<f32>,
    container_cross_size: Option<f32>,
    budget: &mut BudgetTracker,
) {
    let item_style = item.source.style(ctx);
    let is_anon_text = matches!(item.source, FlexItemSource::AnonText(_));
    let cross_dim = if is_anon_text {
        Dimension::Auto
    } else if is_row {
        item_style.height
    } else {
        item_style.width
    };

    let raw_cross = if let Some(resolved_cross) = resolve_dimension(cross_dim, container_cross_size)
    {
        dimension_to_content(resolved_cross, item.cross_pad_border, item.box_sizing)
            + item.cross_pad_border
    } else if is_row {
        match item.source {
            FlexItemSource::AnonText(id) => {
                let avail = (item.resolved_main - item.h_pad_border).max(0.0);
                measure_inline_run_height(ctx, &[id], item_style, avail, budget)
            }
            FlexItemSource::Element(id) => measure_node_border_height_at_border_width(
                ctx,
                id,
                item.resolved_main,
                Some(content_w),
                definite_content_h,
                budget,
            ),
            FlexItemSource::Pseudo(owner, which) => {
                pseudo::height_at(ctx, owner, which, item.resolved_main, content_w, budget)
            }
        }
    } else {
        match item.source {
            FlexItemSource::AnonText(id) => {
                let avail = (content_w - item.ml - item.mr).max(0.0);
                measure_inline_run_intrinsic_widths(ctx, &[id], budget)
                    .max_content
                    .min(avail)
            }
            FlexItemSource::Element(id) => compute_column_item_border_width(
                ctx,
                id,
                item_style,
                container_style,
                content_w,
                item.ml + item.mr,
                item.h_pad_border,
                item.ml_auto || item.mr_auto,
                budget,
            ),
            FlexItemSource::Pseudo(owner, which) => pseudo::column_width(
                ctx,
                owner,
                which,
                container_style,
                content_w,
                item.ml + item.mr,
                item.h_pad_border,
                item.ml_auto || item.mr_auto,
                budget,
            ),
        }
    };

    item.hypothetical_cross = clamp_border_size(
        raw_cross,
        item.min_cross_dim,
        item.max_cross_dim,
        container_cross_size,
        item.cross_pad_border,
        item.box_sizing,
    );
}
