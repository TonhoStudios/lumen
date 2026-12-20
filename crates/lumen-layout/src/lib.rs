#![forbid(unsafe_code)]

//! Block, inline, flexbox, grid, and table layout engine emitting DisplayLists
//! and AccessibilityTrees for Lumen.

mod a11y;
mod block;
mod border_sides;
mod clipping;
mod distribution;
mod flex;
mod grid;
mod grid_placement;
mod grid_tracks;
mod inline;
mod markers;
mod measured;
mod paint;
mod pseudo_positioned;
mod sticky;
mod svg;
mod table;
mod tree;

#[cfg(test)]
mod alignment_tests;
#[cfg(test)]
mod control_tests;
#[cfg(test)]
mod test_page;
#[cfg(test)]
mod tests;

use std::collections::HashMap;

use lumen_css::{ComputedStyle, PseudoElement};
use lumen_display::DisplayList;
pub use lumen_display::SharedPixels;
use lumen_dom::{Document, NodeId, NodeKind};
use lumen_error::LumenError;
use lumen_font::{Font, FontRegistry};
use lumen_limits::ResourceLimits;

pub use a11y::{build_accessibility_tree, AccessibilityNode, AccessibilityRole, AccessibilityTree};

use crate::block::build_root_layout;
use crate::paint::{
    compute_clip_metadata, compute_fixed_flags, compute_paint_order, compute_scroll_offsets,
    compute_tree_content_extents, emit_display_list,
};
use crate::tree::{
    apply_css_transforms, determine_canvas_background, sanitize_finite, BudgetTracker,
    InternalTree, LayoutReadCtx,
};

/// Decoded RGBA8 image asset supplied to layout for `<img>` sizing and painting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutImage {
    pub width: u32,
    pub height: u32,
    pub rgba_pixels: SharedPixels,
}

/// Viewport scroll offset in CSS/device-independent pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ViewportScroll {
    pub scroll_x: f32,
    pub scroll_y: f32,
}

/// Interactive state (focus, form values, checkboxes, container scroll, pseudo styles)
/// supplied to layout.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LayoutInteractionState {
    pub focused_node: Option<NodeId>,
    /// UTF-8 byte offsets (anchor, caret) in the focused textarea.
    pub text_selection: Option<(usize, usize)>,
    pub text_values: HashMap<NodeId, String>,
    pub checked_overrides: HashMap<NodeId, bool>,
    pub select_values: HashMap<NodeId, String>,
    pub scroll_offsets: HashMap<NodeId, ViewportScroll>,
    pub pseudo_styles: HashMap<(NodeId, PseudoElement), ComputedStyle>,
}

/// Result of hit-testing a point in page coordinates against [`LayoutTree`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HitTestResult {
    pub node_id: NodeId,
    pub box_index: usize,
    pub link_node_id: Option<NodeId>,
    pub link_href: Option<String>,
}

/// Axis-aligned CSS box-model rectangles for a single laid-out box.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BoxGeometry {
    pub content_rect: lumen_display::Rect,
    pub padding_rect: lumen_display::Rect,
    pub border_rect: lumen_display::Rect,
    pub margin_rect: lumen_display::Rect,
}

/// A laid-out box in [`LayoutTree`], optionally linked to a DOM [`NodeId`].
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutBox {
    pub node_id: Option<NodeId>,
    pub geometry: BoxGeometry,
    pub children: Vec<usize>,
}

/// Complete arena-backed layout tree produced for a DOM document and viewport.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LayoutTree {
    pub boxes: Vec<LayoutBox>,
    pub root: Option<usize>,
    pub content_width: f32,
    pub content_height: f32,
    #[doc(hidden)]
    pub paint_order: Vec<usize>,
    #[doc(hidden)]
    pub fixed_boxes: Vec<bool>,
    #[doc(hidden)]
    pub skip_pointer_hit: Vec<bool>,
    #[doc(hidden)]
    pub box_scroll_offsets: Vec<(f32, f32)>,
    #[doc(hidden)]
    pub parent_boxes: Vec<Option<usize>>,
    #[doc(hidden)]
    pub clip_boxes: Vec<bool>,
    #[doc(hidden)]
    pub css_clips: HashMap<usize, lumen_display::Rect>,
}

