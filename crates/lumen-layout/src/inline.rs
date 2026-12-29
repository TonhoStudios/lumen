#![forbid(unsafe_code)]

//! Inline Formatting Context (IFC): whitespace normalization, line wrapping,
//! horizontal alignment, inline spans, inline-blocks, and baseline positioning.

use lumen_css::{ComputedStyle, Display, Edges, Position, PseudoElement, TextAlign, TextIndent};

mod ellipsis;
mod layers;
mod spacing;
mod vertical;
mod wrapping;
use lumen_display::{BorderRadii, BorderWidths, Color, Rect};
use lumen_dom::{NodeId, NodeKind};
use lumen_font::Font;
pub(crate) use spacing::Spacing;
pub(crate) use wrapping::units;

use crate::block::{
    active_pseudo_style, commit_positioned_box_only, layout_box_commit_at_position,
    layout_pseudo_box_commit_at_position, measure_box_for_inline_block,
    measure_node_intrinsic_widths, measure_pseudo_inline_block,
};
use crate::tree::{
    build_box_geometry, is_br_tag, is_button_tag, is_form_control_tag, is_ignored_node, is_img_tag,
    is_out_of_flow, resolve_border_radii, resolve_border_widths, resolve_dimension,
    resolve_margins_zero_auto, resolve_padding, resolve_relative_offset, sanitize_non_neg,
    to_display_color, BudgetTracker, DeferredPositioned, InlineLine, InternalTree, LayoutQueues,
    LayoutReadCtx, LineCommand, PaintStyle,
};

#[derive(Debug, Clone, Copy)]
pub(crate) enum InlineNode {
    Dom(NodeId),
    Pseudo(NodeId, PseudoElement),
    PseudoText(NodeId, PseudoElement),
    Marker(NodeId),
}

#[derive(Debug, Clone, Copy)]
enum SpanOwner {
    Dom(NodeId),
    Pseudo(NodeId, PseudoElement),
}

/// Intrinsic width bounds of an inline run or node.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct IntrinsicWidths {
    pub min_content: f32,
    pub max_content: f32,
}

#[derive(Debug, Clone)]
struct SpanInfo {
    owner: SpanOwner,
    parent_span: Option<usize>,
    layer: Option<usize>,
    owns_layer: bool,
    padding: Edges,
    border: Edges,
    margin_left: f32,
    margin_right: f32,
    radii: BorderRadii,
    radii_percent: BorderRadii,
    decorations: [Option<lumen_css::TextDecoration>; 3],
    bg_color: Color,
    border_colors: [Color; 4],
    opacity: f32,
    visible: bool,
    is_visible_chrome: bool,
    is_positioned: bool,
    rel_dx: f32,
    rel_dy: f32,
    alignment_dy: f32,
    children_boxes: Vec<usize>,
    content_union: Option<Rect>,
    deferred_abs: Vec<DeferredPositioned>,
}

impl SpanInfo {
    fn left_chrome(&self) -> f32 {
        self.margin_left + self.border.left + self.padding.left
    }

    fn right_chrome(&self) -> f32 {
        self.padding.right + self.border.right + self.margin_right
    }
}

#[derive(Debug, Clone)]
enum InlineAtomKind {
    Word {
        spacing: Spacing,
        wrap: wrapping::Policy,
        text: String,
        width: f32,
        font_size: f32,
        line_height: f32,
        color: Color,
        font: Font,
    },
    Space {
        spacing: Spacing,
        count: usize,
        width: f32,
        font_size: f32,
        line_height: f32,
        color: Color,
        font: Font,
    },
    SpanEdge {
        span_idx: usize,
        width: f32,
        is_start: bool,
        line_height: f32,
    },
    MarkerImage {
        node: NodeId,
        width: f32,
        line_height: f32,
    },
    InlineBlock {
        node_id: NodeId,
        outer_width: f32,
        outer_height: f32,
        border_width: f32,
        border_height: f32,
    },
    PseudoInlineBlock {
        owner: NodeId,
        pseudo: PseudoElement,
        outer_width: f32,
        outer_height: f32,
        border_width: f32,
        border_height: f32,
    },
    HardBreak {
        line_height: f32,
    },
    OutOfFlow {
        /// Set when the positioned box is this pseudo-element of `node_id`.
        pseudo: Option<PseudoElement>,
        node_id: NodeId,
    },
}

#[derive(Debug, Clone)]
struct InlineAtom {
    kind: InlineAtomKind,
    span_stack: Vec<usize>,
    /// Set on inline-level boxes under `white-space: nowrap`/`pre`: no wrap opportunity
    /// around them.
    nowrap: bool,
}

impl InlineAtom {
    fn width(&self) -> f32 {
        match &self.kind {
            InlineAtomKind::Word { width, .. }
            | InlineAtomKind::Space { width, .. }
            | InlineAtomKind::MarkerImage { width, .. }
            | InlineAtomKind::SpanEdge { width, .. } => *width,
            InlineAtomKind::InlineBlock { outer_width, .. }
            | InlineAtomKind::PseudoInlineBlock { outer_width, .. } => *outer_width,
            InlineAtomKind::HardBreak { .. } | InlineAtomKind::OutOfFlow { .. } => 0.0,
        }
    }

    fn line_height(&self) -> f32 {
        match &self.kind {
            InlineAtomKind::Word { line_height, .. }
            | InlineAtomKind::Space { line_height, .. }
            | InlineAtomKind::SpanEdge { line_height, .. }
            | InlineAtomKind::MarkerImage { line_height, .. }
            | InlineAtomKind::HardBreak { line_height } => *line_height,
            InlineAtomKind::InlineBlock { outer_height, .. }
            | InlineAtomKind::PseudoInlineBlock { outer_height, .. } => *outer_height,
            InlineAtomKind::OutOfFlow { .. } => 0.0,
        }
    }

    fn is_space(&self) -> bool {
        matches!(self.kind, InlineAtomKind::Space { .. })
    }

    fn is_hard_break(&self) -> bool {
        matches!(self.kind, InlineAtomKind::HardBreak { .. })
    }

    fn is_inline_block(&self) -> bool {
        matches!(
            self.kind,
            InlineAtomKind::MarkerImage { .. }
                | InlineAtomKind::InlineBlock { .. }
                | InlineAtomKind::PseudoInlineBlock { .. }
        )
    }

    fn is_out_of_flow_atom(&self) -> bool {
        matches!(self.kind, InlineAtomKind::OutOfFlow { .. })
    }
}

#[derive(Debug, Clone)]
struct PositionedLine {
    items: Vec<PositionedItem>,
    line_width: f32,
    line_height: f32,
    band: LineBand,
    /// Whether the lines after this one were clamped away.
    clamped: bool,
}

#[derive(Debug, Clone)]
struct PositionedItem {
    x_rel: f32,
    atom: InlineAtom,
}

#[derive(Debug, Clone)]
enum WrapChunk {
    Space(InlineAtom),
    HardBreak(InlineAtom),
    InlineBlock(InlineAtom),
    OutOfFlow(InlineAtom),
    Cluster(Vec<InlineAtom>),
}

/// Measures the `(min_content, max_content)` intrinsic widths of an inline slice.
pub(crate) fn measure_inline_run_intrinsic_widths(
    ctx: &LayoutReadCtx<'_>,
    nodes: &[NodeId],
    budget: &mut BudgetTracker,
) -> IntrinsicWidths {
    let wrapped: Vec<InlineNode> = nodes.iter().copied().map(InlineNode::Dom).collect();
    let indent = nodes.first().map_or_else(RunIndent::default, |id| {
        ctx.style_of(*id).text_indent.into()
    });
    measure_inline_nodes_intrinsic_widths(ctx, &wrapped, indent, budget)
}

