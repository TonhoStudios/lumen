#![forbid(unsafe_code)]

//! CSS Grid layout (`Display::Grid`): track resolution (`Px`, `Percent`, `Auto`, `Fr`),
//! 2D sequential occupancy auto-placement with `grid_column_span` / `grid_row_span`,
//! gaps, alignment, and `max_grid_tracks` resource limit enforcement.

use lumen_css::{AlignItems, ComputedStyle, Dimension, GridTrackSize, JustifyContent};
use lumen_dom::{NodeId, NodeKind};

use crate::block::{
    layout_anon_text_commit_at_position, layout_box_commit_at_position,
    measure_node_border_height_at_border_width, measure_node_intrinsic_widths,
};
use crate::inline::{
    measure_inline_run_height, measure_inline_run_intrinsic_widths, IntrinsicWidths,
};
use crate::tree::{
    build_box_geometry, clamp_border_size, clamp_content_size, dimension_to_content,
    effective_gaps, img_has_definite_height, img_has_definite_width, is_checkbox_input,
    is_form_control_tag, is_ignored_node, is_img_tag, is_out_of_flow, is_radio_input,
    is_whitespace_only, resolve_border_widths, resolve_dimension,
    resolve_form_control_content_size, resolve_img_content_size, resolve_padding, sanitize_non_neg,
    BoxContent, BudgetTracker, DeferredPositioned, InternalTree, LayoutQueues, LayoutReadCtx,
    PaintStyle,
};

#[derive(Debug, Clone, Copy)]
enum GridItemSource {
    Element(NodeId),
    AnonText(NodeId),
}

#[derive(Debug, Clone)]
struct PlacedGridItem {
    source: GridItemSource,
    row: usize,
    col: usize,
    row_span: usize,
    col_span: usize,
    mt: f32,
    mr: f32,
    mb: f32,
    ml: f32,
    mt_auto: bool,
    mr_auto: bool,
    mb_auto: bool,
    ml_auto: bool,
    v_pb: f32,
    border_w: f32,
    border_h: f32,
    height_is_auto: bool,
}

#[derive(Debug, Clone)]
struct GridPlacement {
    source: GridItemSource,
    border_x: f32,
    border_y: f32,
    border_w: f32,
    border_h: f32,
    margins: (f32, f32, f32, f32),
}

#[derive(Debug)]
struct GridSolution {
    resolved_content_h: f32,
    placements: Vec<GridPlacement>,
    out_of_flow: Vec<NodeId>,
}

