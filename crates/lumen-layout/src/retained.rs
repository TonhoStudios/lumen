//! Layout kept from one frame to the next.
//!
//! Laying a page out costs far more than drawing the part of it on screen, and does not depend
//! on the viewport's scroll offset. [`layout_page`] gives, with the first frame, what painting
//! needs of the layout ([`RetainedLayout`]); while nothing the layout was computed from
//! changes, [`scroll_page`] draws the next frames from it.

use lumen_css::{ComputedStyle, Display};
use lumen_display::{Color, DisplayList, Rect};
use lumen_dom::NodeId;
use lumen_error::LumenError;

use crate::block::build_root_layout;
use crate::document_order::DocumentOrder;
use crate::paint::{
    compute_clip_metadata, compute_fixed_flags, compute_paint_order, compute_scroll_offsets,
    compute_tree_content_extents, emit_display_list,
};
use crate::sticky::StickyLayout;
use crate::transforms::bounding_rects;
use crate::tree::{
    apply_css_transforms, determine_canvas_background, is_out_of_flow, resolve_percent_radii,
    BudgetTracker, InternalBoxData, InternalTree, LayoutReadCtx,
};
use crate::{
    clipping, markers, stacking, LayoutInteractionState, LayoutTree, PageInputs, PaintCache,
    ViewportScroll,
};

/// What painting needs of a layout besides its [`LayoutTree`], to draw it at another scroll
/// offset with [`scroll_page`].
#[derive(Debug)]
pub struct RetainedLayout {
    /// Paint data of each box of the tree.
    internal: Vec<InternalBoxData>,
    sticky: StickyLayout,
    canvas_background: Color,
    viewport: (u32, u32),
}

/// The boxes of a page, where they are drawn at `scroll`.
fn place_boxes(
    ctx: &LayoutReadCtx<'_>,
    scroll: ViewportScroll,
    budget: &mut BudgetTracker,
) -> (InternalTree, StickyLayout) {
    let mut tree = InternalTree::default();
    build_root_layout(ctx, &mut tree, budget);
    for (layout_box, data) in tree.boxes.iter().zip(&mut tree.internal) {
        if let Some(node) = layout_box.node_id {
            data.document_order = ctx.document_order.of_node(node);
        }
    }
    tree.viewport = (ctx.viewport_width, ctx.viewport_height);
    stacking::record_written_places(ctx.doc, &mut tree, |node| {
        is_out_of_flow(ctx.style_of(node))
    });
    let mut sticky = StickyLayout::new(&mut tree);
    resolve_percent_radii(&mut tree);
    apply_css_transforms(&mut tree);
    clipping::resolve(&mut tree);
    sticky.record_positions(&mut tree);
    sticky.place(&mut tree, scroll, (ctx.viewport_width, ctx.viewport_height));
    (tree, sticky)
}

/// Where the elements of a page are, from [`measure_page`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MeasuredPage {
    /// The border box of each element.
    pub border_boxes: Vec<(NodeId, Rect)>,
    /// See [`LayoutTree::transformed_bounds`].
    pub transformed_bounds: Vec<(NodeId, Rect)>,
    /// Content boxes of query-container elements (`container-type: inline-size | size`).
    pub container_boxes: Vec<(NodeId, Rect)>,
}