/// Measures the `(min_content, max_content)` intrinsic widths of an inline node slice.
pub(crate) fn measure_inline_nodes_intrinsic_widths(
    ctx: &LayoutReadCtx<'_>,
    nodes: &[InlineNode],
    indent: RunIndent,
    budget: &mut BudgetTracker,
) -> IntrinsicWidths {
    let mut collector = InlineCollector::new(ctx, 0.0, false, budget);
    collector.collect_nodes(nodes);
    let atoms = std::mem::take(&mut collector.atoms);

    // Boxes were measured with their widest content; on lines as narrow as can be they shrink.
    let mut least_width = |atom: &InlineAtom| match atom.kind {
        InlineAtomKind::InlineBlock {
            node_id,
            outer_width,
            border_width,
            ..
        } => {
            let least = measure_node_intrinsic_widths(ctx, node_id, budget).min_content;
            (outer_width - border_width + least).clamp(0.0, outer_width)
        }
        _ => wrapping::min_width(atom),
    };

    let chunks = build_wrap_chunks(&atoms);
    let mut max_w = 0.0_f32;
    let mut min_w = 0.0_f32;
    // Percentages contribute zero while the containing width is indefinite.
    let offsets = indent.resolve(0.0);
    let mut first_indent = offsets.first;
    let mut cur_line_w = 0.0_f32;
    let mut pending_space_w = 0.0_f32;
    let mut line_started = false;

    for chunk in chunks {
        match chunk {
            WrapChunk::HardBreak(_) => {
                first_indent = offsets.forced;
                max_w = max_w.max(cur_line_w);
                cur_line_w = 0.0;
                pending_space_w = 0.0;
                line_started = false;
            }
            WrapChunk::Space(atom) => {
                if line_started {
                    pending_space_w = atom.width();
                }
            }
            WrapChunk::InlineBlock(atom) => {
                let w = atom.width();
                min_w = min_w.max(first_indent + least_width(&atom));
                if line_started {
                    cur_line_w += pending_space_w + w;
                } else {
                    cur_line_w = first_indent + w;
                    first_indent = offsets.wrapped;
                    line_started = true;
                }
                pending_space_w = 0.0;
            }
            WrapChunk::OutOfFlow(_) => {}
            WrapChunk::Cluster(atoms) => {
                let w: f32 = atoms.iter().map(InlineAtom::width).sum();
                min_w = min_w.max(first_indent + atoms.iter().map(&mut least_width).sum::<f32>());
                if line_started {
                    cur_line_w += pending_space_w + w;
                } else {
                    cur_line_w = first_indent + w;
                    first_indent = offsets.wrapped;
                    line_started = true;
                }
                pending_space_w = 0.0;
            }
        }
    }
    max_w = max_w.max(cur_line_w);

    IntrinsicWidths {
        min_content: min_w,
        max_content: max_w.max(min_w),
    }
}

/// A trailing float can share the first line only if no preceding content
/// would have to move to another line to make room for it.
pub(crate) fn fits_beside_float(
    ctx: &LayoutReadCtx<'_>,
    nodes: &[InlineNode],
    indent: RunIndent,
    width: f32,
    available: f32,
    budget: &mut BudgetTracker,
) -> bool {
    let mut collector = InlineCollector::new(ctx, width, true, budget);
    collector.collect_nodes(nodes);
    let mut used = indent.resolve(width).first;
    for atom in &collector.atoms {
        if atom.is_hard_break() {
            return false;
        }
        used += atom.width();
    }
    !budget.is_exhausted() && used <= available + 1e-3
}

/// Usable span of a line, in coordinates of the formatting context.
#[derive(Debug, Clone, Copy)]
struct LineBand {
    x: f32,
    y: f32,
    width: f32,
}

impl LineBand {
    fn beside_floats(
        self,
        floats: Option<&crate::block::FloatBandTracker>,
        budget: &mut BudgetTracker,
    ) -> Self {
        let Some(floats) = floats else { return self };
        let (x, y, width) = floats.line_band(self.x, self.y, self.width, budget);
        Self { x, y, width }
    }
}

/// Drops the lines past the `-webkit-line-clamp` of `style`.
fn clamp_lines(lines: &mut Vec<PositionedLine>, style: &ComputedStyle) {
    let Some(max) = style.clamped_lines() else {
        return;
    };
    if lines.len() <= max {
        return;
    }
    let dropped = lines.split_off(max);
    if let Some(last) = lines.last_mut() {
        last.clamped = dropped.iter().any(|line| line.line_height > 0.0);
        // Positioned boxes past the clamp are still laid out.
        let x_rel = last.line_width;
        last.items.extend(
            dropped
                .into_iter()
                .flat_map(|line| line.items)
                .filter(|item| item.atom.is_out_of_flow_atom())
                .map(|item| PositionedItem { x_rel, ..item }),
        );
    }
}

/// Measures the total height required by an inline run inside `avail_width`.
pub(crate) fn measure_inline_run_height(
    ctx: &LayoutReadCtx<'_>,
    nodes: &[NodeId],
    container_style: &ComputedStyle,
    avail_width: f32,
    budget: &mut BudgetTracker,
) -> f32 {
    let wrapped: Vec<InlineNode> = nodes.iter().copied().map(InlineNode::Dom).collect();
    measure_inline_nodes_height(
        ctx,
        &wrapped,
        container_style,
        container_style.text_indent.into(),
        avail_width,
        0.0,
        None,
        budget,
    )
}

/// Measures the total height required by an inline node run inside `avail_width`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn measure_inline_nodes_height(
    ctx: &LayoutReadCtx<'_>,
    nodes: &[InlineNode],
    container_style: &ComputedStyle,
    indent: RunIndent,
    avail_width: f32,
    origin_y: f32,
    floats: Option<&crate::block::FloatBandTracker>,
    budget: &mut BudgetTracker,
) -> f32 {
    let mut collector = InlineCollector::new(ctx, avail_width, true, budget);
    collector.collect_nodes(nodes);
    let mut lines = break_lines(
        &collector.atoms,
        container_style,
        indent,
        budget,
        LineBand {
            x: 0.0,
            y: origin_y,
            width: avail_width,
        },
        floats,
    );
    clamp_lines(&mut lines, container_style);
    lines
        .last()
        .map_or(0.0, |line| line.band.y - origin_y + line.line_height)
}

/// Lays out an inline run, committing inline `<span>` and `inline-block` boxes
/// into `tree`, and returning `(lines, child_box_indices, total_height)`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_inline_run_commit(
    ctx: &LayoutReadCtx<'_>,
    nodes: &[NodeId],
    container_style: &ComputedStyle,
    origin_x: f32,
    origin_y: f32,
    avail_width: f32,
    tree: &mut InternalTree,
    queues: &mut LayoutQueues,
    budget: &mut BudgetTracker,
) -> (Vec<InlineLine>, Vec<usize>, f32) {
    let wrapped: Vec<InlineNode> = nodes.iter().copied().map(InlineNode::Dom).collect();
    layout_inline_nodes_commit(
        ctx,
        &wrapped,
        container_style,
        container_style.text_indent.into(),
        origin_x,
        origin_y,
        avail_width,
        None,
        tree,
        queues,
        budget,
    )
}

