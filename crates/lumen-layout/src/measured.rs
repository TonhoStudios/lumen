//! What was already measured in a layout.
//!
//! Flex and grid containers ask their items for sizes more than once, and so do the containers
//! around them: without this, the work would double with every level of nesting.

use std::collections::HashMap;

use lumen_dom::NodeId;

use crate::inline::IntrinsicWidths;

/// The border width a height was measured at, then the width and the height of the
/// containing block.
type Sizes = (u32, Option<u32>, Option<u32>);

#[derive(Debug, Default)]
pub(crate) struct Measured {
    widths: HashMap<NodeId, IntrinsicWidths>,
    heights: HashMap<(NodeId, Sizes), f32>,
}

impl Measured {
    fn sizes(width: f32, containing: (Option<f32>, Option<f32>)) -> Sizes {
        (
            width.to_bits(),
            containing.0.map(f32::to_bits),
            containing.1.map(f32::to_bits),
        )
    }

    pub fn widths(&self, node: NodeId) -> Option<IntrinsicWidths> {
        self.widths.get(&node).copied()
    }

    pub fn keep_widths(&mut self, node: NodeId, widths: IntrinsicWidths) {
        self.widths.insert(node, widths);
    }

    pub fn height(
        &self,
        node: NodeId,
        width: f32,
        containing: (Option<f32>, Option<f32>),
    ) -> Option<f32> {
        let key = (node, Self::sizes(width, containing));
        self.heights.get(&key).copied()
    }

    pub fn keep_height(
        &mut self,
        node: NodeId,
        width: f32,
        containing: (Option<f32>, Option<f32>),
        height: f32,
    ) {
        let key = (node, Self::sizes(width, containing));
        self.heights.insert(key, height);
    }
}
