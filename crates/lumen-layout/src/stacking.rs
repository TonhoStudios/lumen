//! The stacking context of absolutely positioned and fixed boxes (CSS 2.2, Appendix E).
//!
//! Such a box hangs in the box tree under its containing block, which may lie outside the
//! stacking context its element is written in: the backdrop of a dialog is `position: fixed`,
//! so it hangs under the root, while the `z-index` of the dialog around it says what it covers.
//! [`Adoptions`] tells which stacking context paints each of these boxes.

use std::collections::HashMap;

use lumen_dom::{Document, NodeId};

use crate::paint::effective_z_index;
use crate::tree::{InternalTree, PaintStyle};

/// Notes for each box laid out away from its place in the document the box it is written in.
pub(crate) fn record_written_places(
    doc: &Document,
    tree: &mut InternalTree,
    is_out_of_flow: impl Fn(NodeId) -> bool,
) {
    let mut box_of: HashMap<NodeId, usize> = HashMap::with_capacity(tree.boxes.len());
    for (idx, layout_box) in tree.boxes.iter().enumerate() {
        if let Some(node) = layout_box.node_id {
            box_of.entry(node).or_insert(idx);
        }
    }
    for (layout_box, data) in tree.boxes.iter().zip(&mut tree.internal) {
        let mut around = match layout_box.node_id {
            Some(node) if is_out_of_flow(node) => doc.composed_parent(node),
            Some(_) => None,
            None => data.pseudo_owner,
        };
        // Elements without a box, such as `display: contents`, are passed over. Bounded by the
        // depth of the document.
        while let Some(node) = around {
            if let Some(&idx) = box_of.get(&node) {
                data.written_in = Some(idx);
                break;
            }
            around = doc.composed_parent(node);
        }
    }
}

/// Which boxes are painted by another stacking context than the one they hang in.
#[derive(Debug, Default)]
pub(crate) struct Adoptions {
    painter: HashMap<usize, usize>,
    adopted: HashMap<usize, Vec<usize>>,
}

impl Adoptions {
    pub(crate) fn new(tree: &InternalTree) -> Self {
        let mut found = Self::default();
        if tree.internal.iter().all(|data| data.written_in.is_none()) {
            return found;
        }
        let mut parents = vec![None; tree.boxes.len()];
        for (idx, layout_box) in tree.boxes.iter().enumerate() {
            for &child in &layout_box.children {
                if let Some(parent) = parents.get_mut(child) {
                    *parent = Some(idx);
                }
            }
        }
        for (idx, data) in tree.internal.iter().enumerate() {
            let (Some(written_in), Some(hangs_in)) =
                (data.written_in, parents.get(idx).copied().flatten())
            else {
                continue;
            };
            if let Some(painter) = painter_of(tree, &parents, idx, written_in, hangs_in) {
                found.painter.insert(idx, painter);
                found.adopted.entry(painter).or_default().push(idx);
            }
        }
        found
    }

    /// The box whose stacking context paints `idx`, when it is not the one `idx` hangs in.
    pub(crate) fn painter(&self, idx: usize) -> Option<usize> {
        self.painter.get(&idx).copied()
    }

    /// The boxes that `painter` paints though they hang elsewhere.
    pub(crate) fn adopted_by(&self, painter: usize) -> &[usize] {
        self.adopted.get(&painter).map_or(&[], Vec::as_slice)
    }
}

/// The innermost stacking context between the place `idx` is written in and the box it hangs
/// in. One inside a box that clips does not count when `idx` escapes that clip: it cannot be
/// painted from within.
fn painter_of(
    tree: &InternalTree,
    parents: &[Option<usize>],
    idx: usize,
    written_in: usize,
    hangs_in: usize,
) -> Option<usize> {
    let mut painter = None;
    let mut at = written_in;
    // Each step goes up in the document, so the walk ends; the bound guards against a bad tree.
    for _ in 0..tree.boxes.len() {
        if at == hangs_in {
            return painter;
        }
        let data = tree.internal.get(at)?;
        if clips_away(tree, at, idx) {
            painter = None;
        } else if painter.is_none() && traps_descendants(&data.paint) {
            painter = Some(at);
        }
        at = data
            .written_in
            .or_else(|| parents.get(at).copied().flatten())?;
    }
    None
}

/// Whether painting `idx` inside the box `at` could cut it. A fixed box that covers the
/// viewport, as scrolling dialogs do, cuts nothing off a fixed box in it.
fn clips_away(tree: &InternalTree, at: usize, idx: usize) -> bool {
    let (Some(data), Some(layout_box)) = (tree.internal.get(at), tree.boxes.get(at)) else {
        return true;
    };
    if tree.css_clips.contains_key(&at) {
        return true;
    }
    if !data.paint.overflow_clips {
        return false;
    }
    let is_fixed = |idx: usize| {
        tree.internal
            .get(idx)
            .is_some_and(|data| data.paint.fixed_to_viewport)
    };
    let rect = layout_box.geometry.padding_rect;
    let (width, height) = tree.viewport;
    let covers_viewport = rect.x <= 0.0
        && rect.y <= 0.0
        && rect.x + rect.width >= width
        && rect.y + rect.height >= height;
    !(covers_viewport && is_fixed(at) && is_fixed(idx))
}

/// Whether the `z-index` of all the descendants of a box counts only inside it. Unlike
/// [`crate::paint::creates_stacking_context`], leaves out the boxes that only clip, which are
/// painted as a group but do not order the positioned boxes in them.
fn traps_descendants(paint: &PaintStyle) -> bool {
    effective_z_index(paint) != 0
        || paint.fixed_to_viewport
        || paint.is_sticky
        || paint.isolate
        || paint.opacity < 1.0 - 1e-6
        || !paint.transform.is_identity()
}
