//! Sticky positioning (`position: sticky`).
//!
//! A sticky box is laid out in normal flow. Once every box has its place, it moves just
//! enough to keep its `top`, `right`, `bottom` and `left` insets from the edges of its
//! scrollport (the nearest ancestor that clips its overflow, or else the viewport), without
//! leaving the content box of its containing block.

use lumen_css::Dimension;
use lumen_display::Rect;

use crate::tree::{resolve_dimension, shift_box_subtree_recursive, InternalTree};
use crate::ViewportScroll;

/// A sticky box and its `top`, `right`, `bottom` and `left` insets.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StickyBox {
    pub box_idx: usize,
    pub insets: [Dimension; 4],
}

/// Moves every sticky box for the viewport `scroll` and size.
pub(crate) fn resolve(tree: &mut InternalTree, scroll: ViewportScroll, viewport: (f32, f32)) {
    if tree.sticky.is_empty() {
        return;
    }
    let parents = parents(tree);
    let depth = |mut idx: usize| {
        let mut depth = 0usize;
        while let Some(parent) = parents[idx] {
            depth += 1;
            idx = parent;
            if depth > parents.len() {
                break;
            }
        }
        depth
    };
    // Outer sticky boxes move first, taking the boxes inside them along.
    let mut sticky = std::mem::take(&mut tree.sticky);
    sticky.sort_by_cached_key(|s| depth(s.box_idx));
    let viewport_rect = Rect::new(
        finite(scroll.scroll_x),
        finite(scroll.scroll_y),
        viewport.0,
        viewport.1,
    );
    for entry in &sticky {
        let Some(parent) = parents.get(entry.box_idx).copied().flatten() else {
            continue;
        };
        let port = scrollport(tree, &parents, entry.box_idx).unwrap_or(viewport_rect);
        let containing = tree.boxes[parent].geometry.content_rect;
        let border = tree.boxes[entry.box_idx].geometry.border_rect;
        // Percentages are of the scrollport: its height for `top` and `bottom`, its width
        // for `right` and `left`.
        let inset = |side: usize| {
            let reference = if matches!(side, 0 | 2) {
                port.height
            } else {
                port.width
            };
            resolve_dimension(entry.insets[side], Some(reference))
        };
        let (top, right, bottom, left) = (inset(0), inset(1), inset(2), inset(3));
        let dy = offset(
            (border.y, border.y + border.height),
            (port.y, port.y + port.height),
            (containing.y, containing.y + containing.height),
            top,
            bottom,
        );
        let dx = offset(
            (border.x, border.x + border.width),
            (port.x, port.x + port.width),
            (containing.x, containing.x + containing.width),
            left,
            right,
        );
        if dx != 0.0 || dy != 0.0 {
            shift_box_subtree_recursive(tree, entry.box_idx, dx, dy);
        }
    }
    tree.sticky = sticky;
}

/// The shift along one axis of a box spanning `start..end`, seen through `port` and kept
/// inside `containing`. The start inset wins when both apply.
fn offset(
    (start, end): (f32, f32),
    port: (f32, f32),
    containing: (f32, f32),
    start_inset: Option<f32>,
    end_inset: Option<f32>,
) -> f32 {
    if let Some(inset) = start_inset {
        let shift = (port.0 + inset - start).min(containing.1 - end);
        if shift > 0.0 {
            return shift;
        }
    }
    if let Some(inset) = end_inset {
        let shift = (port.1 - inset - end).max(containing.0 - start);
        if shift < 0.0 {
            return shift;
        }
    }
    0.0
}

/// The visible part of the nearest ancestor of `idx` that clips its overflow, in page
/// coordinates.
fn scrollport(tree: &InternalTree, parents: &[Option<usize>], idx: usize) -> Option<Rect> {
    let mut current = parents[idx];
    for _ in 0..parents.len() {
        let ancestor = current?;
        let paint = &tree.internal[ancestor].paint;
        if paint.overflow_clips {
            let mut rect = tree.boxes[ancestor].geometry.padding_rect;
            rect.x += finite(paint.scroll_offset.0);
            rect.y += finite(paint.scroll_offset.1);
            return Some(rect);
        }
        current = parents[ancestor];
    }
    None
}

fn parents(tree: &InternalTree) -> Vec<Option<usize>> {
    let mut parents = vec![None; tree.boxes.len()];
    for (idx, lbox) in tree.boxes.iter().enumerate() {
        for &child in &lbox.children {
            if let Some(slot) = parents.get_mut(child) {
                *slot = Some(idx);
            }
        }
    }
    parents
}

const fn finite(value: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}
