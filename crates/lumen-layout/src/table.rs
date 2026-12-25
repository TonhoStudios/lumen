#![forbid(unsafe_code)]

//! HTML Table layout (`Display::Table`, `Display::TableRow`, `Display::TableCell`):
//! row & row-group (`<thead>`/`<tbody>`/`<tfoot>`) gathering, implicit row wrapping,
//! `colspan` distribution, uniform column sizing, row height synchronization, and
//! shrink-to-fit / explicit width resolution.

use lumen_css::{ComputedStyle, Dimension, Display, Edges};
use lumen_dom::{NodeId, NodeKind};

use crate::block::{
    layout_box_commit_at_position, measure_node_border_height_at_border_width,
    measure_node_intrinsic_widths,
};
use crate::inline::IntrinsicWidths;
use crate::tree::{
    build_box_geometry, clamp_border_size, clamp_content_size, dimension_to_content,
    distribute_block_h_margins, is_ignored_node, is_out_of_flow, is_whitespace_only,
    parse_colspan_attr, resolve_border_widths, resolve_dimension, resolve_margins_zero_auto,
    resolve_padding, sanitize_non_neg, BoxContent, BudgetTracker, DeferredPositioned, InternalTree,
    LayoutQueues, LayoutReadCtx, PaintStyle,
};

#[derive(Debug, Clone)]
struct TableCellEntry {
    node_id: NodeId,
    col_start: usize,
    col_span: usize,
}

#[derive(Debug, Clone)]
struct TableRowEntry {
    node_id: Option<NodeId>,
    cells: Vec<TableCellEntry>,
}

#[derive(Debug)]
struct TablePlan {
    rows: Vec<TableRowEntry>,
    num_cols: usize,
    out_of_flow: Vec<NodeId>,
}

#[derive(Debug)]
struct TableSolution {
    col_widths: Vec<f32>,
    row_heights: Vec<f32>,
    rows: Vec<TableRowEntry>,
    resolved_content_h: f32,
    out_of_flow: Vec<NodeId>,
}

fn is_tag(ctx: &LayoutReadCtx<'_>, node_id: NodeId, expected: &str) -> bool {
    ctx.doc
        .tag_name(node_id)
        .is_some_and(|t| t.eq_ignore_ascii_case(expected))
}

fn is_table_row_node(ctx: &LayoutReadCtx<'_>, node_id: NodeId) -> bool {
    let st = ctx.style_of(node_id);
    st.display == Display::TableRow || (st.display == Display::Inline && is_tag(ctx, node_id, "tr"))
}

fn is_table_cell_node(ctx: &LayoutReadCtx<'_>, node_id: NodeId) -> bool {
    let st = ctx.style_of(node_id);
    st.display == Display::TableCell
        || (st.display == Display::Inline
            && (is_tag(ctx, node_id, "td") || is_tag(ctx, node_id, "th")))
}

fn is_row_group_node(ctx: &LayoutReadCtx<'_>, node_id: NodeId) -> bool {
    let st = ctx.style_of(node_id);
    st.display != Display::None
        && (is_tag(ctx, node_id, "thead")
            || is_tag(ctx, node_id, "tbody")
            || is_tag(ctx, node_id, "tfoot"))
}

