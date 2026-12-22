//! Sticky positioning (`position: sticky`).
//!
//! A sticky box is laid out in normal flow. Once every box has its place, it moves just
//! enough to keep its `top`, `right`, `bottom` and `left` insets from the edges of its
//! scrollport (the nearest ancestor that clips its overflow, or else the viewport), without
//! leaving the content box of its containing block.
//!
//! Only this move depends on the scroll offset, so it is kept apart from layout:
//! [`StickyLayout`] remembers where everything was in normal flow, and [`StickyLayout::place`]
//! puts the boxes where a scroll offset asks. A frame that only scrolls places them again
//! instead of laying the page out again.

use lumen_css::Dimension;
use lumen_display::Rect;

use crate::tree::{resolve_dimension, visit_box_positions, InternalTree};
use crate::ViewportScroll;

/// A sticky box and its `top`, `right`, `bottom` and `left` insets.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StickyBox {
    pub box_idx: usize,
    pub insets: [Dimension; 4],
}

/// What a sticky box is kept inside.
#[derive(Debug, Clone, Copy)]
enum Scrollport {
    /// The viewport.
    Viewport,
    /// The viewport, for a box inside a fixed one: it does not move with the page.
    FixedViewport,
    /// The visible part of an ancestor in normal flow, and the sticky box carrying it.
    Ancestor(Rect, Option<usize>),
}

/// A sticky box in normal flow.
#[derive(Debug, Clone, Copy)]
struct FlowBox {
    box_idx: usize,
    insets: [Dimension; 4],
    border: Rect,
    containing: Rect,
    port: Scrollport,
    /// The nearest sticky box around this one, which carries it along. Always an earlier one.
    carrier: Option<usize>,
}

/// The sticky boxes of a page and where they and their content are in normal flow.
#[derive(Debug, Default)]
pub(crate) struct StickyLayout {
    /// Outer boxes come before those inside them.
    boxes: Vec<FlowBox>,
    /// Every box that moves, with the sticky box that carries it.
    carried: Vec<(usize, usize)>,
    /// The positions in normal flow of the boxes of `carried`, in visiting order.
    positions: Vec<(f32, f32)>,
    /// How far each sticky box is from normal flow now, with what carries it.
    moved: Vec<(f32, f32)>,
}

impl StickyLayout {
    /// Reads the sticky boxes of `tree` in normal flow. CSS transforms move what is drawn, not
    /// what sticks, so this comes before them; [`Self::record_positions`] comes after.
    pub(crate) fn new(tree: &mut InternalTree) -> Self {
        let mut sticky = std::mem::take(&mut tree.sticky);
        if sticky.is_empty() {
            return Self::default();
        }
        let parents = parents(tree);
        sticky.sort_by_cached_key(|s| ancestors(&parents, s.box_idx).count());
        // The sticky box of each box that is one.
        let mut order = vec![None; tree.boxes.len()];
        sticky.retain(|s| parents.get(s.box_idx).copied().flatten().is_some());
        for (number, entry) in sticky.iter().enumerate() {
            order[entry.box_idx] = Some(number);
        }
        let is_fixed = |idx: usize| tree.internal[idx].paint.fixed_to_viewport;
        // The sticky box that carries `idx`, itself included; a fixed box is carried by none.
        let carrier_of = |idx: usize| {
            std::iter::once(idx)
                .chain(ancestors(&parents, idx))
                .find(|&i| order[i].is_some() || is_fixed(i))
                .and_then(|i| order[i])
        };
        let boxes = sticky
            .iter()
            .filter_map(|entry| {
                let parent = parents[entry.box_idx]?;
                let port = ancestors(&parents, entry.box_idx)
                    .find_map(|ancestor| {
                        let paint = &tree.internal[ancestor].paint;
                        if paint.overflow_clips {
                            let mut rect = tree.boxes[ancestor].geometry.padding_rect;
                            rect.x += finite(paint.scroll_offset.0);
                            rect.y += finite(paint.scroll_offset.1);
                            return Some(Scrollport::Ancestor(rect, carrier_of(ancestor)));
                        }
                        is_fixed(ancestor).then_some(Scrollport::FixedViewport)
                    })
                    .unwrap_or(Scrollport::Viewport);
                Some(FlowBox {
                    box_idx: entry.box_idx,
                    insets: entry.insets,
                    border: tree.boxes[entry.box_idx].geometry.border_rect,
                    containing: tree.boxes[parent].geometry.content_rect,
                    port,
                    carrier: carrier_of(parent),
                })
            })
            .collect::<Vec<_>>();
        let carried = (0..tree.boxes.len())
            .filter_map(|idx| Some((idx, carrier_of(idx)?)))
            .collect();
        Self {
            moved: vec![(0.0, 0.0); boxes.len()],
            boxes,
            carried,
            positions: Vec::new(),
        }
    }