/// Lays out mixed DOM and pseudo inline items, committing inline `<span>` and
/// `inline-block` boxes into `tree`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_inline_nodes_commit(
    ctx: &LayoutReadCtx<'_>,
    nodes: &[InlineNode],
    container_style: &ComputedStyle,
    indent: RunIndent,
    origin_x: f32,
    origin_y: f32,
    avail_width: f32,
    floats: Option<&crate::block::FloatBandTracker>,
    tree: &mut InternalTree,
    queues: &mut LayoutQueues,
    budget: &mut BudgetTracker,
) -> (Vec<InlineLine>, Vec<usize>, f32) {
    let mut collector = InlineCollector::new(ctx, avail_width, true, budget);
    collector.collect_nodes(nodes);

    let mut spans = collector.spans;
    let mut lines = break_lines(
        &collector.atoms,
        container_style,
        indent,
        budget,
        LineBand {
            x: origin_x,
            y: origin_y,
            width: avail_width,
        },
        floats,
    );
    clamp_lines(&mut lines, container_style);

    // Pre-allocate span LayoutBoxes before inline-block children so ancestor spans
    // precede descendant inline-blocks in paint/hit-test box order.
    let mut span_box_ids: Vec<Option<usize>> = vec![None; spans.len()];
    for (idx, span) in spans.iter().enumerate() {
        let margins = (0.0, span.margin_right, 0.0, span.margin_left);
        let (box_node_id, paint) = match span.owner {
            SpanOwner::Dom(node_id) => {
                let style = ctx.style_of(node_id);
                (
                    Some(node_id),
                    PaintStyle::from_node_with_ctx(
                        ctx, node_id, false, false, style, margins, false, budget,
                    ),
                )
            }
            SpanOwner::Pseudo(owner, pseudo) => {
                let pstyle = ctx
                    .pseudo_style(owner, pseudo)
                    .unwrap_or_else(|| ctx.style_of(owner));
                (None, PaintStyle::from_pseudo_style(pstyle, margins))
            }
        };
        if let Some(box_idx) =
            tree.alloc_box(box_node_id, crate::BoxGeometry::default(), paint, budget)
        {
            span_box_ids[idx] = Some(box_idx);
            if let SpanOwner::Pseudo(owner, pseudo) = span.owner {
                tree.internal[box_idx].document_order = ctx.document_order.of_pseudo(owner, pseudo);
            }
        } else {
            break;
        }
    }

    layers::assign(&mut spans, &span_box_ids, tree);
    let mut out_lines = Vec::with_capacity(lines.len());
    let mut cur_y = origin_y;

    for line in &lines {
        if !budget.try_step() {
            break;
        }
        let avail_width = line.band.width;
        cur_y = line.band.y;
        let align_dx = match container_style.text_align {
            TextAlign::Left => 0.0,
            TextAlign::Center => ((avail_width - line.line_width) * 0.5).max(0.0),
            TextAlign::Right => (avail_width - line.line_width).max(0.0),
        };
        let line_x = line.band.x + align_dx;
        let baseline_y = compute_line_baseline(ctx, cur_y, line.line_height, line, container_style);

        let commands = emit_line_commands(
            ctx,
            container_style,
            line,
            line_x,
            cur_y,
            baseline_y,
            avail_width,
            &mut spans,
            tree,
            queues,
            budget,
        );
        out_lines.push(InlineLine { commands });
        cur_y += line.line_height;
    }

    // Finalize geometries for pre-allocated span boxes and link parent/child span hierarchy.
    for (idx, span) in spans.iter().enumerate() {
        let Some(box_idx) = span_box_ids[idx] else {
            continue;
        };
        let content_rect = span
            .content_union
            .unwrap_or_else(|| Rect::new(origin_x + span.rel_dx, origin_y + span.rel_dy, 0.0, 0.0));
        let margins = (0.0, span.margin_right, 0.0, span.margin_left);
        let geom = build_box_geometry(
            content_rect.x,
            content_rect.y,
            content_rect.width,
            content_rect.height,
            span.padding,
            span.border,
            margins,
        );
        tree.boxes[box_idx].geometry = geom;
        tree.boxes[box_idx].children = span.children_boxes.clone();

        // Deferred spans paint their outline when leaving the stacking layer.
        if !span.owns_layer {
            if let Some((rect, widths, color)) =
                crate::paint::outline_stroke(&tree.internal[box_idx].paint, geom.border_rect)
            {
                if let Some(last_line) = out_lines.last_mut() {
                    let start = last_line.commands.len();
                    last_line.commands.push(LineCommand::StrokeBorder {
                        rect,
                        widths,
                        color,
                        radii: span.radii,
                    });
                    layers::route(tree, span.layer, &mut last_line.commands, start);
                }
            }
        }
    }

    for (idx, span) in spans.iter_mut().enumerate() {
        let Some(box_idx) = span_box_ids[idx] else {
            continue;
        };
        if span.is_positioned && !span.deferred_abs.is_empty() {
            let cb_rect = tree.boxes[box_idx].geometry.padding_rect;
            for entry in std::mem::take(&mut span.deferred_abs) {
                if let Some(abs_idx) =
                    commit_positioned_box_only(ctx, entry, cb_rect, tree, queues, budget)
                {
                    tree.boxes[box_idx].children.push(abs_idx);
                    if out_lines.is_empty() {
                        out_lines.push(InlineLine::default());
                    }
                    if let Some(last_line) = out_lines.last_mut() {
                        last_line.commands.push(LineCommand::InlineBox(abs_idx));
                    }
                }
            }
        }
    }

    let mut top_level_children = Vec::new();
    for (idx, span) in spans.iter().enumerate() {
        let Some(box_idx) = span_box_ids[idx] else {
            continue;
        };
        if let Some(parent_span_idx) = span.parent_span {
            if let Some(parent_box_idx) = span_box_ids[parent_span_idx] {
                tree.boxes[parent_box_idx].children.push(box_idx);
                continue;
            }
        }
        top_level_children.push(box_idx);
    }

    // Attach top-level inline-blocks (those not nested inside any span) to the parent block.
    for line in &out_lines {
        for cmd in &line.commands {
            if let LineCommand::InlineBox(ib_idx) = *cmd {
                let inside_any_span = spans.iter().any(|sp| sp.children_boxes.contains(&ib_idx));
                if !inside_any_span {
                    top_level_children.push(ib_idx);
                }
            }
        }
    }

    let total_height = (cur_y - origin_y).max(0.0);
    (out_lines, top_level_children, total_height)
}

struct InlineCollector<'a, 'b> {
    ctx: &'a LayoutReadCtx<'a>,
    avail_width: f32,
    measure_inline_blocks: bool,
    budget: &'b mut BudgetTracker,
    atoms: Vec<InlineAtom>,
    spans: Vec<SpanInfo>,
    span_stack: Vec<usize>,
    last_was_space: bool,
}

impl<'a, 'b> InlineCollector<'a, 'b> {
    fn new(
        ctx: &'a LayoutReadCtx<'a>,
        avail_width: f32,
        measure_inline_blocks: bool,
        budget: &'b mut BudgetTracker,
    ) -> Self {
        Self {
            ctx,
            avail_width,
            measure_inline_blocks,
            budget,
            atoms: Vec::new(),
            spans: Vec::new(),
            span_stack: Vec::new(),
            last_was_space: false,
        }
    }

    fn collect_nodes(&mut self, nodes: &[InlineNode]) {
        for &node in nodes {
            if self.budget.is_exhausted() {
                break;
            }
            match node {
                InlineNode::Dom(node_id) => self.collect_node(node_id),
                InlineNode::Marker(id) => {
                    if self.budget.try_step() {
                        let style = self.ctx.style_of(id);
                        if let Some(image) = self.ctx.marker_images.get(&id) {
                            self.atoms.push(InlineAtom {
                                kind: InlineAtomKind::MarkerImage {
                                    node: id,
                                    width: image.width as f32
                                        + sanitize_font_size(style.font_size) * 0.5,
                                    line_height: crate::markers::height(self.ctx, id),
                                },
                                span_stack: self.span_stack.clone(),
                                nowrap: !style.white_space.wraps(),
                            });
                            self.last_was_space = true;
                            continue;
                        }
                        let mut text = crate::markers::label(self.ctx, id);
                        text.push(' ');
                        self.push_text(&text, style);
                    }
                }
                InlineNode::Pseudo(owner, pseudo) => {
                    if let Some(pstyle) = active_pseudo_style(self.ctx, owner, pseudo) {
                        self.collect_pseudo_element(owner, pseudo, pstyle);
                    }
                }
                InlineNode::PseudoText(owner, pseudo) => {
                    if let Some(pstyle) = self.ctx.pseudo_style(owner, pseudo) {
                        if let Some(ref text) = pstyle.content {
                            self.push_text(text, pstyle);
                        }
                    }
                }
            }
        }
    }