fn gather_table_plan(
    ctx: &LayoutReadCtx<'_>,
    table_id: NodeId,
    budget: &mut BudgetTracker,
) -> TablePlan {
    let max_cols_cap = budget.max_grid_tracks().clamp(1, 256);
    let mut thead_rows: Vec<(Option<NodeId>, Vec<NodeId>)> = Vec::new();
    let mut body_rows: Vec<(Option<NodeId>, Vec<NodeId>)> = Vec::new();
    let mut tfoot_rows: Vec<(Option<NodeId>, Vec<NodeId>)> = Vec::new();
    let mut out_of_flow: Vec<NodeId> = Vec::new();
    let mut implicit_cells: Vec<NodeId> = Vec::new();

    for child_id in ctx.children(table_id) {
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
                if is_whitespace_only(t) {
                    continue;
                }
            }
            NodeKind::Element(_) => {
                if is_out_of_flow(ctx.style_of(child_id)) {
                    out_of_flow.push(child_id);
                    continue;
                }
                if is_table_row_node(ctx, child_id) {
                    flush_implicit_cells(&mut implicit_cells, &mut body_rows);
                    let cells = collect_row_cells(ctx, child_id, &mut out_of_flow, budget);
                    body_rows.push((Some(child_id), cells));
                } else if is_row_group_node(ctx, child_id) {
                    flush_implicit_cells(&mut implicit_cells, &mut body_rows);
                    let target = if is_tag(ctx, child_id, "thead") {
                        &mut thead_rows
                    } else if is_tag(ctx, child_id, "tfoot") {
                        &mut tfoot_rows
                    } else {
                        &mut body_rows
                    };
                    collect_group_rows(ctx, child_id, target, &mut out_of_flow, budget);
                } else if is_table_cell_node(ctx, child_id) {
                    implicit_cells.push(child_id);
                } else {
                    // Graceful fallback: wrap stray non-row element in an implicit row.
                    implicit_cells.push(child_id);
                }
            }
            NodeKind::Document | NodeKind::Comment(_) => {}
        }
    }
    flush_implicit_cells(&mut implicit_cells, &mut body_rows);

    let mut raw_rows = Vec::with_capacity(thead_rows.len() + body_rows.len() + tfoot_rows.len());
    raw_rows.extend(thead_rows);
    raw_rows.extend(body_rows);
    raw_rows.extend(tfoot_rows);

    let mut rows = Vec::with_capacity(raw_rows.len());
    let mut num_cols = 0usize;

    for (row_node_id, cell_ids) in raw_rows {
        let mut cells = Vec::with_capacity(cell_ids.len());
        let mut col_cursor = 0usize;
        for cell_id in cell_ids {
            if col_cursor >= max_cols_cap {
                break;
            }
            let span =
                parse_colspan_attr(ctx.doc, cell_id, max_cols_cap).min(max_cols_cap - col_cursor);
            cells.push(TableCellEntry {
                node_id: cell_id,
                col_start: col_cursor,
                col_span: span,
            });
            col_cursor += span;
        }
        num_cols = num_cols.max(col_cursor);
        rows.push(TableRowEntry {
            node_id: row_node_id,
            cells,
        });
    }

    TablePlan {
        rows,
        num_cols,
        out_of_flow,
    }
}

fn flush_implicit_cells(
    implicit_cells: &mut Vec<NodeId>,
    target: &mut Vec<(Option<NodeId>, Vec<NodeId>)>,
) {
    if !implicit_cells.is_empty() {
        target.push((None, std::mem::take(implicit_cells)));
    }
}

fn collect_group_rows(
    ctx: &LayoutReadCtx<'_>,
    group_id: NodeId,
    target: &mut Vec<(Option<NodeId>, Vec<NodeId>)>,
    out_of_flow: &mut Vec<NodeId>,
    budget: &mut BudgetTracker,
) {
    let mut implicit_cells = Vec::new();
    for child_id in ctx.children(group_id) {
        if !budget.try_step() {
            break;
        }
        if is_ignored_node(ctx, child_id) {
            continue;
        }
        let Some(node) = ctx.doc.node(child_id) else {
            continue;
        };
        if !matches!(node.kind, NodeKind::Element(_)) {
            continue;
        }
        if is_out_of_flow(ctx.style_of(child_id)) {
            out_of_flow.push(child_id);
            continue;
        }
        if is_table_row_node(ctx, child_id) {
            flush_implicit_cells(&mut implicit_cells, target);
            let cells = collect_row_cells(ctx, child_id, out_of_flow, budget);
            target.push((Some(child_id), cells));
        } else if is_table_cell_node(ctx, child_id) {
            implicit_cells.push(child_id);
        }
    }
    flush_implicit_cells(&mut implicit_cells, target);
}

