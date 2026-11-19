#![forbid(unsafe_code)]

//! Block, inline, and flexbox layout engine emitting DisplayLists for Lumen.

mod block;
mod flex;
mod inline;
mod paint;
mod tree;

#[cfg(test)]
mod tests;

use lumen_css::ComputedStyle;
use lumen_display::DisplayList;
use lumen_dom::{Document, NodeId};
use lumen_error::LumenError;
use lumen_font::Font;
use lumen_limits::ResourceLimits;

use crate::block::build_root_layout;
use crate::paint::{compute_tree_content_extents, emit_display_list};
use crate::tree::{determine_canvas_background, BudgetTracker, InternalTree, LayoutReadCtx};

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
    let ctx = LayoutReadCtx {
        doc,
        styles,
        font,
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
        viewport_width,
        viewport_height,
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