    fn collect_node(&mut self, node_id: NodeId) {
        if !self.budget.try_step() || is_ignored_node(self.ctx, node_id) {
            return;
        }
        let Some(node) = self.ctx.doc.node(node_id) else {
            return;
        };

        match &node.kind {
            NodeKind::Text(text) => {
                let style = self.ctx.style_of(node_id);
                self.push_text(text, style);
            }
            NodeKind::Element(_) => {
                if is_br_tag(self.ctx.doc, node_id) {
                    let style = self.ctx.style_of(node_id);
                    let lh = sanitize_line_height(style);
                    self.atoms.push(InlineAtom {
                        kind: InlineAtomKind::HardBreak { line_height: lh },
                        span_stack: self.span_stack.clone(),
                        nowrap: false,
                    });
                    self.last_was_space = true;
                    return;
                }

                let style = self.ctx.style_of(node_id);
                if style.display == Display::None {
                    return;
                }
                if is_out_of_flow(style) {
                    self.atoms.push(InlineAtom {
                        kind: InlineAtomKind::OutOfFlow {
                            node_id,
                            pseudo: None,
                        },
                        span_stack: self.span_stack.clone(),
                        nowrap: false,
                    });
                    return;
                }
                if is_img_tag(self.ctx.doc, node_id)
                    || is_form_control_tag(self.ctx.doc, node_id)
                    || is_button_tag(self.ctx.doc, node_id)
                    || matches!(
                        style.display,
                        Display::InlineBlock
                            | Display::Block
                            | Display::Flex
                            | Display::Grid
                            | Display::Table
                    )
                {
                    self.push_inline_block_atom(node_id, style);
                } else {
                    self.collect_inline_element(node_id, style);
                }
            }
            NodeKind::Document | NodeKind::Comment(_) => {}
        }
    }

    fn push_inline_block_atom(&mut self, node_id: NodeId, style: &ComputedStyle) {
        let ref_w = if self.measure_inline_blocks {
            self.avail_width
        } else {
            0.0
        };
        let margins = resolve_margins_zero_auto(style, ref_w);
        let (border_w, border_h) = if self.measure_inline_blocks {
            let measured =
                measure_box_for_inline_block(self.ctx, node_id, self.avail_width, self.budget);
            (measured.border_width, measured.border_height)
        } else {
            let intr = measure_node_intrinsic_widths(self.ctx, node_id, self.budget);
            (intr.max_content, sanitize_line_height(style))
        };
        let outer_w = (border_w + margins.1 + margins.3).max(0.0);
        let outer_h = (border_h + margins.0 + margins.2).max(0.0);
        self.atoms.push(InlineAtom {
            kind: InlineAtomKind::InlineBlock {
                node_id,
                outer_width: outer_w,
                outer_height: outer_h,
                border_width: border_w,
                border_height: border_h,
            },
            span_stack: self.span_stack.clone(),
            nowrap: !style.white_space.wraps(),
        });
        self.last_was_space = false;
    }

    fn collect_pseudo_element(
        &mut self,
        owner: NodeId,
        pseudo: PseudoElement,
        pstyle: &ComputedStyle,
    ) {
        if !self.budget.try_step() {
            return;
        }
        if is_out_of_flow(pstyle) {
            self.atoms.push(InlineAtom {
                kind: InlineAtomKind::OutOfFlow {
                    node_id: owner,
                    pseudo: Some(pseudo),
                },
                span_stack: self.span_stack.clone(),
                nowrap: false,
            });
            return;
        }
        if matches!(
            pstyle.display,
            Display::InlineBlock | Display::Block | Display::Flex | Display::Grid | Display::Table
        ) {
            let ref_w = if self.measure_inline_blocks {
                self.avail_width
            } else {
                0.0
            };
            let margins = resolve_margins_zero_auto(pstyle, ref_w);
            let measured =
                measure_pseudo_inline_block(self.ctx, owner, pseudo, self.avail_width, self.budget);
            let outer_w = (measured.border_width + margins.1 + margins.3).max(0.0);
            let outer_h = (measured.border_height + margins.0 + margins.2).max(0.0);
            self.atoms.push(InlineAtom {
                kind: InlineAtomKind::PseudoInlineBlock {
                    owner,
                    pseudo,
                    outer_width: outer_w,
                    outer_height: outer_h,
                    border_width: measured.border_width,
                    border_height: measured.border_height,
                },
                span_stack: self.span_stack.clone(),
                nowrap: false,
            });
            self.last_was_space = false;
        } else {
            self.collect_inline_span(
                SpanOwner::Pseudo(owner, pseudo),
                pstyle,
                &[],
                pstyle.content.as_deref(),
            );
        }
    }

    fn collect_inline_element(&mut self, node_id: NodeId, style: &ComputedStyle) {
        let children = self.ctx.children(node_id);
        self.collect_inline_span(SpanOwner::Dom(node_id), style, &children, None);
    }