/// Measures `(min_content, max_content)` border-box widths of a `Display::Grid` container.
pub(crate) fn measure_grid_intrinsic_widths(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    style: &ComputedStyle,
    budget: &mut BudgetTracker,
) -> IntrinsicWidths {
    let padding = resolve_padding(style);
    let border = resolve_border_widths(style);
    let h_pb = padding.left + padding.right + border.left + border.right;

    if let Some(w_val) = resolve_dimension(style.width, None) {
        let cw = dimension_to_content(w_val, h_pb, style.box_sizing);
        let bw = clamp_border_size(
            cw + h_pb,
            style.min_width,
            style.max_width,
            None,
            h_pb,
            style.box_sizing,
        );
        return IntrinsicWidths {
            min_content: bw,
            max_content: bw,
        };
    }

    let raw_col_defs = if style.grid_template_columns.is_empty() {
        vec![GridTrackSize::Fr(1.0)]
    } else {
        style.grid_template_columns.clone()
    };
    let allowed_cols = budget.check_grid_tracks(raw_col_defs.len());
    let col_defs = &raw_col_defs[..allowed_cols];
    if col_defs.is_empty() {
        let min_b = clamp_border_size(
            h_pb,
            style.min_width,
            style.max_width,
            None,
            h_pb,
            style.box_sizing,
        );
        return IntrinsicWidths {
            min_content: min_b,
            max_content: min_b,
        };
    }

    let (sources, _) = collect_grid_sources(ctx, node_id, budget);
    let (_, col_gap) = effective_gaps(style);
    let num_cols = col_defs.len();
    let placed = place_items_on_grid(ctx, &sources, num_cols, budget);

    let mut col_min = vec![0.0_f32; num_cols];
    let mut col_max = vec![0.0_f32; num_cols];

    for (c, track) in col_defs.iter().enumerate() {
        if let GridTrackSize::Px(px) = *track {
            let v = sanitize_non_neg(px);
            col_min[c] = v;
            col_max[c] = v;
        }
    }

    for &(src, _, col, _, col_span) in &placed {
        if !budget.try_step() {
            break;
        }
        let intr = measure_grid_item_intrinsic(ctx, src, budget);
        if col_span == 1 {
            if !matches!(col_defs[col], GridTrackSize::Px(_)) {
                col_min[col] = col_min[col].max(intr.min_content);
                col_max[col] = col_max[col].max(intr.max_content);
            }
        } else {
            let span_gaps = col_gap * (col_span.saturating_sub(1) as f32);
            let cur_min: f32 = col_min[col..col + col_span].iter().sum::<f32>() + span_gaps;
            let cur_max: f32 = col_max[col..col + col_span].iter().sum::<f32>() + span_gaps;
            let flex_count = (col..col + col_span)
                .filter(|&c| !matches!(col_defs[c], GridTrackSize::Px(_)))
                .count();
            if flex_count > 0 {
                if intr.min_content > cur_min {
                    let add = (intr.min_content - cur_min) / flex_count as f32;
                    for c in col..col + col_span {
                        if !matches!(col_defs[c], GridTrackSize::Px(_)) {
                            col_min[c] += add;
                        }
                    }
                }
                if intr.max_content > cur_max {
                    let add = (intr.max_content - cur_max) / flex_count as f32;
                    for c in col..col + col_span {
                        if !matches!(col_defs[c], GridTrackSize::Px(_)) {
                            col_max[c] += add;
                        }
                    }
                }
            }
        }
    }

    let total_gaps = col_gap * (num_cols.saturating_sub(1) as f32);
    let sum_min = col_min.iter().sum::<f32>() + total_gaps;
    let sum_max = col_max.iter().sum::<f32>() + total_gaps;

    let min_b = clamp_border_size(
        sum_min + h_pb,
        style.min_width,
        style.max_width,
        None,
        h_pb,
        style.box_sizing,
    );
    let max_b = clamp_border_size(
        sum_max + h_pb,
        style.min_width,
        style.max_width,
        None,
        h_pb,
        style.box_sizing,
    );
    IntrinsicWidths {
        min_content: min_b,
        max_content: max_b.max(min_b),
    }
}

/// Measures the content-box height of a `Display::Grid` container at `content_w`.
pub(crate) fn measure_grid_content_height(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    style: &ComputedStyle,
    content_w: f32,
    definite_content_h: Option<f32>,
    containing_h: Option<f32>,
    budget: &mut BudgetTracker,
) -> f32 {
    let solution = solve_grid_layout(
        ctx,
        node_id,
        style,
        0.0,
        0.0,
        content_w,
        definite_content_h,
        containing_h,
        budget,
    );
    solution.resolved_content_h
}