/// Lays a page out without drawing it, and gives the border box of each element: what
/// [`layout_page`] would give with the same arguments.
#[must_use]
pub fn measure_page(
    inputs: &PageInputs<'_>,
    viewport: (u32, u32),
    scroll: ViewportScroll,
    state: &LayoutInteractionState,
) -> MeasuredPage {
    let mut budget = BudgetTracker::new(inputs.limits);
    let ordinals = markers::ordinals(inputs.doc, inputs.styles, &mut budget);
    let marker_images = markers::images(inputs.styles, inputs.images, inputs.limits, &mut budget);
    let document_order = DocumentOrder::new(inputs.doc, inputs.styles);
    let ctx = LayoutReadCtx {
        document_order: &document_order,
        marker_images: &marker_images,
        ordinals: &ordinals,
        doc: inputs.doc,
        styles: inputs.styles,
        fonts: inputs.fonts,
        images: inputs.images,
        viewport_width: viewport.0 as f32,
        viewport_height: viewport.1 as f32,
        state,
    };
    let (tree, _) = place_boxes(&ctx, scroll, &mut budget);
    let border_boxes = tree
        .boxes
        .iter()
        .filter_map(|item| Some((item.node_id?, item.geometry.border_rect)))
        .collect();
    let container_boxes = tree
        .boxes
        .iter()
        .filter_map(|item| {
            let node = item.node_id?;
            inputs
                .styles
                .get(node.0 as usize)?
                .container
                .is_container()
                .then_some((node, item.geometry.content_rect))
        })
        .collect();
    MeasuredPage {
        border_boxes,
        transformed_bounds: bounding_rects(&tree.boxes, tree.root, &tree.transforms),
        container_boxes,
    }
}

/// Lays a page out and draws it at `scroll`. `cache` keeps computed pixels between the frames
/// of one page.
pub fn layout_page(
    inputs: &PageInputs<'_>,
    viewport: (u32, u32),
    scroll: ViewportScroll,
    state: &LayoutInteractionState,
    cache: &mut PaintCache,
) -> Result<(LayoutTree, DisplayList, RetainedLayout), LumenError> {
    let mut budget = BudgetTracker::new(inputs.limits);
    let ordinals = markers::ordinals(inputs.doc, inputs.styles, &mut budget);
    let marker_images = markers::images(inputs.styles, inputs.images, inputs.limits, &mut budget);
    let document_order = DocumentOrder::new(inputs.doc, inputs.styles);
    let ctx = LayoutReadCtx {
        document_order: &document_order,
        marker_images: &marker_images,
        ordinals: &ordinals,
        doc: inputs.doc,
        styles: inputs.styles,
        fonts: inputs.fonts,
        images: inputs.images,
        viewport_width: viewport.0 as f32,
        viewport_height: viewport.1 as f32,
        state,
    };

    let canvas_background = determine_canvas_background(&ctx);
    let (tree, sticky) = place_boxes(&ctx, scroll, &mut budget);

    // The document or its styles may have changed since the last layout.
    cache.forget_drawings();
    let display_list = emit_display_list(
        inputs,
        &tree,
        viewport,
        scroll,
        canvas_background,
        &sticky.stuck_to_viewport(),
        cache,
    )?;

    let (content_width, content_height) = compute_tree_content_extents(&tree);
    let paint_order = compute_paint_order(&tree);
    let fixed_boxes = compute_fixed_flags(&tree);
    let box_scroll_offsets = compute_scroll_offsets(&tree);
    let (parent_boxes, clip_boxes) = compute_clip_metadata(&tree);
    // Only skip the box itself. A descendant may opt back in, and its
    // ancestors still participate in clipping and DOM event propagation.
    let skip_pointer_hit = tree
        .boxes
        .iter()
        .map(|b| {
            b.node_id.is_some_and(|id| {
                let style = ctx.style_of(id);
                !style.pointer_events || style.visibility != lumen_css::Visibility::Visible
            })
        })
        .collect();
    let layout_tree = LayoutTree {
        boxes: tree.boxes,
        root: tree.root,
        content_width,
        content_height,
        paint_order,
        fixed_boxes,
        skip_pointer_hit,
        box_scroll_offsets,
        parent_boxes,
        clip_boxes,
        css_clips: tree.css_clips,
        transforms: tree.transforms,
    };
    let retained = RetainedLayout {
        internal: tree.internal,
        sticky,
        canvas_background,
        viewport,
    };
    Ok((layout_tree, display_list, retained))
}