    fn collect_inline_span(
        &mut self,
        owner: SpanOwner,
        style: &ComputedStyle,
        children: &[NodeId],
        pseudo_text: Option<&str>,
    ) {
        let border = resolve_border_widths(style);
        // Percentages are of the block that holds the line, like margins; intrinsic
        // measurement counts them as zero.
        let ref_w = if self.measure_inline_blocks {
            Some(self.avail_width)
        } else {
            None
        };
        let padding = resolve_padding(style, ref_w);
        let ml = resolve_dimension(style.margin.left, ref_w).unwrap_or(0.0);
        let mr = resolve_dimension(style.margin.right, ref_w).unwrap_or(0.0);
        let bg_color = if style.background_clip_text() {
            Color::TRANSPARENT
        } else {
            to_display_color(style.background_color)
        };
        let border_colors = style.border_colors.map(to_display_color);
        let opacity = if style.opacity.is_finite() {
            style.opacity.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let visible = style.visibility == lumen_css::Visibility::Visible;
        let is_visible_chrome = visible
            && (bg_color.a > 0
                || (border_colors[0].a > 0 && border.top > 0.0)
                || (border_colors[1].a > 0 && border.right > 0.0)
                || (border_colors[2].a > 0 && border.bottom > 0.0)
                || (border_colors[3].a > 0 && border.left > 0.0)
                || padding.left > 0.0
                || padding.right > 0.0
                || ml != 0.0
                || mr != 0.0);

        let span_idx = self.spans.len();
        let parent_span = self.span_stack.last().copied();
        let is_positioned = style.position != Position::Static;
        // Inline sticky boxes stay where the line puts them.
        let (rel_dx, rel_dy) = if style.position == Position::Relative {
            resolve_relative_offset(
                style,
                if self.measure_inline_blocks {
                    self.avail_width
                } else {
                    0.0
                },
                None,
            )
        } else {
            (0.0, 0.0)
        };
        let span = SpanInfo {
            owner,
            parent_span,
            layer: None,
            owns_layer: false,
            padding,
            border,
            margin_left: ml,
            margin_right: mr,
            radii: resolve_border_radii(style),
            radii_percent: crate::tree::percent_radii(style),
            decorations: style.decorations,
            bg_color,
            border_colors,
            opacity,
            visible,
            is_visible_chrome,
            is_positioned,
            rel_dx,
            rel_dy,
            alignment_dy: 0.0,
            children_boxes: Vec::new(),
            content_union: None,
            deferred_abs: Vec::new(),
        };
        let left_chrome = span.left_chrome();
        let right_chrome = span.right_chrome();
        let lh = sanitize_line_height(style);
        self.spans.push(span);

        self.span_stack.push(span_idx);
        let atoms_before = self.atoms.len();
        if left_chrome > 0.0 {
            self.atoms.push(InlineAtom {
                kind: InlineAtomKind::SpanEdge {
                    span_idx,
                    width: left_chrome,
                    is_start: true,
                    line_height: lh,
                },
                span_stack: self.span_stack.clone(),
                nowrap: false,
            });
            self.last_was_space = false;
        }

        if let SpanOwner::Dom(dom_id) = owner {
            if let Some(before_style) = active_pseudo_style(self.ctx, dom_id, PseudoElement::Before)
            {
                self.collect_pseudo_element(dom_id, PseudoElement::Before, before_style);
            }
            for &child_id in children {
                if self.budget.is_exhausted() {
                    break;
                }
                self.collect_node(child_id);
            }
            if let Some(after_style) = active_pseudo_style(self.ctx, dom_id, PseudoElement::After) {
                self.collect_pseudo_element(dom_id, PseudoElement::After, after_style);
            }
        } else if let Some(text) = pseudo_text {
            self.push_text(text, style);
        }

        if right_chrome > 0.0 || (is_visible_chrome && self.atoms.len() == atoms_before) {
            self.atoms.push(InlineAtom {
                kind: InlineAtomKind::SpanEdge {
                    span_idx,
                    width: right_chrome,
                    is_start: false,
                    line_height: lh,
                },
                span_stack: self.span_stack.clone(),
                nowrap: false,
            });
            self.last_was_space = false;
        }
        self.span_stack.pop();
    }

    fn push_text(&mut self, text: &str, style: &ComputedStyle) {
        let font_size = sanitize_font_size(style.font_size);
        let line_height = sanitize_line_height(style);
        let color = to_display_color(style.text_paint_color());
        let font = &self.ctx.font_for_style(style);
        let white_space = style.white_space;
        let spacing = Spacing::from(style);
        // A word starts here unless the text continues a word from an earlier node
        // (`<b>H</b>ello`).
        let word_start = !matches!(
            self.atoms
                .iter()
                .rev()
                .find(|a| !matches!(a.kind, InlineAtomKind::SpanEdge { .. }))
                .map(|a| &a.kind),
            Some(InlineAtomKind::Word { text, .. }) if !text.ends_with(' ')
        );
        let text = transform_text(text, style.text_transform, word_start);

        let mut word_buf = String::new();
        // Preserved (`pre`/`pre-wrap`) run of spaces not yet emitted.
        let mut space_run = String::new();
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            let is_newline = ch == '\n' || ch == '\r';
            if is_newline && white_space.preserves_newlines() {
                self.flush_word(&mut word_buf, font, font_size, line_height, color, style);
                self.flush_space_run(&mut space_run, style, font, font_size, line_height, color);
                if ch == '\r' {
                    // A lone CR and a CRLF pair each produce one forced break.
                    chars.next_if_eq(&'\n');
                }
                self.atoms.push(InlineAtom {
                    kind: InlineAtomKind::HardBreak { line_height },
                    span_stack: self.span_stack.clone(),
                    nowrap: false,
                });
                self.last_was_space = true;
            } else if ch.is_ascii_whitespace() {
                self.flush_word(&mut word_buf, font, font_size, line_height, color, style);
                if !white_space.collapses_spaces() {
                    if ch == '\t' {
                        space_run.push_str("        ");
                    } else {
                        space_run.push(' ');
                    }
                    self.last_was_space = false;
                } else if !self.last_was_space {
                    if white_space.wraps() {
                        let space_w = spacing.measure(font, " ", font_size);
                        self.atoms.push(InlineAtom {
                            kind: InlineAtomKind::Space {
                                spacing,
                                count: 1,
                                width: space_w,
                                font_size,
                                line_height,
                                color,
                                font: font.clone(),
                            },
                            span_stack: self.span_stack.clone(),
                            nowrap: false,
                        });
                    } else {
                        // `nowrap`: the space joins its neighbours into one unbreakable unit.
                        word_buf.push(' ');
                        self.flush_word(&mut word_buf, font, font_size, line_height, color, style);
                    }
                    self.last_was_space = true;
                }
            } else {
                self.flush_space_run(&mut space_run, style, font, font_size, line_height, color);
                word_buf.push(ch);
                self.last_was_space = false;
            }
        }
        self.flush_word(&mut word_buf, font, font_size, line_height, color, style);
        self.flush_space_run(&mut space_run, style, font, font_size, line_height, color);
    }

    /// Emits the pending word in `buf` (if any) as one unbreakable atom.
    fn flush_word(
        &mut self,
        buf: &mut String,
        font: &Font,
        font_size: f32,
        line_height: f32,
        color: Color,
        style: &ComputedStyle,
    ) {
        if buf.is_empty() {
            return;
        }
        let spacing = Spacing::from(style);
        let w = spacing.measure(font, buf, font_size);
        self.atoms.push(InlineAtom {
            kind: InlineAtomKind::Word {
                spacing,
                wrap: wrapping::policy(style, buf),
                text: std::mem::take(buf),
                width: w,
                font_size,
                line_height,
                color,
                font: font.clone(),
            },
            span_stack: self.span_stack.clone(),
            nowrap: false,
        });
        self.last_was_space = false;
    }

    /// Emits a preserved run of spaces: unbreakable under `pre`, a single wrap opportunity
    /// under `pre-wrap`.
    fn flush_space_run(
        &mut self,
        run: &mut String,
        style: &ComputedStyle,
        font: &Font,
        font_size: f32,
        line_height: f32,
        color: Color,
    ) {
        if run.is_empty() {
            return;
        }
        if style.white_space.wraps() {
            let count = run.len();
            let spacing = Spacing::from(style);
            let width = spacing.measure(font, " ", font_size) * count as f32;
            run.clear();
            self.atoms.push(InlineAtom {
                kind: InlineAtomKind::Space {
                    spacing,
                    count,
                    width,
                    font_size,
                    line_height,
                    color,
                    font: font.clone(),
                },
                span_stack: self.span_stack.clone(),
                nowrap: false,
            });
            self.last_was_space = false;
        } else {
            self.flush_word(run, font, font_size, line_height, color, style);
        }
    }
}

/// Applies CSS `text-transform` to `text`. `after_space` says whether the text starts a
/// new word (for `capitalize`).
fn transform_text(
    text: &str,
    transform: lumen_css::TextTransform,
    after_space: bool,
) -> std::borrow::Cow<'_, str> {
    use lumen_css::TextTransform;
    match transform {
        TextTransform::None => std::borrow::Cow::Borrowed(text),
        TextTransform::Uppercase => std::borrow::Cow::Owned(text.to_uppercase()),
        TextTransform::Lowercase => std::borrow::Cow::Owned(text.to_lowercase()),
        TextTransform::Capitalize => {
            let mut out = String::with_capacity(text.len());
            let mut word_start = after_space;
            for ch in text.chars() {
                if ch.is_whitespace() {
                    word_start = true;
                    out.push(ch);
                } else if word_start && ch.is_alphanumeric() {
                    out.extend(ch.to_uppercase());
                    word_start = false;
                } else {
                    out.push(ch);
                    if ch.is_alphanumeric() {
                        word_start = false;
                    }
                }
            }
            std::borrow::Cow::Owned(out)
        }
    }
}

fn build_wrap_chunks(atoms: &[InlineAtom]) -> Vec<WrapChunk> {
    let mut chunks = Vec::new();
    let mut cur_cluster: Vec<InlineAtom> = Vec::new();

    for atom in atoms {
        if atom.is_hard_break() {
            if !cur_cluster.is_empty() {
                chunks.push(WrapChunk::Cluster(std::mem::take(&mut cur_cluster)));
            }
            chunks.push(WrapChunk::HardBreak(atom.clone()));
        } else if atom.is_space() {
            if !cur_cluster.is_empty() {
                chunks.push(WrapChunk::Cluster(std::mem::take(&mut cur_cluster)));
            }
            chunks.push(WrapChunk::Space(atom.clone()));
        } else if atom.is_inline_block() && !atom.nowrap {
            if !cur_cluster.is_empty() {
                chunks.push(WrapChunk::Cluster(std::mem::take(&mut cur_cluster)));
            }
            chunks.push(WrapChunk::InlineBlock(atom.clone()));
        } else if atom.is_out_of_flow_atom() {
            if !cur_cluster.is_empty() {
                chunks.push(WrapChunk::Cluster(std::mem::take(&mut cur_cluster)));
            }
            chunks.push(WrapChunk::OutOfFlow(atom.clone()));
        } else {
            cur_cluster.push(atom.clone());
        }
    }
    if !cur_cluster.is_empty() {
        chunks.push(WrapChunk::Cluster(cur_cluster));
    }
    chunks
}