fn collect_row_cells(
    ctx: &LayoutReadCtx<'_>,
    row_id: NodeId,
    out_of_flow: &mut Vec<NodeId>,
    budget: &mut BudgetTracker,
) -> Vec<NodeId> {
    let mut cells = Vec::new();
    for child_id in ctx.children(row_id) {
        if !budget.try_step() {
            break;
        }
        if is_ignored_node(ctx, child_id) {
            continue;
        }
        let Some(node) = ctx.doc.node(child_id) else {
            continue;
        };
        if !matches!(node.kind, NodeKind::Element(_)) {
            continue;
        }
        if is_out_of_flow(ctx.style_of(child_id)) {
            out_of_flow.push(child_id);
            continue;
        }
        cells.push(child_id);
    }
    cells
}

struct ColumnIntrinsicBounds {
    col_min: Vec<f32>,
    col_max: Vec<f32>,
    col_explicit: Vec<bool>,
    col_single: Vec<bool>,
}

fn compute_column_intrinsic_bounds(
    ctx: &LayoutReadCtx<'_>,
    plan: &TablePlan,
    table_content_w_for_percent: Option<f32>,
    budget: &mut BudgetTracker,
) -> ColumnIntrinsicBounds {
    let num_cols = plan.num_cols;
    let mut col_min = vec![0.0_f32; num_cols];
    let mut col_max = vec![0.0_f32; num_cols];
    let mut col_explicit = vec![false; num_cols];
    let mut col_single = vec![false; num_cols];

    if num_cols == 0 {
        return ColumnIntrinsicBounds {
            col_min,
            col_max,
            col_explicit,
            col_single,
        };
    }

    let mut spanned_cells: Vec<(usize, usize, f32, f32)> = Vec::new();

    for row in &plan.rows {
        for cell in &row.cells {
            if !budget.try_step() {
                break;
            }
            let st = ctx.style_of(cell.node_id);
            let intr = measure_node_intrinsic_widths(ctx, cell.node_id, budget);
            let explicit_w = match st.width {
                Dimension::Px(px) => {
                    let padding = resolve_padding(st, None);
                    let border = resolve_border_widths(st);
                    let h_pb = padding.left + padding.right + border.left + border.right;
                    let cw = dimension_to_content(px, h_pb, st.box_sizing);
                    Some(clamp_border_size(
                        cw + h_pb,
                        st.min_width,
                        st.max_width,
                        table_content_w_for_percent,
                        h_pb,
                        st.box_sizing,
                    ))
                }
                width
                @ (Dimension::Percent(_) | Dimension::Calc { .. } | Dimension::Bounded(_)) => {
                    table_content_w_for_percent.map(|tw| {
                        let padding = resolve_padding(st, None);
                        let border = resolve_border_widths(st);
                        let h_pb = padding.left + padding.right + border.left + border.right;
                        let raw = resolve_dimension(width, Some(tw)).unwrap_or(0.0);
                        let cw = dimension_to_content(raw, h_pb, st.box_sizing);
                        clamp_border_size(
                            cw + h_pb,
                            st.min_width,
                            st.max_width,
                            Some(tw),
                            h_pb,
                            st.box_sizing,
                        )
                    })
                }
                Dimension::MinContent => Some(intr.min_content),
                Dimension::MaxContent => Some(intr.max_content),
                Dimension::Auto | Dimension::FitContent => None,
            };

            let cell_min = explicit_w.unwrap_or(intr.min_content).max(intr.min_content);
            let cell_max = explicit_w.unwrap_or(intr.max_content).max(cell_min);

            if cell.col_span == 1 {
                let c = cell.col_start;
                col_single[c] = true;
                col_min[c] = col_min[c].max(cell_min);
                col_max[c] = col_max[c].max(cell_max);
                if explicit_w.is_some() {
                    col_explicit[c] = true;
                }
            } else {
                spanned_cells.push((cell.col_start, cell.col_span, cell_min, cell_max));
            }
        }
    }

    for (c_start, span, cell_min, cell_max) in spanned_cells {
        let c_end = (c_start + span).min(num_cols);
        let actual_span = c_end.saturating_sub(c_start);
        if actual_span == 0 {
            continue;
        }
        let target_cols: Vec<usize> = if (c_start..c_end).any(|c| col_single[c]) {
            (c_start..c_end).filter(|&c| col_single[c]).collect()
        } else {
            (c_start..c_end).collect()
        };
        let cur_min: f32 = col_min[c_start..c_end].iter().sum();
        if cell_min > cur_min {
            let add = (cell_min - cur_min) / target_cols.len() as f32;
            for &c in &target_cols {
                col_min[c] += add;
            }
        }
        let cur_max: f32 = col_max[c_start..c_end].iter().sum();
        if cell_max > cur_max {
            let add = (cell_max - cur_max) / target_cols.len() as f32;
            for &c in &target_cols {
                col_max[c] += add;
            }
        }
    }

    for c in 0..num_cols {
        col_max[c] = col_max[c].max(col_min[c]);
    }

    ColumnIntrinsicBounds {
        col_min,
        col_max,
        col_explicit,
        col_single,
    }
}

