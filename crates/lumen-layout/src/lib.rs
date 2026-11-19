#![forbid(unsafe_code)]

//! Block, inline, and flexbox layout engine emitting DisplayLists for Lumen.

mod block;
mod flex;
mod inline;
mod paint;
mod tree;

#[cfg(test)]
mod tests;

use std::collections::HashMap;

use lumen_css::ComputedStyle;
use lumen_display::DisplayList;
use lumen_dom::{Document, NodeId, NodeKind};
use lumen_error::LumenError;
use lumen_font::Font;
use lumen_limits::ResourceLimits;

use crate::block::build_root_layout;
use crate::paint::{compute_tree_content_extents, emit_display_list};
use crate::tree::{determine_canvas_background, BudgetTracker, InternalTree, LayoutReadCtx};

/// Decoded RGBA8 image asset supplied to layout for `<img>` sizing and painting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutImage {
    pub width: u32,
    pub height: u32,
    pub rgba_pixels: Vec<u8>,
}

/// Viewport scroll offset in CSS/device-independent pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ViewportScroll {
    pub scroll_x: f32,
    pub scroll_y: f32,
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
}

impl LayoutTree {
    /// Returns the total number of boxes in the layout tree.
    #[must_use]
    pub fn box_count(&self) -> usize {
        self.boxes.len()
    }

    /// Finds the first [`LayoutBox`] associated with `node_id`, if present.
    #[must_use]
    pub fn find_by_node(&self, node_id: NodeId) -> Option<&LayoutBox> {
        self.boxes.iter().find(|b| b.node_id == Some(node_id))
    }

    /// Hit-tests `(page_x, page_y)` in page coordinates against laid-out boxes
    /// in reverse paint order, resolving any enclosing `<a href="...">` link.
    #[must_use]
    pub fn hit_test(&self, doc: &Document, page_x: f32, page_y: f32) -> Option<HitTestResult> {
        if !page_x.is_finite() || !page_y.is_finite() {
            return None;
        }
        for (box_index, lbox) in self.boxes.iter().enumerate().rev() {
            let Some(node_id) = lbox.node_id else {
                continue;
            };
            let r = lbox.geometry.border_rect;
            if r.width > 0.0
                && r.height > 0.0
                && page_x >= r.x
                && page_x < r.x + r.width
                && page_y >= r.y
                && page_y < r.y + r.height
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
        cursor = doc.node(cur).and_then(|n| n.parent);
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
    let ctx = LayoutReadCtx {
        doc,
        styles,
        font,
        images,
        viewport_width: viewport_width as f32,
        viewport_height: viewport_height as f32,
    };

    let canvas_bg = determine_canvas_background(&ctx);
    let mut budget = BudgetTracker::new(limits);
    let mut internal_tree = InternalTree::default();

    build_root_layout(&ctx, &mut internal_tree, &mut budget);

    let (content_width, content_height) = compute_tree_content_extents(&internal_tree);
    let display_list = emit_display_list(
        &internal_tree,
        font,
        images,
        viewport_width,
        viewport_height,
        scroll,
        canvas_bg,
        limits,
    )?;

    let layout_tree = LayoutTree {
        boxes: internal_tree.boxes,
        root: internal_tree.root,
        content_width,
        content_height,
    };

    Ok((layout_tree, display_list))
}