impl LayoutTree {
    /// Returns the total number of boxes in the layout tree.
    #[must_use]
    pub fn box_count(&self) -> usize {
        self.boxes.len()
    }

    /// Returns box indices in front-to-back-sorted paint order (back-to-front).
    #[must_use]
    pub fn paint_order(&self) -> &[usize] {
        &self.paint_order
    }

    /// Finds the first [`LayoutBox`] associated with `node_id`, if present.
    #[must_use]
    pub fn find_by_node(&self, node_id: NodeId) -> Option<&LayoutBox> {
        self.boxes.iter().find(|b| b.node_id == Some(node_id))
    }

    fn pointer_candidates(&self) -> impl Iterator<Item = (usize, &LayoutBox, NodeId)> {
        let order = &self.paint_order;
        (0..self.boxes.len()).rev().filter_map(move |pos| {
            let index = if order.len() == self.boxes.len() {
                order[pos]
            } else {
                pos
            };
            if self.skip_pointer_hit.get(index).copied().unwrap_or(false) {
                return None;
            }
            let layout_box = self.boxes.get(index)?;
            Some((index, layout_box, layout_box.node_id?))
        })
    }

    /// Hit-tests `(page_x, page_y)` in page coordinates against laid-out boxes
    /// in reverse paint order, resolving any enclosing `<a href="...">` link.
    #[must_use]
    pub fn hit_test(&self, doc: &Document, page_x: f32, page_y: f32) -> Option<HitTestResult> {
        if !page_x.is_finite() || !page_y.is_finite() {
            return None;
        }
        for (box_index, lbox, node_id) in self.pointer_candidates() {
            let r = lbox.geometry.border_rect;
            if r.width > 0.0
                && r.height > 0.0
                && page_x >= r.x
                && page_x < r.x + r.width
                && page_y >= r.y
                && page_y < r.y + r.height
                && self.within_clip_ancestors(box_index, 0.0, 0.0, page_x, page_y, false)
            {
                let (link_node_id, link_href) = find_enclosing_link(doc, node_id);
                return Some(HitTestResult {
                    node_id,
                    box_index,
                    link_node_id,
                    link_href,
                });
            }
        }
        None
    }

    /// Hit-tests `(vp_x, vp_y)` in viewport coordinates with `scroll` applied,
    /// properly keeping `Position::Fixed` boxes pinned to viewport coordinates
    /// while translating page-space boxes by `scroll`.
    #[must_use]
    pub fn hit_test_viewport(
        &self,
        doc: &Document,
        scroll: ViewportScroll,
        vp_x: f32,
        vp_y: f32,
    ) -> Option<HitTestResult> {
        if !vp_x.is_finite() || !vp_y.is_finite() {
            return None;
        }
        let sx = sanitize_finite(scroll.scroll_x);
        let sy = sanitize_finite(scroll.scroll_y);
        for (box_index, lbox, node_id) in self.pointer_candidates() {
            let is_fixed = self.fixed_boxes.get(box_index).copied().unwrap_or(false);
            let (ox, oy) = self
                .box_scroll_offsets
                .get(box_index)
                .copied()
                .unwrap_or((0.0, 0.0));
            let test_x = if is_fixed { vp_x + ox } else { vp_x + sx + ox };
            let test_y = if is_fixed { vp_y + oy } else { vp_y + sy + oy };
            let r = lbox.geometry.border_rect;
            if r.width > 0.0
                && r.height > 0.0
                && test_x >= r.x
                && test_x < r.x + r.width
                && test_y >= r.y
                && test_y < r.y + r.height
                && self.within_clip_ancestors(box_index, sx, sy, vp_x, vp_y, true)
            {
                let (link_node_id, link_href) = find_enclosing_link(doc, node_id);
                return Some(HitTestResult {
                    node_id,
                    box_index,
                    link_node_id,
                    link_href,
                });
            }
        }
        None
    }