/// Lays out a CSS Grid container (`Display::Grid`), committing its box and placed
/// children into `tree` and returning `(content_w, content_h)` if allocated.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_grid_container(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    style: &ComputedStyle,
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
) -> Option<(usize, f32, f32)> {
    let padding = resolve_padding(style);
    let border = resolve_border_widths(style);
    let content_x = border_x + border.left + padding.left;
    let content_y = border_y + border.top + padding.top;

    let solution = solve_grid_layout(
        ctx,
        node_id,
        style,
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

    for placement in solution.placements {
        if budget.is_exhausted() {
            break;
        }
        let child_box_opt = match placement.source {
            GridItemSource::Element(child_id) => layout_box_commit_at_position(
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
            ),
            GridItemSource::AnonText(text_id) => layout_anon_text_commit_at_position(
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

    for oof_id in solution.out_of_flow {
        let oof_style = ctx.style_of(oof_id);
        let entry = DeferredPositioned {
            node_id: oof_id,
            static_x: content_x,
            static_y: content_y,
        };
        if oof_style.position == lumen_css::Position::Fixed {
            queues.fixed_queue.push(entry);
        } else {
            queues.abs_queue.push(entry);
        }
    }

    tree.boxes[box_idx].children = children_indices;
    tree.internal[box_idx].contents = contents;
    Some((box_idx, content_w, solution.resolved_content_h))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_grid_commit(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    style: &ComputedStyle,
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
    layout_grid_container(
        ctx,
        node_id,
        style,
        is_html,
        is_body,
        border_x,
        border_y,
        content_w,
        definite_content_h,
        containing_h,
        margins,
        tree,
        queues,
        budget,
    )
    .map(|(box_idx, _, _)| box_idx)
}

fn collect_grid_sources(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    budget: &mut BudgetTracker,
) -> (Vec<GridItemSource>, Vec<NodeId>) {
    let mut sources = Vec::new();
    let mut out_of_flow = Vec::new();
    for child_id in ctx.doc.flat_children(node_id) {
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
                    sources.push(GridItemSource::AnonText(child_id));
                }
            }
            NodeKind::Element(_) => {
                if is_out_of_flow(ctx.style_of(child_id)) {
                    out_of_flow.push(child_id);
                } else {
                    sources.push(GridItemSource::Element(child_id));
                }
            }
            NodeKind::Document | NodeKind::Comment(_) => {}
        }
    }
    (sources, out_of_flow)
}

fn place_items_on_grid(
    ctx: &LayoutReadCtx<'_>,
    sources: &[GridItemSource],
    num_cols: usize,
    budget: &mut BudgetTracker,
) -> Vec<(GridItemSource, usize, usize, usize, usize)> {
    if num_cols == 0 {
        return Vec::new();
    }
    let max_rows = budget.max_grid_tracks().max(1);
    let mut occupied: Vec<Vec<bool>> = Vec::new();
    let mut placed = Vec::with_capacity(sources.len());
    let mut cur_row = 0usize;
    let mut cur_col = 0usize;

    for &src in sources {
        if !budget.try_step() {
            break;
        }
        let (raw_col_span, raw_row_span) = match src {
            GridItemSource::AnonText(_) => (1usize, 1usize),
            GridItemSource::Element(id) => {
                let st = ctx.style_of(id);
                (
                    st.grid_column_span.max(1) as usize,
                    st.grid_row_span.max(1) as usize,
                )
            }
        };
        let col_span = raw_col_span.min(num_cols);
        let row_span = if raw_row_span > max_rows {
            budget.check_grid_tracks(raw_row_span);
            max_rows
        } else {
            raw_row_span
        };

        let mut r = cur_row;
        let mut placed_pos: Option<(usize, usize)> = None;
        while r + row_span <= max_rows {
            let needed_rows = r + row_span;
            if occupied.len() < needed_rows {
                occupied.resize_with(needed_rows, || vec![false; num_cols]);
            }
            let start_c = if r == cur_row { cur_col } else { 0 };
            if start_c + col_span <= num_cols {
                for c in start_c..=(num_cols - col_span) {
                    let mut free = true;
                    for row_slice in &occupied[r..r + row_span] {
                        if row_slice[c..c + col_span].iter().any(|&cell| cell) {
                            free = false;
                            break;
                        }
                    }
                    if free {
                        placed_pos = Some((r, c));
                        break;
                    }
                }
            }
            if placed_pos.is_some() {
                break;
            }
            r += 1;
        }

        let Some((pr, pc)) = placed_pos else {
            budget.check_grid_tracks(r.saturating_add(row_span));
            break;
        };

        for row_slice in &mut occupied[pr..pr + row_span] {
            for cell in &mut row_slice[pc..pc + col_span] {
                *cell = true;
            }
        }
        placed.push((src, pr, pc, row_span, col_span));

        cur_row = pr;
        cur_col = pc + col_span;
        if cur_col >= num_cols {
            cur_row += 1;
            cur_col = 0;
        }
    }

    placed
}

fn measure_grid_item_intrinsic(
    ctx: &LayoutReadCtx<'_>,
    src: GridItemSource,
    budget: &mut BudgetTracker,
) -> IntrinsicWidths {
    match src {
        GridItemSource::AnonText(id) => measure_inline_run_intrinsic_widths(ctx, &[id], budget),
        GridItemSource::Element(id) => {
            let st = ctx.style_of(id);
            let ml = resolve_dimension(st.margin.left, None).unwrap_or(0.0);
            let mr = resolve_dimension(st.margin.right, None).unwrap_or(0.0);
            let mut intr = measure_node_intrinsic_widths(ctx, id, budget);
            intr.min_content = (intr.min_content + ml + mr).max(0.0);
            intr.max_content = (intr.max_content + ml + mr).max(0.0);
            intr
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn solve_grid_layout(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    style: &ComputedStyle,
    content_x: f32,
    content_y: f32,
    content_w: f32,
    definite_content_h: Option<f32>,
    containing_h: Option<f32>,
    budget: &mut BudgetTracker,
) -> GridSolution {
    let padding = resolve_padding(style);
    let border = resolve_border_widths(style);
    let v_pb = padding.top + padding.bottom + border.top + border.bottom;

    let raw_col_defs = if style.grid_template_columns.is_empty() {
        vec![GridTrackSize::Fr(1.0)]
    } else {
        style.grid_template_columns.clone()
    };
    let allowed_cols = budget.check_grid_tracks(raw_col_defs.len());
    let col_defs = &raw_col_defs[..allowed_cols];

    let allowed_row_defs = budget.check_grid_tracks(style.grid_template_rows.len());
    let row_defs = &style.grid_template_rows[..allowed_row_defs];

    let (sources, out_of_flow) = collect_grid_sources(ctx, node_id, budget);

    if col_defs.is_empty() {
        let resolved_h = definite_content_h.unwrap_or_else(|| {
            clamp_content_size(
                0.0,
                style.min_height,
                style.max_height,
                containing_h,
                v_pb,
                style.box_sizing,
            )
        });
        return GridSolution {
            resolved_content_h: resolved_h,
            placements: Vec::new(),
            out_of_flow,
        };
    }

    let (row_gap, col_gap) = effective_gaps(style);
    let num_cols = col_defs.len();
    let placed_raw = place_items_on_grid(ctx, &sources, num_cols, budget);

    let max_occupied_row = placed_raw
        .iter()
        .map(|&(_, r, _, rs, _)| r + rs)
        .max()
        .unwrap_or(0);
    let num_rows = max_occupied_row.max(row_defs.len());

    // 1. Resolve column track widths: Px, Percent, Auto, then proportional Fr.
    let mut col_widths = vec![0.0_f32; num_cols];
    let mut is_auto_col = vec![false; num_cols];
    let mut fr_col_weights = vec![0.0_f32; num_cols];

    for (c, track) in col_defs.iter().enumerate() {
        match *track {
            GridTrackSize::Px(px) => {
                col_widths[c] = sanitize_non_neg(px);
            }
            GridTrackSize::Percent(pct) => {
                col_widths[c] = sanitize_non_neg(content_w) * (sanitize_non_neg(pct) / 100.0);
            }
            GridTrackSize::Auto => {
                is_auto_col[c] = true;
            }
            GridTrackSize::Fr(w) => {
                fr_col_weights[c] = sanitize_non_neg(w);
            }
        }
    }

    // Measure intrinsic widths for Auto columns (single-column first, then spanned excess).
    if is_auto_col.iter().any(|&a| a) {
        let mut intr_widths = Vec::with_capacity(placed_raw.len());
        for &(src, _, col, _, col_span) in &placed_raw {
            let intr_max = measure_grid_item_intrinsic(ctx, src, budget).max_content;
            intr_widths.push(intr_max);
            if col_span == 1 && is_auto_col[col] {
                col_widths[col] = col_widths[col].max(intr_max);
            }
        }
        for (i, &(_, _, col, _, col_span)) in placed_raw.iter().enumerate() {
            if col_span <= 1 {
                continue;
            }
            let span_auto_count = (col..col + col_span).filter(|&c| is_auto_col[c]).count();
            if span_auto_count == 0 {
                continue;
            }
            let span_gaps = col_gap * (col_span.saturating_sub(1) as f32);
            let cur_sum: f32 = col_widths[col..col + col_span].iter().sum::<f32>() + span_gaps;
            let needed = intr_widths[i];
            if needed > cur_sum {
                let extra = (needed - cur_sum) / span_auto_count as f32;
                for c in col..col + col_span {
                    if is_auto_col[c] {
                        col_widths[c] += extra;
                    }
                }
            }
        }
    }

    let total_col_gaps = col_gap * (num_cols.saturating_sub(1) as f32);
    let fixed_and_auto_w: f32 = col_widths.iter().sum();
    let rem_col_w = (content_w - total_col_gaps - fixed_and_auto_w).max(0.0);
    let total_col_fr: f32 = fr_col_weights.iter().sum();
    if total_col_fr > 0.0 {
        for c in 0..num_cols {
            if fr_col_weights[c] > 0.0 {
                col_widths[c] = rem_col_w * (fr_col_weights[c] / total_col_fr);
            }
        }
    }

    // Apply JustifyContent across column tracks when tracks don't fill `content_w`.
    let used_cols_w = col_widths.iter().sum::<f32>() + total_col_gaps;
    let extra_w = (content_w - used_cols_w).max(0.0);
    let (col_start_offset, extra_col_gap) = match style.justify_content {
        JustifyContent::FlexStart => (0.0, 0.0),
        JustifyContent::Center => (extra_w * 0.5, 0.0),
        JustifyContent::FlexEnd => (extra_w, 0.0),
        JustifyContent::SpaceBetween => {
            if num_cols > 1 {
                (0.0, extra_w / (num_cols - 1) as f32)
            } else {
                (0.0, 0.0)
            }
        }
        JustifyContent::SpaceAround => {
            if num_cols > 0 {
                let slot = extra_w / num_cols as f32;
                (slot * 0.5, slot)
            } else {
                (0.0, 0.0)
            }
        }
    };

    let mut col_x = vec![0.0_f32; num_cols];
    for c in 0..num_cols {
        if c == 0 {
            col_x[0] = col_start_offset;
        } else {
            col_x[c] = col_x[c - 1] + col_widths[c - 1] + col_gap + extra_col_gap;
        }
    }

    // 2. Measure every placed item into its spanned cell width.
    let mut items = Vec::with_capacity(placed_raw.len());
    for (src, row, col, row_span, col_span) in placed_raw {
        if !budget.try_step() {
            break;
        }
        let cell_w =
            ((col_x[col + col_span - 1] + col_widths[col + col_span - 1]) - col_x[col]).max(0.0);
        let row_definite_h = if row_span == 1 {
            match row_defs.get(row).copied() {
                Some(GridTrackSize::Px(px)) => Some(sanitize_non_neg(px)),
                Some(GridTrackSize::Percent(pct)) => {
                    definite_content_h.map(|ch| ch * (sanitize_non_neg(pct) / 100.0))
                }
                _ => None,
            }
        } else {
            None
        };
        items.push(measure_placed_grid_item(
            ctx,
            src,
            row,
            col,
            row_span,
            col_span,
            cell_w,
            row_definite_h.or(definite_content_h),
            budget,
        ));
    }

    // 3. Resolve row heights.
    let mut row_heights = vec![0.0_f32; num_rows];
    let mut is_auto_row = vec![false; num_rows];
    let mut fr_row_weights = vec![0.0_f32; num_rows];
    let mut fr_row_intrinsic = vec![0.0_f32; num_rows];

    for r in 0..num_rows {
        let track = row_defs.get(r).copied().unwrap_or(GridTrackSize::Auto);
        match track {
            GridTrackSize::Px(px) => {
                row_heights[r] = sanitize_non_neg(px);
            }
            GridTrackSize::Percent(pct) => {
                if let Some(ch) = definite_content_h {
                    row_heights[r] = ch * (sanitize_non_neg(pct) / 100.0);
                } else {
                    is_auto_row[r] = true;
                }
            }
            GridTrackSize::Auto => {
                is_auto_row[r] = true;
            }
            GridTrackSize::Fr(w) => {
                fr_row_weights[r] = sanitize_non_neg(w);
            }
        }
    }

    for item in &items {
        let outer_h = item.border_h + item.mt + item.mb;
        if item.row_span == 1 {
            if is_auto_row[item.row] {
                row_heights[item.row] = row_heights[item.row].max(outer_h);
            } else if fr_row_weights[item.row] > 0.0 {
                fr_row_intrinsic[item.row] = fr_row_intrinsic[item.row].max(outer_h);
            }
        }
    }

    for item in &items {
        if item.row_span <= 1 {
            continue;
        }
        let outer_h = item.border_h + item.mt + item.mb;
        let span_gaps = row_gap * (item.row_span.saturating_sub(1) as f32);
        let r_end = item.row + item.row_span;
        let cur_sum: f32 = (item.row..r_end)
            .map(|r| {
                if is_auto_row[r] || fr_row_weights[r] == 0.0 {
                    row_heights[r]
                } else {
                    fr_row_intrinsic[r]
                }
            })
            .sum::<f32>()
            + span_gaps;
        if outer_h > cur_sum {
            let auto_count = (item.row..r_end).filter(|&r| is_auto_row[r]).count();
            if auto_count > 0 {
                let extra = (outer_h - cur_sum) / auto_count as f32;
                for r in item.row..r_end {
                    if is_auto_row[r] {
                        row_heights[r] += extra;
                    }
                }
            } else {
                let fr_count = (item.row..r_end)
                    .filter(|&r| fr_row_weights[r] > 0.0)
                    .count();
                if fr_count > 0 {
                    let extra = (outer_h - cur_sum) / fr_count as f32;
                    for r in item.row..r_end {
                        if fr_row_weights[r] > 0.0 {
                            fr_row_intrinsic[r] += extra;
                        }
                    }
                }
            }
        }
    }

    let total_row_gaps = row_gap * (num_rows.saturating_sub(1) as f32);
    let total_row_fr: f32 = fr_row_weights.iter().sum();
    if total_row_fr > 0.0 {
        if let Some(ch) = definite_content_h {
            let non_fr_sum: f32 = (0..num_rows)
                .filter(|&r| fr_row_weights[r] == 0.0)
                .map(|r| row_heights[r])
                .sum();
            let rem_h = (ch - total_row_gaps - non_fr_sum).max(0.0);
            for r in 0..num_rows {
                if fr_row_weights[r] > 0.0 {
                    row_heights[r] = rem_h * (fr_row_weights[r] / total_row_fr);
                }
            }
        } else {
            let mut fr_unit = 0.0_f32;
            for r in 0..num_rows {
                if fr_row_weights[r] > 0.0 {
                    fr_unit = fr_unit.max(fr_row_intrinsic[r] / fr_row_weights[r]);
                }
            }
            for r in 0..num_rows {
                if fr_row_weights[r] > 0.0 {
                    row_heights[r] = fr_unit * fr_row_weights[r];
                }
            }
        }
    }

    let natural_h = row_heights.iter().sum::<f32>() + total_row_gaps;
    let resolved_content_h = definite_content_h.unwrap_or_else(|| {
        clamp_content_size(
            natural_h,
            style.min_height,
            style.max_height,
            containing_h,
            v_pb,
            style.box_sizing,
        )
    });

    let mut row_y = vec![0.0_f32; num_rows];
    for r in 1..num_rows {
        row_y[r] = row_y[r - 1] + row_heights[r - 1] + row_gap;
    }

    // 4. Finalize placements with AlignItems and auto margins inside cells.
    let mut placements = Vec::with_capacity(items.len());
    for mut item in items {
        let cell_x = col_x[item.col];
        let cell_w = ((col_x[item.col + item.col_span - 1]
            + col_widths[item.col + item.col_span - 1])
            - cell_x)
            .max(0.0);
        let cell_y = row_y[item.row];
        let cell_h = ((row_y[item.row + item.row_span - 1]
            + row_heights[item.row + item.row_span - 1])
            - cell_y)
            .max(0.0);

        let h_free = (cell_w - item.border_w - item.ml - item.mr).max(0.0);
        if item.ml_auto && item.mr_auto {
            item.ml = h_free * 0.5;
            item.mr = h_free * 0.5;
        } else if item.ml_auto {
            item.ml = h_free;
        } else if item.mr_auto {
            item.mr = h_free;
        }

        let has_v_auto_margin = item.mt_auto || item.mb_auto;
        let final_border_h = if !has_v_auto_margin
            && style.align_items == AlignItems::Stretch
            && item.height_is_auto
        {
            let stretched = (cell_h - item.mt - item.mb).max(item.v_pb);
            match item.source {
                GridItemSource::AnonText(_) => stretched,
                GridItemSource::Element(id) => {
                    let st = ctx.style_of(id);
                    clamp_border_size(
                        stretched,
                        st.min_height,
                        st.max_height,
                        Some(cell_h),
                        item.v_pb,
                        st.box_sizing,
                    )
                }
            }
        } else {
            item.border_h
        };

        let v_free = (cell_h - final_border_h - item.mt - item.mb).max(0.0);
        let align_dy = if has_v_auto_margin {
            match (item.mt_auto, item.mb_auto) {
                (true, true) => {
                    item.mt = v_free * 0.5;
                    item.mb = v_free * 0.5;
                }
                (true, false) => item.mt = v_free,
                (false, true) => item.mb = v_free,
                (false, false) => {}
            }
            0.0
        } else {
            match style.align_items {
                AlignItems::Stretch | AlignItems::FlexStart => 0.0,
                AlignItems::Center => v_free * 0.5,
                AlignItems::FlexEnd => v_free,
            }
        };

        placements.push(GridPlacement {
            source: item.source,
            border_x: content_x + cell_x + item.ml,
            border_y: content_y + cell_y + align_dy + item.mt,
            border_w: item.border_w,
            border_h: final_border_h,
            margins: (item.mt, item.mr, item.mb, item.ml),
        });
    }

    GridSolution {
        resolved_content_h,
        placements,
        out_of_flow,
    }
}

#[allow(clippy::too_many_arguments)]
fn measure_placed_grid_item(
    ctx: &LayoutReadCtx<'_>,
    source: GridItemSource,
    row: usize,
    col: usize,
    row_span: usize,
    col_span: usize,
    cell_w: f32,
    containing_h: Option<f32>,
    budget: &mut BudgetTracker,
) -> PlacedGridItem {
    match source {
        GridItemSource::AnonText(id) => {
            let st = ctx.style_of(id);
            let h = measure_inline_run_height(ctx, &[id], st, cell_w, budget);
            PlacedGridItem {
                source,
                row,
                col,
                row_span,
                col_span,
                mt: 0.0,
                mr: 0.0,
                mb: 0.0,
                ml: 0.0,
                mt_auto: false,
                mr_auto: false,
                mb_auto: false,
                ml_auto: false,
                v_pb: 0.0,
                border_w: cell_w,
                border_h: h,
                height_is_auto: true,
            }
        }
        GridItemSource::Element(id) => {
            let st = ctx.style_of(id);
            let padding = resolve_padding(st);
            let border = resolve_border_widths(st);
            let h_pb = padding.left + padding.right + border.left + border.right;
            let v_pb = padding.top + padding.bottom + border.top + border.bottom;

            let mt_auto = st.margin.top == Dimension::Auto;
            let mr_auto = st.margin.right == Dimension::Auto;
            let mb_auto = st.margin.bottom == Dimension::Auto;
            let ml_auto = st.margin.left == Dimension::Auto;

            let mt = resolve_dimension(st.margin.top, Some(cell_w)).unwrap_or(0.0);
            let mr = resolve_dimension(st.margin.right, Some(cell_w)).unwrap_or(0.0);
            let mb = resolve_dimension(st.margin.bottom, Some(cell_w)).unwrap_or(0.0);
            let ml = resolve_dimension(st.margin.left, Some(cell_w)).unwrap_or(0.0);

            let (border_w, border_h, height_is_auto) = if is_img_tag(ctx.doc, id) {
                let (cw, ch) =
                    resolve_img_content_size(ctx, id, st, Some(cell_w), containing_h, h_pb, v_pb);
                let bw = cw + h_pb;
                let bh = ch + v_pb;
                let h_auto = !img_has_definite_height(ctx.doc, id, st, containing_h);
                let _ = img_has_definite_width(ctx.doc, id, st, Some(cell_w));
                (bw, bh, h_auto)
            } else if is_form_control_tag(ctx.doc, id) {
                let (cw, ch) = resolve_form_control_content_size(
                    ctx,
                    id,
                    st,
                    Some(cell_w),
                    containing_h,
                    h_pb,
                    v_pb,
                    budget,
                );
                let h_auto = !is_checkbox_input(ctx.doc, id)
                    && !is_radio_input(ctx.doc, id)
                    && resolve_dimension(st.height, containing_h).is_none();
                (cw + h_pb, ch + v_pb, h_auto)
            } else {
                let bw = if let Some(w_val) = resolve_dimension(st.width, Some(cell_w)) {
                    let cw = dimension_to_content(w_val, h_pb, st.box_sizing);
                    clamp_border_size(
                        cw + h_pb,
                        st.min_width,
                        st.max_width,
                        Some(cell_w),
                        h_pb,
                        st.box_sizing,
                    )
                } else if ml_auto || mr_auto {
                    let intr = measure_node_intrinsic_widths(ctx, id, budget);
                    let avail = (cell_w - ml - mr).max(h_pb);
                    let shrink = intr.max_content.min(avail).max(intr.min_content);
                    clamp_border_size(
                        shrink,
                        st.min_width,
                        st.max_width,
                        Some(cell_w),
                        h_pb,
                        st.box_sizing,
                    )
                } else {
                    let stretched = (cell_w - ml - mr).max(h_pb);
                    clamp_border_size(
                        stretched,
                        st.min_width,
                        st.max_width,
                        Some(cell_w),
                        h_pb,
                        st.box_sizing,
                    )
                };
                let bh =
                    measure_node_border_height_at_border_width(ctx, id, bw, containing_h, budget);
                let h_auto = resolve_dimension(st.height, containing_h).is_none();
                (bw, bh, h_auto)
            };

            PlacedGridItem {
                source,
                row,
                col,
                row_span,
                col_span,
                mt,
                mr,
                mb,
                ml,
                mt_auto,
                mr_auto,
                mb_auto,
                ml_auto,
                v_pb,
                border_w,
                border_h,
                height_is_auto,
            }
        }
    }
}
