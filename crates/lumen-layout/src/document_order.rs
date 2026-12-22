//! The place of each box in document order, which decides what is painted on top among the
//! positioned boxes of one stacking level (CSS 2.2, Appendix E).
//!
//! The box tree does not tell it: an absolutely positioned box is laid out once its containing
//! block is known and becomes that block's last child, wherever its element is written.

use lumen_css::{ComputedStyle, Display, PseudoElement};
use lumen_dom::{Document, NodeId};

/// Positions in document order, by node.
#[derive(Debug, Default)]
pub(crate) struct DocumentOrder {
    /// The position of each node and the one after its descendants. The position right after
    /// the node's own is kept free for its `::before`.
    places: Vec<(u32, u32)>,
}

enum Step {
    Enter(NodeId),
    Leave(NodeId),
}

impl DocumentOrder {
    /// Numbers the nodes that make boxes. Children of flex and grid containers count in the
    /// order their `order` properties give, as they are painted in it.
    pub(crate) fn new(doc: &Document, styles: &[ComputedStyle]) -> Self {
        let style = |node: NodeId| styles.get(node.0 as usize);
        let mut places = vec![(0, 0); styles.len()];
        let mut next = 1u32;
        let mut take = |count: u32| {
            let place = next;
            next = next.saturating_add(count);
            place
        };
        let mut pending = vec![Step::Enter(doc.root())];
        while let Some(step) = pending.pop() {
            match step {
                Step::Enter(node) => {
                    if style(node).is_some_and(|style| style.display == Display::None) {
                        continue;
                    }
                    if let Some(place) = places.get_mut(node.0 as usize) {
                        place.0 = take(2);
                    }
                    pending.push(Step::Leave(node));
                    let mut children = doc.flat_children(node);
                    if style(node)
                        .is_some_and(|style| matches!(style.display, Display::Flex | Display::Grid))
                    {
                        children.sort_by_key(|child| style(*child).map_or(0, |style| style.order));
                    }
                    pending.extend(children.into_iter().rev().map(Step::Enter));
                }
                Step::Leave(node) => {
                    if let Some(place) = places.get_mut(node.0 as usize) {
                        place.1 = take(1);
                    }
                }
            }
        }
        Self { places }
    }

    pub(crate) fn of_node(&self, node: NodeId) -> u32 {
        self.places.get(node.0 as usize).map_or(0, |place| place.0)
    }

    pub(crate) fn of_pseudo(&self, owner: NodeId, pseudo: PseudoElement) -> u32 {
        let (start, end) = self.places.get(owner.0 as usize).copied().unwrap_or((0, 0));
        match pseudo {
            PseudoElement::After => end,
            _ => start.saturating_add(1),
        }
    }
}