    fn within_clip_ancestors(
        &self,
        box_index: usize,
        sx: f32,
        sy: f32,
        coord_x: f32,
        coord_y: f32,
        is_viewport_coords: bool,
    ) -> bool {
        let mut cur = Some(box_index);
        let mut steps = 0usize;
        let max_steps = self.boxes.len();
        while let Some(anc_idx) = cur {
            if steps >= max_steps {
                break;
            }
            steps += 1;
            let css_clip = self.css_clips.get(&anc_idx);
            let overflow =
                anc_idx != box_index && self.clip_boxes.get(anc_idx).copied().unwrap_or(false);
            if overflow || css_clip.is_some() {
                if let Some(anc_box) = self.boxes.get(anc_idx) {
                    let is_fixed = self.fixed_boxes.get(anc_idx).copied().unwrap_or(false);
                    let (ox, oy) = self
                        .box_scroll_offsets
                        .get(anc_idx)
                        .copied()
                        .unwrap_or((0.0, 0.0));
                    let (tx, ty) = if is_viewport_coords {
                        if is_fixed {
                            (coord_x + ox, coord_y + oy)
                        } else {
                            (coord_x + sx + ox, coord_y + sy + oy)
                        }
                    } else {
                        (coord_x, coord_y)
                    };
                    let outside = |r: &lumen_display::Rect| {
                        tx < r.x || tx >= r.x + r.width || ty < r.y || ty >= r.y + r.height
                    };
                    if css_clip.is_some_and(outside)
                        || (overflow && outside(&anc_box.geometry.padding_rect))
                    {
                        return false;
                    }
                }
            }
            cur = self.parent_boxes.get(anc_idx).copied().flatten();
        }
        true
    }
}

fn find_enclosing_link(doc: &Document, start: NodeId) -> (Option<NodeId>, Option<String>) {
    let mut cursor = Some(start);
    let mut steps = 0usize;
    let max_steps = doc.node_count();
    while let Some(cur) = cursor {
        if steps > max_steps {
            break;
        }
        steps += 1;
        if doc
            .tag_name(cur)
            .is_some_and(|tag| tag.eq_ignore_ascii_case("a"))
        {
            if let Some(NodeKind::Element(ref data)) = doc.node(cur).map(|n| &n.kind) {
                if let Some(href) = data.attr_value(doc.interner(), "href") {
                    if !href.is_empty() {
                        return (Some(cur), Some(href.to_owned()));
                    }
                }
            }
        }
        cursor = doc.composed_parent(cur);
    }
    (None, None)
}

/// Computes layout for `doc` using cascaded `styles` and `font` within the given
/// viewport dimensions, enforcing `limits` and emitting a [`DisplayList`].
pub fn layout_and_build_display_list(
    doc: &Document,
    styles: &[ComputedStyle],
    font: &Font,
    viewport_width: u32,
    viewport_height: u32,
    limits: &ResourceLimits,
) -> Result<(LayoutTree, DisplayList), LumenError> {
    let empty_images = HashMap::new();
    layout_with_images_and_scroll(
        doc,
        styles,
        font,
        &empty_images,
        viewport_width,
        viewport_height,
        ViewportScroll::default(),
        limits,
    )
}

/// Computes layout for `doc` with decoded `images` and `scroll` offset, producing a
/// page-space [`LayoutTree`] and a viewport-translated [`DisplayList`].
#[allow(clippy::too_many_arguments)]
pub fn layout_with_images_and_scroll(
    doc: &Document,
    styles: &[ComputedStyle],
    font: &Font,
    images: &HashMap<String, LayoutImage>,
    viewport_width: u32,
    viewport_height: u32,
    scroll: ViewportScroll,
    limits: &ResourceLimits,
) -> Result<(LayoutTree, DisplayList), LumenError> {
    let default_state = LayoutInteractionState::default();
    layout_with_state(
        doc,
        styles,
        font,
        images,
        viewport_width,
        viewport_height,
        scroll,
        &default_state,
        limits,
    )
}