    /// Records where everything that may move is drawn in normal flow, once transforms and
    /// clips are resolved.
    pub(crate) fn record_positions(&mut self, tree: &mut InternalTree) {
        let mut positions = Vec::new();
        for &(idx, _) in &self.carried {
            visit_box_positions(tree, idx, &mut |x, y| positions.push((*x, *y)));
            if let Some(clip) = tree.css_clips.get(&idx) {
                positions.push((clip.x, clip.y));
            }
        }
        positions.shrink_to_fit();
        self.positions = positions;
    }

    /// Moves every sticky box to its place for the viewport `scroll` and size. Returns whether
    /// anything moved since the last time.
    pub(crate) fn place(
        &mut self,
        tree: &mut InternalTree,
        scroll: ViewportScroll,
        viewport: (f32, f32),
    ) -> bool {
        if self.boxes.is_empty() {
            return false;
        }
        let mut moved: Vec<(f32, f32)> = Vec::with_capacity(self.boxes.len());
        for sticky in &self.boxes {
            // Outer boxes come first, so what carries this one has already moved.
            let by = |carrier: Option<usize>| {
                carrier
                    .and_then(|c| moved.get(c).copied())
                    .unwrap_or((0.0, 0.0))
            };
            let carried = by(sticky.carrier);
            let own = sticky.shift(
                carried,
                match sticky.port {
                    Scrollport::Viewport => Rect::new(
                        finite(scroll.scroll_x),
                        finite(scroll.scroll_y),
                        viewport.0,
                        viewport.1,
                    ),
                    Scrollport::FixedViewport => Rect::new(0.0, 0.0, viewport.0, viewport.1),
                    Scrollport::Ancestor(rect, carrier) => shifted(rect, by(carrier)),
                },
            );
            moved.push((carried.0 + own.0, carried.1 + own.1));
        }
        if moved == self.moved {
            return false;
        }
        self.moved = moved;
        // Always from normal flow, so nothing drifts however long the page scrolls.
        let mut flow = self.positions.iter();
        for &(idx, carrier) in &self.carried {
            let (dx, dy) = self.moved[carrier];
            let mut put = |x: &mut f32, y: &mut f32| {
                if let Some(at) = flow.next() {
                    (*x, *y) = (at.0 + dx, at.1 + dy);
                }
            };
            visit_box_positions(tree, idx, &mut put);
            if let Some(clip) = tree.css_clips.get_mut(&idx) {
                put(&mut clip.x, &mut clip.y);
            }
        }
        true
    }
}

impl StickyLayout {
    /// The sticky boxes kept inside the viewport that the last [`Self::place`] moved away
    /// from normal flow: they stick to the viewport, so they are drawn where they are in it
    /// rather than on the page. Sorted.
    pub(crate) fn stuck_to_viewport(&self) -> Vec<usize> {
        let mut stuck: Vec<usize> = self
            .boxes
            .iter()
            .zip(&self.moved)
            .filter(|(sticky, moved)| {
                matches!(sticky.port, Scrollport::Viewport) && **moved != (0.0, 0.0)
            })
            .map(|(sticky, _)| sticky.box_idx)
            .collect();
        stuck.sort_unstable();
        stuck
    }
}

impl FlowBox {
    /// How far this box moves to stay inside `port`, once `carried` along by the box around it.
    fn shift(&self, carried: (f32, f32), port: Rect) -> (f32, f32) {
        let border = shifted(self.border, carried);
        let containing = shifted(self.containing, carried);
        // Percentages are of the scrollport: its height for `top` and `bottom`, its width
        // for `right` and `left`.
        let [top, right, bottom, left] = [0, 1, 2, 3].map(|side| {
            let reference = if side % 2 == 0 {
                port.height
            } else {
                port.width
            };
            resolve_dimension(self.insets[side], Some(reference))
        });
        let dx = offset(
            (border.x, border.x + border.width),
            (port.x, port.x + port.width),
            (containing.x, containing.x + containing.width),
            left,
            right,
        );
        let dy = offset(
            (border.y, border.y + border.height),
            (port.y, port.y + port.height),
            (containing.y, containing.y + containing.height),
            top,
            bottom,
        );
        (dx, dy)
    }
}

fn shifted(rect: Rect, by: (f32, f32)) -> Rect {
    Rect::new(rect.x + by.0, rect.y + by.1, rect.width, rect.height)
}

/// The ancestors of `idx`, nearest first.
fn ancestors(parents: &[Option<usize>], idx: usize) -> impl Iterator<Item = usize> + '_ {
    std::iter::successors(parents.get(idx).copied().flatten(), |&i| {
        parents.get(i).copied().flatten()
    })
    .take(parents.len())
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