/// Separate inline runs in a single block share the same first formatted line.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RunIndent {
    pub style: TextIndent,
    pub continuation: bool,
}

impl From<TextIndent> for RunIndent {
    fn from(style: TextIndent) -> Self {
        Self {
            style,
            continuation: false,
        }
    }
}

struct LineIndents {
    first: f32,
    forced: f32,
    wrapped: f32,
}

impl RunIndent {
    fn resolve(self, width: f32) -> LineIndents {
        let amount = crate::tree::sanitize_finite(
            resolve_dimension(self.style.amount, Some(width)).unwrap_or_default(),
        );
        let offset = |selected: bool| {
            if selected != self.style.hanging {
                amount
            } else {
                0.0
            }
        };
        LineIndents {
            first: offset(!self.continuation),
            forced: offset(self.style.each_line),
            wrapped: offset(false),
        }
    }
}

fn break_lines(
    atoms: &[InlineAtom],
    container_style: &ComputedStyle,
    indent: RunIndent,
    budget: &mut BudgetTracker,
    container: LineBand,
    floats: Option<&crate::block::FloatBandTracker>,
) -> Vec<PositionedLine> {
    let mut band = container.beside_floats(floats, budget);
    let chunks = build_wrap_chunks(atoms);
    let mut lines = Vec::new();
    let mut cur_items: Vec<PositionedItem> = Vec::new();
    let offsets = indent.resolve(container.width);
    let mut cur_x = offsets.first;
    let mut pending_space: Option<InlineAtom> = None;
    let mut has_text_or_br = false;

    for chunk in chunks {
        if !budget.try_step() {
            break;
        }
        match chunk {
            WrapChunk::HardBreak(br) => {
                let mut line = finalize_line(
                    std::mem::take(&mut cur_items),
                    cur_x,
                    true,
                    container_style,
                    band,
                );
                if line.items.is_empty() {
                    line.line_height = br.line_height().max(sanitize_line_height(container_style));
                } else {
                    line.line_height = line.line_height.max(br.line_height());
                }
                band = LineBand {
                    y: band.y + line.line_height,
                    ..container
                }
                .beside_floats(floats, budget);
                lines.push(line);
                cur_x = offsets.forced;
                pending_space = None;
                has_text_or_br = false;
            }
            WrapChunk::Space(sp) => {
                if cur_items.iter().any(|it| !it.atom.is_out_of_flow_atom()) {
                    pending_space = Some(sp);
                }
            }
            WrapChunk::OutOfFlow(oof) => {
                cur_items.push(PositionedItem {
                    x_rel: cur_x,
                    atom: oof,
                });
            }
            WrapChunk::InlineBlock(ib) => {
                let ib_w = ib.width();
                let space_w = pending_space.as_ref().map_or(0.0, InlineAtom::width);
                if !cur_items.is_empty() && cur_x + space_w + ib_w > band.width + 1e-3 {
                    let line = finalize_line(
                        std::mem::take(&mut cur_items),
                        cur_x,
                        has_text_or_br,
                        container_style,
                        band,
                    );
                    band = LineBand {
                        y: band.y + line.line_height,
                        ..container
                    }
                    .beside_floats(floats, budget);
                    lines.push(line);
                    cur_x = offsets.wrapped;
                    pending_space = None;
                    has_text_or_br = false;
                } else if let Some(sp) = pending_space.take() {
                    cur_items.push(PositionedItem {
                        x_rel: cur_x,
                        atom: sp,
                    });
                    cur_x += space_w;
                    has_text_or_br = true;
                }
                cur_items.push(PositionedItem {
                    x_rel: cur_x,
                    atom: ib,
                });
                cur_x += ib_w;
            }
            WrapChunk::Cluster(cluster) => {
                let cluster_w: f32 = cluster.iter().map(InlineAtom::width).sum();
                let space_w = pending_space.as_ref().map_or(0.0, InlineAtom::width);
                let remaining = band.width - cur_x - space_w;
                if !cur_items.is_empty()
                    && cluster_w > remaining + 1e-3
                    && !wrapping::starts_here(&cluster, remaining)
                {
                    let line = finalize_line(
                        std::mem::take(&mut cur_items),
                        cur_x,
                        has_text_or_br,
                        container_style,
                        band,
                    );
                    band = LineBand {
                        y: band.y + line.line_height,
                        ..container
                    }
                    .beside_floats(floats, budget);
                    lines.push(line);
                    cur_x = offsets.wrapped;
                    pending_space = None;
                } else if let Some(sp) = pending_space.take() {
                    cur_items.push(PositionedItem {
                        x_rel: cur_x,
                        atom: sp,
                    });
                    cur_x += space_w;
                }
                has_text_or_br = true;
                for atom in cluster {
                    if cur_x + atom.width() > band.width + 1e-3 && wrapping::can_split(&atom) {
                        wrapping::place_word(
                            atom,
                            &mut cur_items,
                            &mut cur_x,
                            offsets.wrapped,
                            &mut lines,
                            &mut band,
                            container,
                            container_style,
                            floats,
                            budget,
                        );
                        if budget.is_exhausted() {
                            break;
                        }
                    } else {
                        let w = atom.width();
                        cur_items.push(PositionedItem { x_rel: cur_x, atom });
                        cur_x += w;
                    }
                }
            }
        }
    }

    if !cur_items.is_empty() {
        lines.push(finalize_line(
            cur_items,
            cur_x,
            has_text_or_br,
            container_style,
            band,
        ));
    }

    lines
}

fn finalize_line(
    items: Vec<PositionedItem>,
    line_width: f32,
    has_text_or_br: bool,
    container_style: &ComputedStyle,
    band: LineBand,
) -> PositionedLine {
    let mut line_height = if has_text_or_br {
        sanitize_line_height(container_style)
    } else {
        0.0
    };
    for item in &items {
        line_height = line_height.max(item.atom.line_height());
    }
    PositionedLine {
        band,
        items,
        line_width,
        line_height,
        clamped: false,
    }
}

fn compute_line_baseline(
    ctx: &LayoutReadCtx<'_>,
    line_top_y: f32,
    line_height: f32,
    line: &PositionedLine,
    container_style: &ComputedStyle,
) -> f32 {
    let mut max_baseline_offset = {
        let fs = sanitize_font_size(container_style.font_size);
        let default_font = ctx.font_for_style(container_style);
        let asc = default_font.ascender(fs);
        let desc = default_font.descender(fs);
        let half_leading = (line_height - (asc - desc)) * 0.5;
        half_leading + asc
    };

    let mut saw_text = false;
    for item in &line.items {
        let (fs, font) = match &item.atom.kind {
            InlineAtomKind::Word {
                font_size, font, ..
            }
            | InlineAtomKind::Space {
                font_size, font, ..
            } => (*font_size, font),
            _ => continue,
        };
        let asc = font.ascender(fs);
        let desc = font.descender(fs);
        let half_leading = (line_height - (asc - desc)) * 0.5;
        let offset = half_leading + asc;
        if !saw_text {
            max_baseline_offset = offset;
            saw_text = true;
        } else {
            max_baseline_offset = max_baseline_offset.max(offset);
        }
    }

    line_top_y + max_baseline_offset
}

struct PendingTextRun {
    spacing: Spacing,
    decorations: [Option<lumen_css::TextDecoration>; 3],
    width: f32,
    x: f32,
    baseline_y: f32,
    text: String,
    font_size: f32,
    color: Color,
    opacity: f32,
    font: Font,
}

