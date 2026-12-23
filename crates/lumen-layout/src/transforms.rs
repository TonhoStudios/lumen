//! Where CSS transforms put boxes.
//!
//! A `transform` that only moves its box moves the laid-out rectangles. Any other leaves them
//! as they are and keeps a matrix aside, so that everything measured inside the box stays an
//! upright rectangle; what has to know where the box shows goes through the matrix.

use std::collections::HashMap;

use lumen_display::{Affine, Rect};
use lumen_dom::NodeId;

use crate::{LayoutBox, LayoutTree};

/// The matrices of the transformed boxes, by box index, in coordinates measured from the top
/// left corner of the border box. Empty for nearly every page.
pub type BoxTransforms = HashMap<usize, Affine>;

/// The transform of the box `idx` in the coordinates of the tree.
fn own_matrix(boxes: &[LayoutBox], transforms: &BoxTransforms, idx: usize) -> Option<Affine> {
    let corner = boxes.get(idx)?.geometry.border_rect;
    let matrix = transforms.get(&idx)?;
    Some(matrix.at(f64::from(corner.x), f64::from(corner.y)))
}

/// Every box that is transformed or inside a transformed one, with the matrix that takes its
/// rectangles to where they show on the page. Container scroll offsets do not count.
pub(crate) fn placed_by_transforms(
    boxes: &[LayoutBox],
    root: Option<usize>,
    transforms: &BoxTransforms,
) -> Vec<(usize, Affine)> {
    let mut placed = Vec::new();
    if transforms.is_empty() {
        return placed;
    }
    let mut stack: Vec<(usize, Option<Affine>)> =
        root.map(|root| (root, None)).into_iter().collect();
    // Each box is visited once; the bound guards against a bad tree.
    for _ in 0..boxes.len() {
        let Some((idx, around)) = stack.pop() else {
            break;
        };
        let own = own_matrix(boxes, transforms, idx);
        let total = match (around, own) {
            (Some(around), Some(own)) => Some(around.then_inner(own)),
            (around, own) => around.or(own),
        };
        if let Some(total) = total {
            placed.push((idx, total));
        }
        if let Some(layout_box) = boxes.get(idx) {
            stack.extend(layout_box.children.iter().map(|&child| (child, total)));
        }
    }
    placed
}

/// The upright rectangle around the border box of each element that is transformed or inside
/// a transformed one, where it shows on the page.
pub(crate) fn bounding_rects(
    boxes: &[LayoutBox],
    root: Option<usize>,
    transforms: &BoxTransforms,
) -> Vec<(NodeId, Rect)> {
    placed_by_transforms(boxes, root, transforms)
        .into_iter()
        .filter_map(|(idx, matrix)| {
            let layout_box = boxes.get(idx)?;
            let rect = matrix.map_rect(layout_box.geometry.border_rect);
            Some((layout_box.node_id?, finite_rect(rect)))
        })
        .collect()
}

/// `rect` with zeros in place of numbers too large to tell.
fn finite_rect(rect: Rect) -> Rect {
    let finite = |value: f32| if value.is_finite() { value } else { 0.0 };
    Rect::new(
        finite(rect.x),
        finite(rect.y),
        finite(rect.width),
        finite(rect.height),
    )
}

/// The pointer as the boxes of a tree see it.
pub(crate) struct Pointer<'a> {
    tree: &'a LayoutTree,
    at: (f32, f32),
    /// The viewport's scroll offset, for a point in viewport coordinates; `None` for one in
    /// page coordinates, where scrolled containers do not count either.
    scroll: Option<(f32, f32)>,
    /// The point inside each transformed box asked about; `None` where nothing shows.
    inside: HashMap<usize, Option<(f64, f64)>>,
}

impl<'a> Pointer<'a> {
    pub(crate) fn new(tree: &'a LayoutTree, at: (f32, f32), scroll: Option<(f32, f32)>) -> Self {
        Self {
            tree,
            at,
            scroll,
            inside: HashMap::new(),
        }
    }

    fn container_scroll(&self, idx: usize) -> (f32, f32) {
        if self.scroll.is_none() {
            return (0.0, 0.0);
        }
        let offsets = &self.tree.box_scroll_offsets;
        offsets.get(idx).copied().unwrap_or((0.0, 0.0))
    }

    /// The point against the rectangles of a box that no transform touches.
    fn untransformed(&self, idx: usize) -> (f32, f32) {
        let is_fixed = self.tree.fixed_boxes.get(idx).copied().unwrap_or(false);
        let (sx, sy) = self.scroll.filter(|_| !is_fixed).unwrap_or((0.0, 0.0));
        let (ox, oy) = self.container_scroll(idx);
        (self.at.0 + sx + ox, self.at.1 + sy + oy)
    }

    /// The point against the rectangles of the box `idx`, or `None` when a transform flattens
    /// the box.
    pub(crate) fn over(&mut self, idx: usize) -> Option<(f32, f32)> {
        if self.tree.transforms.is_empty() {
            return Some(self.untransformed(idx));
        }
        // The transformed boxes around this one, up to one already known.
        let mut chain = Vec::new();
        let mut frame = None;
        let mut cursor = Some(idx);
        for _ in 0..self.tree.boxes.len() {
            let Some(at) = cursor else { break };
            if let Some(point) = self.inside.get(&at) {
                frame = Some((at, *point));
                break;
            }
            if self.tree.transforms.contains_key(&at) {
                chain.push(at);
            }
            cursor = self.tree.parent_boxes.get(at).copied().flatten();
        }
        for &transformed in chain.iter().rev() {
            let own = own_matrix(&self.tree.boxes, &self.tree.transforms, transformed);
            let point = self
                .seen_from(frame, transformed)
                .zip(own.and_then(Affine::inverse))
                .map(|((x, y), back)| back.apply(x, y));
            self.inside.insert(transformed, point);
            frame = Some((transformed, point));
        }
        self.seen_from(frame, idx)
            .map(|(x, y)| (x as f32, y as f32))
    }

    /// The point for the box `idx`, given the innermost transformed box around it and the point
    /// inside that one.
    fn seen_from(
        &self,
        frame: Option<(usize, Option<(f64, f64)>)>,
        idx: usize,
    ) -> Option<(f64, f64)> {
        let Some((around, point)) = frame else {
            let (x, y) = self.untransformed(idx);
            return Some((f64::from(x), f64::from(y)));
        };
        let (from, to) = (self.container_scroll(around), self.container_scroll(idx));
        point.map(|(x, y)| (x + f64::from(to.0 - from.0), y + f64::from(to.1 - from.1)))
    }
}
