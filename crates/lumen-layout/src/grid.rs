#![forbid(unsafe_code)]

//! CSS Grid layout (`Display::Grid`): its items, gaps, alignment, and `max_grid_tracks`
//! resource limit enforcement.

use lumen_css::{
    AlignItems, ComputedStyle, Dimension, Edges, GridTrack, GridTrackSize, JustifyContent,
    Overflow, PseudoElement,
};
use lumen_dom::{NodeId, NodeKind};

use crate::block::{
    layout_anon_text_commit_at_position, layout_box_commit_at_position,
    layout_pseudo_box_commit_at_position, measure_node_border_height_at_border_width,
    measure_node_intrinsic_widths,
};
use crate::distribution::distribute;
use crate::grid_placement;
use crate::grid_tracks::{self, length_of, Request};
use crate::inline::{
    measure_inline_run_height, measure_inline_run_intrinsic_widths, IntrinsicWidths,
};
use crate::pseudo_items as pseudo;
use crate::tree::{
    build_box_geometry, clamp_border_size, clamp_content_size, dimension_to_content,
    effective_gaps, img_has_definite_height, img_has_definite_width, is_checkbox_input,
    is_form_control_tag, is_ignored_node, is_img_tag, is_out_of_flow, is_radio_input,
    is_whitespace_only, resolve_border_widths, resolve_dimension,
    resolve_form_control_content_size, resolve_img_content_size, resolve_padding, BoxContent,
    BudgetTracker, DeferredPositioned, InternalTree, LayoutQueues, LayoutReadCtx, PaintStyle,
};

/// An item, its first row and column, and how many of each it covers.
type PlacedSource = (GridItemSource, usize, usize, usize, usize);

#[derive(Debug, Clone, Copy)]
enum GridItemSource {
    Element(NodeId),
    AnonText(NodeId),
    /// A `::before` / `::after` of the container.
    Pseudo(NodeId, PseudoElement),
}

impl GridItemSource {
    /// The item's own style; anonymous text has none.
    fn style<'a>(self, ctx: &'a LayoutReadCtx<'_>) -> Option<&'a ComputedStyle> {
        match self {
            Self::Element(id) => Some(ctx.style_of(id)),
            Self::Pseudo(owner, which) => Some(pseudo::style(ctx, owner, which)),
            Self::AnonText(_) => None,
        }
    }
}

/// A box that leaves the grid's flow: a child, or a pseudo-element of the container.
type OutOfFlow = (NodeId, Option<PseudoElement>);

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

impl PlacedGridItem {
    /// An item with no box of its own, which takes no room.
    fn empty(
        source: GridItemSource,
        row: usize,
        col: usize,
        row_span: usize,
        col_span: usize,
    ) -> Self {
        Self {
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
            border_w: 0.0,
            border_h: 0.0,
            height_is_auto: false,
        }
    }
}

#[derive(Debug, Clone)]
struct GridPlacement {
    source: GridItemSource,
    border_x: f32,
    border_y: f32,
    border_w: f32,
    border_h: f32,
    margins: (f32, f32, f32, f32),
    /// The width of the grid area, the item's containing block.
    area_w: f32,
}

#[derive(Debug)]
struct GridSolution {
    resolved_content_h: f32,
    placements: Vec<GridPlacement>,
    out_of_flow: Vec<OutOfFlow>,
}

/// Measures `(min_content, max_content)` border-box widths of a `Display::Grid` container.
pub(crate) fn measure_grid_intrinsic_widths(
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

    let (sources, _) = collect_grid_sources(ctx, node_id, budget);
    let (_, col_gap) = effective_gaps(style);
    let mut template = template_columns(style, None, sources.len(), budget.max_grid_tracks());
    template.truncate(budget.check_grid_tracks(template.len()));
    let (placed, num_cols) = place_items_on_grid(ctx, style, &sources, template.len(), budget);
    let col_defs = all_tracks(template, &style.grid_auto_columns, num_cols);
    let requests = column_requests(ctx, &placed, &col_defs, None, budget);
    let (sum_min, sum_max) = grid_tracks::content_sizes(&col_defs, &requests, col_gap);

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
    match style.width {
        Dimension::MaxContent => IntrinsicWidths {
            min_content: max_b.max(min_b),
            max_content: max_b.max(min_b),
        },
        Dimension::MinContent => IntrinsicWidths {
            min_content: min_b,
            max_content: min_b,
        },
        _ => IntrinsicWidths {
            min_content: min_b,
            max_content: max_b.max(min_b),
        },
    }
}