/// Measures `(min_content, max_content)` border-box widths of a `Display::Table`.
pub(crate) fn measure_table_intrinsic_widths(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    style: &ComputedStyle,
    budget: &mut BudgetTracker,
) -> IntrinsicWidths {
    let padding = resolve_padding(style, None);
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

    let plan = gather_table_plan(ctx, node_id, budget);
    let bounds = compute_column_intrinsic_bounds(ctx, &plan, None, budget);
    let sum_min: f32 = bounds.col_min.iter().sum();
    let sum_max: f32 = bounds.col_max.iter().sum();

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

/// Resolves block-level width & horizontal margins for `Display::Table` (shrink-to-fit
/// when `width: Auto`, explicit when `Px` / `Percent`).
#[must_use]
pub(crate) fn resolve_table_width_and_h_margins(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    style: &ComputedStyle,
    avail_width: f32,
    h_pad_border: f32,
    budget: &mut BudgetTracker,
) -> (f32, f32, f32) {
    if let Some(w_val) = resolve_dimension(style.width, Some(avail_width)) {
        let raw_cw = dimension_to_content(w_val, h_pad_border, style.box_sizing);
        let cw = clamp_content_size(
            raw_cw,
            style.min_width,
            style.max_width,
            Some(avail_width),
            h_pad_border,
            style.box_sizing,
        );
        return distribute_block_h_margins(style, avail_width, cw, h_pad_border, true);
    }

    let intr = measure_table_intrinsic_widths(ctx, node_id, style, budget);
    let margins = resolve_margins_zero_auto(style, avail_width);
    let avail_border = (avail_width - margins.1 - margins.3).max(h_pad_border);
    let shrink_border = intr.max_content.min(avail_border).max(intr.min_content);
    let clamped_border = clamp_border_size(
        shrink_border,
        style.min_width,
        style.max_width,
        Some(avail_width),
        h_pad_border,
        style.box_sizing,
    );
    let content_w = (clamped_border - h_pad_border).max(0.0);
    distribute_block_h_margins(style, avail_width, content_w, h_pad_border, true)
}

/// Measures content-box height of a `Display::Table` at `content_w`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn measure_table_content_height(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    style: &ComputedStyle,
    padding: Edges,
    content_w: f32,
    definite_content_h: Option<f32>,
    containing_h: Option<f32>,
    budget: &mut BudgetTracker,
) -> f32 {
    let solution = solve_table_layout(
        ctx,
        node_id,
        style,
        padding,
        content_w,
        definite_content_h,
        containing_h,
        budget,
    );
    solution.resolved_content_h
}