/// Draws at `scroll` a page laid out before by [`layout_page`], moving its sticky boxes in
/// `layout_tree`. `inputs` must be the ones the layout was computed from; only the pixels of
/// images and canvases may have changed.
pub fn scroll_page(
    inputs: &PageInputs<'_>,
    layout_tree: &mut LayoutTree,
    retained: &mut RetainedLayout,
    scroll: ViewportScroll,
    cache: &mut PaintCache,
) -> Result<DisplayList, LumenError> {
    // Painting reads the boxes and their paint data as one tree.
    let mut tree = InternalTree {
        boxes: std::mem::take(&mut layout_tree.boxes),
        internal: std::mem::take(&mut retained.internal),
        css_clips: std::mem::take(&mut layout_tree.css_clips),
        transforms: std::mem::take(&mut layout_tree.transforms),
        root: layout_tree.root,
        sticky: Vec::new(),
        viewport: (retained.viewport.0 as f32, retained.viewport.1 as f32),
    };
    let viewport = retained.viewport;
    if retained
        .sticky
        .place(&mut tree, scroll, (viewport.0 as f32, viewport.1 as f32))
    {
        (layout_tree.content_width, layout_tree.content_height) =
            compute_tree_content_extents(&tree);
    }
    let display_list = emit_display_list(
        inputs,
        &tree,
        viewport,
        scroll,
        retained.canvas_background,
        &retained.sticky.stuck_to_viewport(),
        cache,
    );
    layout_tree.boxes = tree.boxes;
    layout_tree.css_clips = tree.css_clips;
    layout_tree.transforms = tree.transforms;
    retained.internal = tree.internal;
    display_list
}

/// Gives the boxes of `nodes` the opacity their style in `styles` has now, for a frame whose
/// styles changed only there and only in `opacity` (a fade), so that it draws the kept layout
/// instead of laying the page out again. Opacity changes no size or position; it only decides
/// what makes a stacking context, so the order of the boxes for hit testing is computed again.
///
/// Returns `false`, changing nothing, when a node lays out in a line (`display: inline`): its
/// opacity is part of the line's drawing then, which only a new layout makes.
pub fn restyle_opacity(
    layout_tree: &mut LayoutTree,
    retained: &mut RetainedLayout,
    styles: &[ComputedStyle],
    nodes: &[NodeId],
) -> bool {
    let style_of = |node: NodeId| styles.get(node.0 as usize);
    if nodes
        .iter()
        .any(|&node| style_of(node).is_none_or(|style| style.display == Display::Inline))
    {
        return false;
    }
    if layout_tree.boxes.len() != retained.internal.len() {
        return false;
    }
    let mut changed = false;
    for (layout_box, data) in layout_tree.boxes.iter().zip(retained.internal.iter_mut()) {
        let Some(node) = layout_box.node_id.filter(|node| nodes.contains(node)) else {
            continue;
        };
        let Some(style) = style_of(node) else {
            continue;
        };
        // As the box was given its opacity when it was laid out.
        let opacity = if style.opacity.is_finite() {
            style.opacity.clamp(0.0, 1.0)
        } else {
            1.0
        };
        if data.paint.opacity != opacity {
            data.paint.opacity = opacity;
            changed = true;
        }
    }
    if changed {
        let tree = InternalTree {
            boxes: std::mem::take(&mut layout_tree.boxes),
            internal: std::mem::take(&mut retained.internal),
            css_clips: std::mem::take(&mut layout_tree.css_clips),
            transforms: std::mem::take(&mut layout_tree.transforms),
            root: layout_tree.root,
            sticky: Vec::new(),
            viewport: (retained.viewport.0 as f32, retained.viewport.1 as f32),
        };
        layout_tree.paint_order = compute_paint_order(&tree);
        layout_tree.boxes = tree.boxes;
        layout_tree.css_clips = tree.css_clips;
        layout_tree.transforms = tree.transforms;
        retained.internal = tree.internal;
    }
    true
}
