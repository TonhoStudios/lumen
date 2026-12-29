#![forbid(unsafe_code)]

//! Block, inline, flexbox, grid, and table layout engine emitting DisplayLists
//! and AccessibilityTrees for Lumen.

mod a11y;
mod block;
mod border_sides;
mod clipping;
mod distribution;
mod document_order;
mod flex;
mod grid;
mod grid_placement;
mod grid_tracks;
mod image;
mod inline;
mod markers;
mod measured;
mod paint;
mod pseudo_items;
mod pseudo_positioned;
mod retained;
mod stacking;
mod sticky;
mod svg;
mod table;
mod transforms;
mod tree;

#[cfg(test)]
mod alignment_tests;
#[cfg(test)]
mod compat_tests;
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
pub use retained::{
    layout_page, measure_page, restyle_opacity, scroll_page, MeasuredPage, RetainedLayout,
};

pub use a11y::{build_accessibility_tree, AccessibilityNode, AccessibilityRole, AccessibilityTree};

use crate::transforms::Pointer;
use crate::tree::sanitize_finite;

pub use image::{DecodedPixels, ImageDecoder, LayoutImage};
pub use paint::PaintCache;
pub use transforms::BoxTransforms;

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

/// What laying out and painting a page reads.
#[derive(Clone, Copy)]
pub struct PageInputs<'a> {
    pub doc: &'a Document,
    /// Computed styles by node.
    pub styles: &'a [ComputedStyle],
    pub fonts: &'a FontRegistry,
    pub images: &'a HashMap<String, LayoutImage>,
    pub limits: &'a ResourceLimits,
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
    #[doc(hidden)]
    pub transforms: BoxTransforms,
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

    /// The upright rectangle, in page coordinates, around where the border box of each element
    /// that is transformed (other than just moved) or inside such an element shows. Other
    /// elements show where [`BoxGeometry::border_rect`] says.
    #[must_use]
    pub fn transformed_bounds(&self) -> Vec<(NodeId, lumen_display::Rect)> {
        transforms::bounding_rects(&self.boxes, self.root, &self.transforms)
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
        self.hit_test_pointer(doc, Pointer::new(self, (page_x, page_y), None))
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
        self.hit_test_pointer(doc, Pointer::new(self, (vp_x, vp_y), Some((sx, sy))))
    }

    fn hit_test_pointer(&self, doc: &Document, mut pointer: Pointer<'_>) -> Option<HitTestResult> {
        for (box_index, lbox, node_id) in self.pointer_candidates() {
            let r = lbox.geometry.border_rect;
            if r.width > 0.0
                && r.height > 0.0
                && pointer.over(box_index).is_some_and(|at| contains(&r, at))
                && self.within_clip_ancestors(box_index, &mut pointer)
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

    fn within_clip_ancestors(&self, box_index: usize, pointer: &mut Pointer<'_>) -> bool {
        let mut cur = Some(box_index);
        // Bounded by the tree: each step goes to a parent.
        for _ in 0..self.boxes.len() {
            let Some(anc_idx) = cur else { break };
            let css_clip = self.css_clips.get(&anc_idx);
            let overflow =
                anc_idx != box_index && self.clip_boxes.get(anc_idx).copied().unwrap_or(false);
            if overflow || css_clip.is_some() {
                if let Some(anc_box) = self.boxes.get(anc_idx) {
                    let Some(at) = pointer.over(anc_idx) else {
                        return false;
                    };
                    if css_clip.is_some_and(|clip| !contains(clip, at))
                        || (overflow && !contains(&anc_box.geometry.padding_rect, at))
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

fn contains(r: &lumen_display::Rect, (x, y): (f32, f32)) -> bool {
    x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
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
    let inputs = PageInputs {
        doc,
        styles,
        fonts,
        images,
        limits,
    };
    let viewport = (viewport_width, viewport_height);
    let mut cache = PaintCache::default();
    let (tree, list, _) = layout_page(&inputs, viewport, scroll, state, &mut cache)?;
    Ok((tree, list))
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