/// Lays out an HTML Table container (`Display::Table`), committing row and cell boxes
/// into `tree` and returning `(box_idx, content_w, content_h)` if allocated.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_table_container(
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
) -> Option<(usize, f32, f32)> {
    let border = resolve_border_widths(style);
    let content_x = border_x + border.left + padding.left;
    let content_y = border_y + border.top + padding.top;

    let solution = solve_table_layout(
        ctx,
        node_id,
        style,
        padding,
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
    let table_box_idx = tree.alloc_box(Some(node_id), geom, paint, budget)?;

    let mut col_x = vec![0.0_f32; solution.col_widths.len()];
    for c in 1..solution.col_widths.len() {
        col_x[c] = col_x[c - 1] + solution.col_widths[c - 1];
    }

    let mut table_children = Vec::with_capacity(solution.rows.len());
    let mut table_contents = Vec::with_capacity(solution.rows.len());
    let mut cur_y = content_y;

    for (row_idx, row) in solution.rows.iter().enumerate() {
        if budget.is_exhausted() {
            break;
        }
        let row_h = solution.row_heights.get(row_idx).copied().unwrap_or(0.0);

        let row_box_opt = if let Some(row_node_id) = row.node_id {
            let row_style = ctx.style_of(row_node_id);
            let row_pad = resolve_padding(row_style, Some(content_w));
            let row_brd = resolve_border_widths(row_style);
            let row_cw =
                (content_w - row_pad.left - row_pad.right - row_brd.left - row_brd.right).max(0.0);
            let row_ch =
                (row_h - row_pad.top - row_pad.bottom - row_brd.top - row_brd.bottom).max(0.0);
            let row_geom = build_box_geometry(
                content_x + row_brd.left + row_pad.left,
                cur_y + row_brd.top + row_pad.top,
                row_cw,
                row_ch,
                row_pad,
                row_brd,
                (0.0, 0.0, 0.0, 0.0),
            );
            let row_paint = PaintStyle::from_node_with_ctx(
                ctx,
                row_node_id,
                false,
                false,
                row_style,
                (0.0, 0.0, 0.0, 0.0),
                false,
                budget,
            );
            tree.alloc_box(Some(row_node_id), row_geom, row_paint, budget)
        } else {
            None
        };

        let mut row_children = Vec::with_capacity(row.cells.len());
        let mut row_contents = Vec::with_capacity(row.cells.len());

        for cell in &row.cells {
            if budget.is_exhausted() {
                break;
            }
            let c_end = (cell.col_start + cell.col_span).min(solution.col_widths.len());
            if cell.col_start >= c_end {
                continue;
            }
            let cell_x = content_x + col_x[cell.col_start];
            let cell_w: f32 = solution.col_widths[cell.col_start..c_end].iter().sum();

            if let Some(cell_box_idx) = layout_box_commit_at_position(
                ctx,
                cell.node_id,
                cell_x,
                cur_y,
                content_w,
                Some(row_h),
                Some(cell_w),
                Some(row_h),
                (0.0, 0.0, 0.0, 0.0),
                false,
                tree,
                queues,
                budget,
                None,
            ) {
                if row_box_opt.is_some() {
                    row_children.push(cell_box_idx);
                    row_contents.push(BoxContent::ChildBox(cell_box_idx));
                } else {
                    table_children.push(cell_box_idx);
                    table_contents.push(BoxContent::ChildBox(cell_box_idx));
                }
            }
        }

        if let Some(row_box_idx) = row_box_opt {
            tree.boxes[row_box_idx].children = row_children;
            tree.internal[row_box_idx].contents = row_contents;
            table_children.push(row_box_idx);
            table_contents.push(BoxContent::ChildBox(row_box_idx));
        }

        cur_y += row_h;
    }

    for oof_id in solution.out_of_flow {
        let oof_style = ctx.style_of(oof_id);
        let entry = DeferredPositioned {
            node_id: oof_id,
            pseudo: None,
            static_x: content_x,
            static_y: content_y,
        };
        if oof_style.position == lumen_css::Position::Fixed {
            queues.fixed_queue.push(entry);
        } else {
            queues.abs_queue.push(entry);
        }
    }

    tree.boxes[table_box_idx].children = table_children;
    tree.internal[table_box_idx].contents = table_contents;
    Some((table_box_idx, content_w, solution.resolved_content_h))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_table_commit(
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
    layout_table_container(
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
        containing_h,
        margins,
        tree,
        queues,
        budget,
    )
    .map(|(box_idx, _, _)| box_idx)
}

#[allow(clippy::too_many_arguments)]
fn solve_table_layout(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    style: &ComputedStyle,
    padding: Edges,
    content_w: f32,
    definite_content_h: Option<f32>,
    containing_h: Option<f32>,
    budget: &mut BudgetTracker,
) -> TableSolution {
    let border = resolve_border_widths(style);
    let v_pb = padding.top + padding.bottom + border.top + border.bottom;

    let plan = gather_table_plan(ctx, node_id, budget);
    if plan.num_cols == 0 || plan.rows.is_empty() {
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
        return TableSolution {
            col_widths: Vec::new(),
            row_heights: vec![0.0; plan.rows.len()],
            rows: plan.rows,
            resolved_content_h: resolved_h,
            out_of_flow: plan.out_of_flow,
        };
    }

    let bounds = compute_column_intrinsic_bounds(ctx, &plan, Some(content_w), budget);
    let col_widths = distribute_table_column_widths(&bounds, content_w);

    let mut row_heights = Vec::with_capacity(plan.rows.len());
    for row in &plan.rows {
        if !budget.try_step() {
            row_heights.push(0.0);
            continue;
        }
        let mut row_h = 0.0_f32;
        if let Some(row_id) = row.node_id {
            let row_st = ctx.style_of(row_id);
            if let Some(h_val) = resolve_dimension(row_st.height, definite_content_h) {
                row_h = row_h.max(sanitize_non_neg(h_val));
            }
        }
        for cell in &row.cells {
            let c_end = (cell.col_start + cell.col_span).min(col_widths.len());
            if cell.col_start >= c_end {
                continue;
            }
            let cell_w: f32 = col_widths[cell.col_start..c_end].iter().sum();
            let cell_h = measure_node_border_height_at_border_width(
                ctx,
                cell.node_id,
                cell_w,
                None,
                None,
                budget,
            );
            row_h = row_h.max(cell_h);
        }
        row_heights.push(row_h);
    }

    let natural_h: f32 = row_heights.iter().sum();
    if let Some(ch) = definite_content_h {
        if ch > natural_h && !row_heights.is_empty() {
            let extra = (ch - natural_h) / row_heights.len() as f32;
            for h in &mut row_heights {
                *h += extra;
            }
        }
    }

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

    TableSolution {
        col_widths,
        row_heights,
        rows: plan.rows,
        resolved_content_h,
        out_of_flow: plan.out_of_flow,
    }
}

fn distribute_table_column_widths(bounds: &ColumnIntrinsicBounds, table_w: f32) -> Vec<f32> {
    let col_min = &bounds.col_min;
    let col_max = &bounds.col_max;
    let col_explicit = &bounds.col_explicit;
    let col_single = &bounds.col_single;
    let n = col_min.len();
    if n == 0 {
        return Vec::new();
    }
    let sum_min: f32 = col_min.iter().sum();
    let sum_max: f32 = col_max.iter().sum();
    let target_w = table_w.max(0.0);

    if target_w >= sum_max {
        let extra = target_w - sum_max;
        let mut out = col_max.to_vec();
        if extra > 1e-5 {
            let active_cols: Vec<usize> = if (0..n).any(|c| col_single[c] || col_max[c] > 0.0) {
                (0..n)
                    .filter(|&c| col_single[c] || col_max[c] > 0.0)
                    .collect()
            } else {
                (0..n).collect()
            };
            let flex_indices: Vec<usize> = active_cols
                .iter()
                .copied()
                .filter(|&c| !col_explicit[c])
                .collect();
            let targets = if flex_indices.is_empty() {
                active_cols
            } else {
                flex_indices
            };
            let weight_sum: f32 = targets.iter().map(|&c| col_max[c]).sum();
            if weight_sum > 0.0 {
                for &c in &targets {
                    out[c] += extra * (col_max[c] / weight_sum);
                }
            } else {
                let share = extra / targets.len() as f32;
                for &c in &targets {
                    out[c] += share;
                }
            }
        }
        return out;
    }

    if target_w > sum_min && sum_max > sum_min {
        let ratio = (target_w - sum_min) / (sum_max - sum_min);
        return (0..n)
            .map(|c| col_min[c] + (col_max[c] - col_min[c]) * ratio)
            .collect();
    }

    if sum_min > 0.0 && target_w < sum_min {
        let scale = target_w / sum_min;
        return col_min.iter().map(|&m| m * scale).collect();
    }

    col_min.to_vec()
}