/// Computes layout for `doc` with decoded `images`, `scroll` offset, and interactive
/// [`LayoutInteractionState`], producing a [`LayoutTree`] and [`DisplayList`].
#[allow(clippy::too_many_arguments)]
pub fn layout_with_state(
    doc: &Document,
    styles: &[ComputedStyle],
    font: &Font,
    images: &HashMap<String, LayoutImage>,
    viewport_width: u32,
    viewport_height: u32,
    scroll: ViewportScroll,
    state: &LayoutInteractionState,
    limits: &ResourceLimits,
) -> Result<(LayoutTree, DisplayList), LumenError> {
    let fonts = FontRegistry::new(font.clone());
    layout_with_state_and_fonts(
        doc,
        styles,
        &fonts,
        images,
        viewport_width,
        viewport_height,
        scroll,
        state,
        limits,
    )
}

/// Computes layout for `doc` with registered `@font-face` web [`FontRegistry`], decoded
/// `images`, `scroll` offset, and interactive [`LayoutInteractionState`].
#[allow(clippy::too_many_arguments)]
pub fn layout_with_state_and_fonts(
    doc: &Document,
    styles: &[ComputedStyle],
    fonts: &FontRegistry,
    images: &HashMap<String, LayoutImage>,
    viewport_width: u32,
    viewport_height: u32,
    scroll: ViewportScroll,
    state: &LayoutInteractionState,
    limits: &ResourceLimits,
) -> Result<(LayoutTree, DisplayList), LumenError> {
    let mut budget = BudgetTracker::new(limits);
    let ordinals = markers::ordinals(doc, styles, &mut budget);
    let marker_images = markers::images(styles, images, limits, &mut budget);
    let ctx = LayoutReadCtx {
        marker_images: &marker_images,
        ordinals: &ordinals,
        doc,
        styles,
        fonts,
        images,
        viewport_width: viewport_width as f32,
        viewport_height: viewport_height as f32,
        state,
    };

    let canvas_bg = determine_canvas_background(&ctx);
    let mut internal_tree = InternalTree::default();

    build_root_layout(&ctx, &mut internal_tree, &mut budget);
    sticky::resolve(
        &mut internal_tree,
        scroll,
        (ctx.viewport_width, ctx.viewport_height),
    );
    tree::resolve_percent_radii(&mut internal_tree);
    apply_css_transforms(&mut internal_tree);
    clipping::resolve(&mut internal_tree);

    let (content_width, content_height) = compute_tree_content_extents(&internal_tree);
    let paint_order = compute_paint_order(&internal_tree);
    let fixed_boxes = compute_fixed_flags(&internal_tree);
    let box_scroll_offsets = compute_scroll_offsets(&internal_tree);
    let (parent_boxes, clip_boxes) = compute_clip_metadata(&internal_tree);
    let display_list = emit_display_list(
        doc,
        styles,
        &internal_tree,
        fonts,
        images,
        viewport_width,
        viewport_height,
        scroll,
        canvas_bg,
        limits,
    )?;

    // Only skip the box itself. A descendant may opt back in, and its
    // ancestors still participate in clipping and DOM event propagation.
    let skip_pointer_hit = internal_tree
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
        boxes: internal_tree.boxes,
        root: internal_tree.root,
        content_width,
        content_height,
        paint_order,
        fixed_boxes,
        skip_pointer_hit,
        box_scroll_offsets,
        parent_boxes,
        clip_boxes,
        css_clips: internal_tree.css_clips,
    };

    Ok((layout_tree, display_list))
}

/// Rasterizes an `<svg>` element from `doc` into a bounded [`LayoutImage`] at its intrinsic
/// dimensions. Returns `None` if dimensions exceed `limits`.
#[must_use]
pub fn rasterize_svg_document(
    doc: &Document,
    svg_id: NodeId,
    limits: &ResourceLimits,
) -> Option<LayoutImage> {
    try_rasterize_svg_document(doc, svg_id, limits).ok()
}

/// Like [`rasterize_svg_document`], retaining the dimension error for diagnostics.
pub fn try_rasterize_svg_document(
    doc: &Document,
    svg_id: NodeId,
    limits: &ResourceLimits,
) -> Result<LayoutImage, LumenError> {
    paint::rasterize_svg_document(doc, svg_id, limits)
}