#[allow(clippy::too_many_arguments)]
fn emit_line_commands(
    ctx: &LayoutReadCtx<'_>,
    container_style: &ComputedStyle,
    line: &PositionedLine,
    line_x: f32,
    line_top_y: f32,
    baseline_y: f32,
    avail_width: f32,
    spans: &mut [SpanInfo],
    tree: &mut InternalTree,
    queues: &mut LayoutQueues,
    budget: &mut BudgetTracker,
) -> Vec<LineCommand> {
    let mut commands = Vec::new();

    // 1. Compute horizontal content span bounds on this line for every inline span present.
    let mut span_ranges: Vec<(usize, f32, f32)> = Vec::new();
    for item in &line.items {
        if item.atom.is_out_of_flow_atom() {
            continue;
        }
        let item_x0 = line_x + item.x_rel;
        let item_x1 = item_x0 + item.atom.width();

        for &span_idx in &item.atom.span_stack {
            let mut inner_x0 = item_x0;
            let mut inner_x1 = item_x1;
            if let InlineAtomKind::SpanEdge {
                span_idx: edge_span,
                is_start,
                ..
            } = item.atom.kind
            {
                if edge_span == span_idx {
                    if is_start {
                        inner_x0 = item_x1;
                    } else {
                        inner_x1 = item_x0;
                    }
                }
            }
            if let Some((_, min_x, max_x)) =
                span_ranges.iter_mut().find(|(id, _, _)| *id == span_idx)
            {
                *min_x = min_x.min(inner_x0);
                *max_x = max_x.max(inner_x1);
            } else {
                span_ranges.push((span_idx, inner_x0, inner_x1));
            }
        }
    }

    let alignment = vertical::LineMetrics::new(
        ctx,
        container_style,
        baseline_y - line_top_y,
        line.line_height,
    );
    for &(idx, _, _) in &span_ranges {
        let style = match spans[idx].owner {
            SpanOwner::Dom(node) => ctx.style_of(node),
            SpanOwner::Pseudo(node, pseudo) => ctx
                .pseudo_style(node, pseudo)
                .unwrap_or_else(|| ctx.style_of(node)),
        };
        spans[idx].alignment_dy = alignment.span_offset(ctx, style);
    }

    // Record span unions and emit span background/border decorations behind text.
    for &(span_idx, x0, x1) in &span_ranges {
        let (rel_dx, rel_dy) = span_cumulative_offset(span_idx, spans);
        let span = &mut spans[span_idx];
        let content_rect = Rect::new(
            x0 + rel_dx,
            line_top_y + rel_dy,
            (x1 - x0).max(0.0),
            line.line_height,
        );
        span.content_union = Some(match span.content_union {
            Some(prev) => union_rect(prev, content_rect),
            None => content_rect,
        });

        if !span.owns_layer && !span.is_visible_chrome {
            continue;
        }
        let geom = build_box_geometry(
            content_rect.x,
            content_rect.y,
            content_rect.width,
            content_rect.height,
            span.padding,
            span.border,
            (0.0, 0.0, 0.0, 0.0),
        );
        if span.owns_layer {
            if let Some(idx) = span.layer {
                if !budget.try_step() {
                    break;
                }
                tree.internal[idx].inline_fragments.push(geom.border_rect);
            }
        } else {
            let start = commands.len();
            let radii = crate::tree::with_percent_radii(
                span.radii,
                span.radii_percent,
                geom.border_rect.width,
                geom.border_rect.height,
            );
            let needs_opacity = span.opacity < 1.0 - 1e-6;
            if needs_opacity {
                commands.push(LineCommand::PushOpacity(span.opacity));
            }
            if span.bg_color.a > 0 && geom.border_rect.width > 0.0 && geom.border_rect.height > 0.0
            {
                commands.push(LineCommand::FillRect {
                    rect: geom.border_rect,
                    color: span.bg_color,
                    radii,
                });
            }
            if geom.border_rect.width > 0.0 && geom.border_rect.height > 0.0 {
                let widths = BorderWidths {
                    top: span.border.top,
                    right: span.border.right,
                    bottom: span.border.bottom,
                    left: span.border.left,
                };
                for (widths, color) in crate::border_sides::split_border(widths, span.border_colors)
                {
                    commands.push(LineCommand::StrokeBorder {
                        rect: geom.border_rect,
                        widths,
                        color,
                        radii,
                    });
                }
            }
            if needs_opacity {
                commands.push(LineCommand::PopOpacity);
            }
            layers::route(tree, span.layer, &mut commands, start);
        }
    }

    // 2. Emit merged text runs and inline-blocks in left-to-right order.
    let mut marker = ellipsis::Ellipsis::for_line(ctx, container_style, line, line_x, baseline_y);
    let mut flush_text_run = |pending: &mut Option<PendingTextRun>,
                              commands: &mut Vec<LineCommand>| {
        if let Some(run) = pending.take() {
            if let Some(ellipsis) = marker.as_mut() {
                ellipsis.emit(run, commands);
            } else {
                emit_text_run(run, commands);
            }
        }
    };
    let mut pending_run: Option<PendingTextRun> = None;
    let base_lines = container_style.decorations;
    let mut layer = None;
    let mut start = commands.len();

    for item in &line.items {
        let item_x = line_x + item.x_rel;
        let decorations = item
            .atom
            .span_stack
            .last()
            .map_or(base_lines, |&i| spans[i].decorations);
        let next = item
            .atom
            .span_stack
            .last()
            .and_then(|&idx| spans[idx].layer);
        if next != layer {
            flush_text_run(&mut pending_run, &mut commands);
            layers::route(tree, layer, &mut commands, start);
            layer = next;
            start = commands.len();
        }
        let item_opacity = effective_span_opacity(&item.atom.span_stack, spans);
        let (rel_dx, rel_dy) = effective_span_rel_offset(&item.atom.span_stack, spans);

        match &item.atom.kind {
            InlineAtomKind::Word {
                spacing,
                text,
                font_size,
                color,
                font,
                ..
            } => {
                let target_baseline = baseline_y + rel_dy;
                let item_visible = item
                    .atom
                    .span_stack
                    .last()
                    .is_none_or(|&idx| spans[idx].visible);
                if !item_visible {
                    flush_text_run(&mut pending_run, &mut commands);
                    continue;
                }
                let can_merge = pending_run.as_ref().is_some_and(|run| {
                    (run.baseline_y - target_baseline).abs() < 1e-5
                        && (run.font_size - *font_size).abs() < 1e-5
                        && run.spacing == *spacing
                        && run.decorations == decorations
                        && (run.x + run.width - (item_x + rel_dx)).abs() < 0.01
                        && run.color == *color
                        && (run.opacity - item_opacity).abs() < 1e-5
                        && run.font == *font
                });
                if can_merge {
                    if let Some(run) = &mut pending_run {
                        run.width += item.atom.width();
                        run.text.push_str(text);
                    }
                } else {
                    flush_text_run(&mut pending_run, &mut commands);
                    pending_run = Some(PendingTextRun {
                        spacing: *spacing,
                        decorations,
                        width: item.atom.width(),
                        x: item_x + rel_dx,
                        baseline_y: target_baseline,
                        text: text.clone(),
                        font_size: *font_size,
                        color: *color,
                        opacity: item_opacity,
                        font: font.clone(),
                    });
                }
            }
            InlineAtomKind::Space {
                spacing,
                count,
                font_size,
                color,
                font,
                ..
            } => {
                let target_baseline = baseline_y + rel_dy;
                let item_visible = item
                    .atom
                    .span_stack
                    .last()
                    .is_none_or(|&idx| spans[idx].visible);
                if !item_visible {
                    flush_text_run(&mut pending_run, &mut commands);
                    continue;
                }
                let can_merge = pending_run.as_ref().is_some_and(|run| {
                    (run.baseline_y - target_baseline).abs() < 1e-5
                        && (run.font_size - *font_size).abs() < 1e-5
                        && run.spacing == *spacing
                        && run.decorations == decorations
                        && (run.x + run.width - (item_x + rel_dx)).abs() < 0.01
                        && run.color == *color
                        && (run.opacity - item_opacity).abs() < 1e-5
                        && run.font == *font
                });
                if can_merge {
                    if let Some(run) = &mut pending_run {
                        run.width += item.atom.width();
                        run.text.extend(std::iter::repeat_n(' ', *count));
                    }
                } else {
                    flush_text_run(&mut pending_run, &mut commands);
                    pending_run = Some(PendingTextRun {
                        spacing: *spacing,
                        decorations,
                        width: item.atom.width(),
                        x: item_x + rel_dx,
                        baseline_y: target_baseline,
                        text: " ".repeat(*count),
                        font_size: *font_size,
                        color: *color,
                        opacity: item_opacity,
                        font: font.clone(),
                    });
                }
            }
            InlineAtomKind::OutOfFlow { node_id, pseudo } => {
                let entry = DeferredPositioned {
                    node_id: *node_id,
                    pseudo: *pseudo,
                    static_x: item_x + rel_dx,
                    static_y: line_top_y + rel_dy,
                };
                let position = match pseudo {
                    Some(p) => ctx.pseudo_style(*node_id, *p).map(|s| s.position),
                    None => Some(ctx.style_of(*node_id).position),
                };
                if position == Some(Position::Fixed) {
                    queues.fixed_queue.push(entry);
                } else if let Some(&pos_span_idx) = item
                    .atom
                    .span_stack
                    .iter()
                    .rev()
                    .find(|&&idx| spans[idx].is_positioned)
                {
                    spans[pos_span_idx].deferred_abs.push(entry);
                } else {
                    queues.abs_queue.push(entry);
                }
            }
            InlineAtomKind::MarkerImage { node, .. } => {
                flush_text_run(&mut pending_run, &mut commands);
                if let Some(image) = ctx.marker_images.get(node) {
                    let h = image.height as f32;
                    commands.push(LineCommand::MarkerImage {
                        node: *node,
                        rect: Rect::new(
                            item_x,
                            line_top_y + (line.line_height - h) * 0.5,
                            image.width as f32,
                            h,
                        ),
                    });
                }
            }
            InlineAtomKind::InlineBlock {
                node_id,
                outer_height,
                border_width,
                border_height,
                ..
            } => {
                flush_text_run(&mut pending_run, &mut commands);
                let style = ctx.style_of(*node_id);
                let margins = resolve_margins_zero_auto(style, avail_width);
                let ib_margin_y = line_top_y + alignment.box_top(style, *outer_height);
                let ib_border_x = item_x + margins.3 + rel_dx;
                let ib_border_y = ib_margin_y + margins.0 + rel_dy;
                if let Some(ib_box_idx) = layout_box_commit_at_position(
                    ctx,
                    *node_id,
                    ib_border_x,
                    ib_border_y,
                    avail_width,
                    None,
                    Some(*border_width),
                    Some(*border_height),
                    margins,
                    false,
                    tree,
                    queues,
                    budget,
                    None,
                ) {
                    if let Some(&parent_span_idx) = item.atom.span_stack.last() {
                        spans[parent_span_idx].children_boxes.push(ib_box_idx);
                    }
                    if item_opacity < 1.0 - 1e-6 {
                        commands.push(LineCommand::PushOpacity(item_opacity));
                        commands.push(LineCommand::InlineBox(ib_box_idx));
                        commands.push(LineCommand::PopOpacity);
                    } else {
                        commands.push(LineCommand::InlineBox(ib_box_idx));
                    }
                }
            }
            InlineAtomKind::PseudoInlineBlock {
                owner,
                pseudo,
                outer_height,
                border_width,
                border_height,
                ..
            } => {
                flush_text_run(&mut pending_run, &mut commands);
                let pstyle = ctx
                    .pseudo_style(*owner, *pseudo)
                    .unwrap_or_else(|| ctx.style_of(*owner));
                let margins = resolve_margins_zero_auto(pstyle, avail_width);
                let ib_margin_y = line_top_y + alignment.box_top(pstyle, *outer_height);
                let ib_border_x = item_x + margins.3 + rel_dx;
                let ib_border_y = ib_margin_y + margins.0 + rel_dy;
                if let Some(ib_box_idx) = layout_pseudo_box_commit_at_position(
                    ctx,
                    *owner,
                    *pseudo,
                    ib_border_x,
                    ib_border_y,
                    avail_width,
                    Some(*border_width),
                    Some(*border_height),
                    margins,
                    tree,
                    queues,
                    budget,
                ) {
                    if let Some(&parent_span_idx) = item.atom.span_stack.last() {
                        spans[parent_span_idx].children_boxes.push(ib_box_idx);
                    }
                    if item_opacity < 1.0 - 1e-6 {
                        commands.push(LineCommand::PushOpacity(item_opacity));
                        commands.push(LineCommand::InlineBox(ib_box_idx));
                        commands.push(LineCommand::PopOpacity);
                    } else {
                        commands.push(LineCommand::InlineBox(ib_box_idx));
                    }
                }
            }
            InlineAtomKind::SpanEdge { .. } | InlineAtomKind::HardBreak { .. } => {}
        }
    }
    flush_text_run(&mut pending_run, &mut commands);
    if let Some(ellipsis) = marker {
        ellipsis.finish(&mut commands);
    }
    layers::route(tree, layer, &mut commands, start);

    commands
}