/// Measures the content-box height of a `Display::Grid` container at `content_w`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn measure_grid_content_height(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    style: &ComputedStyle,
    padding: Edges,
    content_w: f32,
    definite_content_h: Option<f32>,
    containing_h: Option<f32>,
    budget: &mut BudgetTracker,
) -> f32 {
    let solution = solve_grid_layout(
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

/// Lays out a CSS Grid container (`Display::Grid`), committing its box and placed
/// children into `tree` and returning `(content_w, content_h)` if allocated.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_grid_container(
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

    let solution = solve_grid_layout(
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
                placement.area_w,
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
            GridItemSource::Pseudo(owner, which) => layout_pseudo_box_commit_at_position(
                ctx,
                owner,
                which,
                placement.border_x,
                placement.border_y,
                placement.area_w,
                Some(placement.border_w),
                Some(placement.border_h),
                placement.margins,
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

    for (oof_id, oof_pseudo) in solution.out_of_flow {
        let oof_style = match oof_pseudo {
            Some(which) => pseudo::style(ctx, oof_id, which),
            None => ctx.style_of(oof_id),
        };
        let entry = DeferredPositioned {
            node_id: oof_id,
            pseudo: oof_pseudo,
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
    layout_grid_container(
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

fn collect_grid_sources(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    budget: &mut BudgetTracker,
) -> (Vec<GridItemSource>, Vec<OutOfFlow>) {
    let mut sources = Vec::new();
    let mut out_of_flow = Vec::new();
    let add_pseudo = |sources: &mut Vec<GridItemSource>,
                      out_of_flow: &mut Vec<OutOfFlow>,
                      which: PseudoElement| {
        match pseudo::placement(ctx, node_id, which) {
            Some(pseudo::Placement::Item) => sources.push(GridItemSource::Pseudo(node_id, which)),
            Some(pseudo::Placement::OutOfFlow) => out_of_flow.push((node_id, Some(which))),
            None => {}
        }
    };
    add_pseudo(&mut sources, &mut out_of_flow, PseudoElement::Before);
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
                    sources.push(GridItemSource::AnonText(child_id));
                }
            }
            NodeKind::Element(_) => {
                if is_out_of_flow(ctx.style_of(child_id)) {
                    out_of_flow.push((child_id, None));
                } else {
                    sources.push(GridItemSource::Element(child_id));
                }
            }
            NodeKind::Document | NodeKind::Comment(_) => {}
        }
    }
    add_pseudo(&mut sources, &mut out_of_flow, PseudoElement::After);
    // Items of the same order stay in the order of the document.
    sources.sort_by_key(|source| source.style(ctx).map_or(0, |style| style.order));
    (sources, out_of_flow)
}

fn place_items_on_grid(
    ctx: &LayoutReadCtx<'_>,
    style: &ComputedStyle,
    sources: &[GridItemSource],
    columns: usize,
    budget: &mut BudgetTracker,
) -> (Vec<PlacedSource>, usize) {
    let items: Vec<Option<&ComputedStyle>> =
        sources.iter().map(|source| source.style(ctx)).collect();
    let placed = grid_placement::place(style, &items, columns, budget);
    let sources = sources
        .iter()
        .zip(placed.cells)
        .map(|(source, cell)| {
            let (rows, columns) = (cell.rows.len(), cell.columns.len());
            (*source, cell.rows.start, cell.columns.start, rows, columns)
        })
        .collect();
    (sources, placed.columns)
}

/// The columns of the template, with the ones of `repeat(auto-fill, …)` as many times as they fit
/// in `content_w`, or once when it is not known.
fn template_columns(
    style: &ComputedStyle,
    content_w: Option<f32>,
    items: usize,
    max: usize,
) -> Vec<GridTrack> {
    let tracks = &style.grid_template_columns;
    let (Some(repeat), Some(content_w)) = (&style.grid_auto_repeat, content_w) else {
        return tracks.clone();
    };
    let (Some(pattern), Some(after)) = (
        tracks.get(repeat.tracks.clone()),
        tracks.get(repeat.tracks.end..),
    ) else {
        return tracks.clone();
    };
    let before = &tracks[..repeat.tracks.start];
    let (_, gap) = effective_gaps(style);
    // The sizes that decide how many times they fit.
    let width = |tracks: &[GridTrack]| -> f32 {
        let length = |size| length_of(size, Some(content_w));
        tracks
            .iter()
            .map(|track| {
                let least = length(track.least);
                length(track.most).map_or(least, |most| Some(most.max(least.unwrap_or(0.0))))
            })
            .map(|length| length.unwrap_or(0.0) + gap)
            .sum()
    };
    let room = content_w + gap - width(before) - width(after);
    let others = before.len() + after.len();
    let most = (max.saturating_sub(others) / pattern.len().max(1)).max(1);
    let mut times = ((room / width(pattern).max(1.0)) as usize).clamp(1, most);
    if repeat.fit {
        times = times.min(items.saturating_sub(others).div_ceil(pattern.len().max(1)));
    }
    let mut columns = before.to_vec();
    for _ in 0..times.max(1) {
        columns.extend_from_slice(pattern);
    }
    columns.extend_from_slice(after);
    columns
}

/// All `count` tracks of an axis: the ones of the template, then the ones items add, which are
/// the `automatic` ones in turns.
fn all_tracks(
    mut template: Vec<GridTrack>,
    automatic: &[GridTrack],
    count: usize,
) -> Vec<GridTrack> {
    let added = count.saturating_sub(template.len());
    if automatic.is_empty() {
        template.extend(std::iter::repeat_n(
            GridTrack::from(GridTrackSize::Auto),
            added,
        ));
    } else {
        template.extend(automatic.iter().copied().cycle().take(added));
    }
    template
}

/// What the items ask of the columns. Those in columns that do not depend on them ask nothing.
fn column_requests(
    ctx: &LayoutReadCtx<'_>,
    placed: &[PlacedSource],
    tracks: &[GridTrack],
    room: Option<f32>,
    budget: &mut BudgetTracker,
) -> Vec<Request> {
    placed
        .iter()
        .map(|&(source, _, start, _, span)| {
            let covered = &tracks[start..start + span];
            let flexible = |track: &GridTrack| matches!(track.most, GridTrackSize::Fr(_));
            let asks = covered
                .iter()
                .any(|track| grid_tracks::follows_content(*track, room))
                && !(span > 1 && room.is_some() && covered.iter().any(flexible));
            if !asks || !budget.try_step() {
                return Request {
                    start,
                    span,
                    ..Request::default()
                };
            }
            let widths = measure_grid_item_intrinsic(ctx, source, budget);
            Request {
                start,
                span,
                automatic: automatic_width(ctx, source).unwrap_or(widths.min_content),
                least: widths.min_content,
                most: widths.max_content,
            }
        })
        .collect()
}

/// The width, with margins, an item has at least in an `auto` column when that is not the width
/// of its content: it scrolls or has a `min-width`.
fn automatic_width(ctx: &LayoutReadCtx<'_>, source: GridItemSource) -> Option<f32> {
    let style = source.style(ctx)?;
    if resolve_dimension(style.width, None).is_some() {
        return None;
    }
    let least = match resolve_dimension(style.min_width, None) {
        Some(width) => width,
        None if style.overflow != Overflow::Visible => 0.0,
        None => return None,
    };
    let padding = resolve_padding(style, None);
    let border = resolve_border_widths(style);
    let h_pb = padding.left + padding.right + border.left + border.right;
    let margin = |side| resolve_dimension(side, None).unwrap_or(0.0);
    let width = dimension_to_content(least, h_pb, style.box_sizing) + h_pb;
    Some((width + margin(style.margin.left) + margin(style.margin.right)).max(0.0))
}

fn measure_grid_item_intrinsic(
    ctx: &LayoutReadCtx<'_>,
    src: GridItemSource,
    budget: &mut BudgetTracker,
) -> IntrinsicWidths {
    match src {
        GridItemSource::AnonText(id) => measure_inline_run_intrinsic_widths(ctx, &[id], budget),
        GridItemSource::Element(_) | GridItemSource::Pseudo(..) => {
            let Some(st) = src.style(ctx) else {
                return IntrinsicWidths::default();
            };
            let ml = resolve_dimension(st.margin.left, None).unwrap_or(0.0);
            let mr = resolve_dimension(st.margin.right, None).unwrap_or(0.0);
            let mut intr = match src {
                GridItemSource::Pseudo(owner, which) => {
                    pseudo::intrinsic(ctx, owner, which, budget)
                }
                GridItemSource::Element(id) => measure_node_intrinsic_widths(ctx, id, budget),
                GridItemSource::AnonText(_) => IntrinsicWidths::default(),
            };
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
    padding: Edges,
    content_x: f32,
    content_y: f32,
    content_w: f32,
    definite_content_h: Option<f32>,
    containing_h: Option<f32>,
    budget: &mut BudgetTracker,
) -> GridSolution {
    let border = resolve_border_widths(style);
    let v_pb = padding.top + padding.bottom + border.top + border.bottom;

    let allowed_row_defs = budget.check_grid_tracks(style.grid_template_rows.len());

    let (sources, out_of_flow) = collect_grid_sources(ctx, node_id, budget);
    let max_tracks = budget.max_grid_tracks();
    let mut template = template_columns(style, Some(content_w), sources.len(), max_tracks);
    template.truncate(budget.check_grid_tracks(template.len()));
    let (placed_raw, num_cols) = place_items_on_grid(ctx, style, &sources, template.len(), budget);
    let col_defs = all_tracks(template, &style.grid_auto_columns, num_cols);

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

    let max_occupied_row = placed_raw
        .iter()
        .map(|&(_, r, _, rs, _)| r + rs)
        .max()
        .unwrap_or(0);
    let num_rows = max_occupied_row.max(allowed_row_defs);
    let row_defs = all_tracks(
        style.grid_template_rows[..allowed_row_defs].to_vec(),
        &style.grid_auto_rows,
        num_rows,
    );

    // 1. The widths of the columns, and what `justify-content` does with the rest.
    let requests = column_requests(ctx, &placed_raw, &col_defs, Some(content_w), budget);
    let col_widths = grid_tracks::size(
        &col_defs,
        &requests,
        col_gap,
        Some(content_w),
        style.justify_content == JustifyContent::Normal,
    );
    let total_col_gaps = col_gap * (num_cols.saturating_sub(1) as f32);
    let extra_w = (content_w - col_widths.iter().sum::<f32>() - total_col_gaps).max(0.0);
    let (col_start_offset, extra_col_gap) = distribute(style.justify_content, extra_w, num_cols);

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
            length_of(row_defs[row].most, definite_content_h)
        } else {
            None
        };
        items.push(measure_placed_grid_item(
            ctx,
            style,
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

    // 3. The heights of the rows, and what `align-content` does with the rest.
    let requests: Vec<Request> = items
        .iter()
        .map(|item| {
            let height = item.border_h + item.mt + item.mb;
            Request {
                start: item.row,
                span: item.row_span,
                automatic: height,
                least: height,
                most: height,
            }
        })
        .collect();
    let stretch = style.align_content == JustifyContent::Normal;
    let heights = |room| grid_tracks::size(&row_defs, &requests, row_gap, room, stretch);
    let total_row_gaps = row_gap * (num_rows.saturating_sub(1) as f32);
    let mut row_heights = heights(definite_content_h);
    let mut natural_h = row_heights.iter().sum::<f32>() + total_row_gaps;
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
    if definite_content_h.is_none() && resolved_content_h > natural_h + 1e-3 {
        // `min-height` gives the rows space to share.
        row_heights = heights(Some(resolved_content_h));
        natural_h = row_heights.iter().sum::<f32>() + total_row_gaps;
    }
    let extra_h = (resolved_content_h - natural_h).max(0.0);
    let (row_start_offset, extra_row_gap) = distribute(style.align_content, extra_h, num_rows);

    let mut row_y = vec![row_start_offset; num_rows];
    for r in 1..num_rows {
        row_y[r] = row_y[r - 1] + row_heights[r - 1] + row_gap + extra_row_gap;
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

        let (align, justify) = item
            .source
            .style(ctx)
            .map_or((None, None), |own| (own.align_self, own.justify_self));
        let align = align.unwrap_or(style.align_items);
        let justify_dx = if item.ml_auto || item.mr_auto {
            0.0
        } else {
            match justify.unwrap_or(style.justify_items) {
                AlignItems::Stretch | AlignItems::FlexStart => 0.0,
                AlignItems::Center => h_free * 0.5,
                AlignItems::FlexEnd => h_free,
            }
        };

        let has_v_auto_margin = item.mt_auto || item.mb_auto;
        let final_border_h =
            if !has_v_auto_margin && align == AlignItems::Stretch && item.height_is_auto {
                let stretched = (cell_h - item.mt - item.mb).max(item.v_pb);
                match item.source.style(ctx) {
                    None => stretched,
                    Some(st) => clamp_border_size(
                        stretched,
                        st.min_height,
                        st.max_height,
                        Some(cell_h),
                        item.v_pb,
                        st.box_sizing,
                    ),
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
            match align {
                AlignItems::Stretch | AlignItems::FlexStart => 0.0,
                AlignItems::Center => v_free * 0.5,
                AlignItems::FlexEnd => v_free,
            }
        };

        placements.push(GridPlacement {
            source: item.source,
            border_x: content_x + cell_x + justify_dx + item.ml,
            border_y: content_y + cell_y + align_dy + item.mt,
            border_w: item.border_w,
            border_h: final_border_h,
            margins: (item.mt, item.mr, item.mb, item.ml),
            area_w: cell_w,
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
    container: &ComputedStyle,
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
        GridItemSource::Element(_) | GridItemSource::Pseudo(..) => {
            let Some(st) = source.style(ctx) else {
                return PlacedGridItem::empty(source, row, col, row_span, col_span);
            };
            let element = match source {
                GridItemSource::Element(id) => Some(id),
                _ => None,
            };
            let padding = resolve_padding(st, Some(cell_w));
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

            let (border_w, border_h, height_is_auto) = if let Some(id) =
                element.filter(|&id| is_img_tag(ctx.doc, id))
            {
                let (cw, ch) =
                    resolve_img_content_size(ctx, id, st, Some(cell_w), containing_h, h_pb, v_pb);
                let bw = cw + h_pb;
                let bh = ch + v_pb;
                let h_auto = !img_has_definite_height(ctx.doc, id, st, containing_h);
                let _ = img_has_definite_width(ctx.doc, id, st, Some(cell_w));
                (bw, bh, h_auto)
            } else if let Some(id) = element.filter(|&id| is_form_control_tag(ctx.doc, id)) {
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
                } else if ml_auto
                    || mr_auto
                    || st.justify_self.unwrap_or(container.justify_items) != AlignItems::Stretch
                {
                    let intr = match source {
                        GridItemSource::Pseudo(owner, which) => {
                            pseudo::intrinsic(ctx, owner, which, budget)
                        }
                        _ => element.map_or_else(IntrinsicWidths::default, |id| {
                            measure_node_intrinsic_widths(ctx, id, budget)
                        }),
                    };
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
                let bh = match (source, element) {
                    (GridItemSource::Pseudo(owner, which), _) => {
                        pseudo::height_at(ctx, owner, which, bw, cell_w, budget)
                    }
                    (_, Some(id)) => measure_node_border_height_at_border_width(
                        ctx,
                        id,
                        bw,
                        Some(cell_w),
                        containing_h,
                        budget,
                    ),
                    _ => v_pb,
                };
                // `align-self: normal` places a box with an aspect ratio at the
                // start instead of stretching it, so the ratio keeps its height.
                let h_auto = resolve_dimension(st.height, containing_h).is_none()
                    && st.aspect_ratio.preferred().is_none();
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