fn emit_text_run(run: PendingTextRun, commands: &mut Vec<LineCommand>) {
    if run.text.trim().is_empty() && run.decorations == [None; 3] {
        return;
    }
    let needs_opacity = run.opacity < 1.0 - 1e-6;
    if needs_opacity {
        commands.push(LineCommand::PushOpacity(run.opacity));
    }
    let line = |index: usize, commands: &mut Vec<LineCommand>| {
        if let Some(decoration) = run.decorations[index]
            .filter(|d| d.color.a > 0 && run.width > 0.0 && run.font_size > 0.0)
        {
            commands.push(LineCommand::FillRect {
                rect: Rect::new(
                    run.x,
                    (run.baseline_y + decoration.offset).round(),
                    run.width,
                    decoration.thickness,
                ),
                color: to_display_color(decoration.color),
                radii: BorderRadii::ZERO,
            });
        }
    };
    line(0, commands);
    line(1, commands);
    commands.push(LineCommand::TextRun {
        x: run.x,
        baseline_y: run.baseline_y,
        text: run.text,
        spacing: run.spacing,
        font_size: run.font_size,
        color: run.color,
        font: run.font,
    });
    line(2, commands);
    if needs_opacity {
        commands.push(LineCommand::PopOpacity);
    }
}

fn effective_span_rel_offset(span_stack: &[usize], spans: &[SpanInfo]) -> (f32, f32) {
    let mut dx = 0.0_f32;
    let mut dy = 0.0_f32;
    for &idx in span_stack {
        dx += spans[idx].rel_dx;
        dy += spans[idx].rel_dy + spans[idx].alignment_dy;
    }
    (dx, dy)
}

fn span_cumulative_offset(span_idx: usize, spans: &[SpanInfo]) -> (f32, f32) {
    let mut dx = 0.0_f32;
    let mut dy = 0.0_f32;
    let mut cursor = Some(span_idx);
    let mut guard = 0usize;
    while let Some(idx) = cursor {
        if guard > spans.len() {
            break;
        }
        guard += 1;
        dx += spans[idx].rel_dx;
        dy += spans[idx].rel_dy + spans[idx].alignment_dy;
        cursor = spans[idx].parent_span;
    }
    (dx, dy)
}

fn effective_span_opacity(span_stack: &[usize], spans: &[SpanInfo]) -> f32 {
    let mut op = 1.0_f32;
    for &idx in span_stack {
        op *= spans[idx].opacity;
    }
    op.clamp(0.0, 1.0)
}

fn union_rect(a: Rect, b: Rect) -> Rect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (a.x + a.width).max(b.x + b.width);
    let y1 = (a.y + a.height).max(b.y + b.height);
    Rect::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
}

#[must_use]
pub(crate) fn sanitize_font_size(font_size: f32) -> f32 {
    if font_size.is_finite() && font_size >= 0.0 {
        font_size
    } else {
        16.0
    }
}

#[must_use]
pub(crate) fn sanitize_line_height(style: &ComputedStyle) -> f32 {
    let lh = sanitize_non_neg(style.line_height);
    if lh > 0.0 {
        lh
    } else {
        sanitize_font_size(style.font_size) * 1.25
    }
}
