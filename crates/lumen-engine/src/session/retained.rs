//! The layout of the last frame, kept so that a frame that only scrolls draws it again at the
//! new offset ([`lumen_layout::scroll_page`]) instead of laying the page out again.

use std::collections::HashMap;

use lumen_layout::{LayoutImage, LayoutInteractionState, RetainedLayout};

/// The layout of the last frame and what it was computed from, besides the document and its
/// styles (the session drops it when those change).
#[derive(Debug)]
pub(super) struct RetainedFrame {
    pub(super) layout: RetainedLayout,
    /// What layout read of the interaction state. Pseudo-element styles are left out: they
    /// follow from the styles, which the session compares apart.
    state: LayoutInteractionState,
    images: ImageSizes,
    viewport: (u32, u32),
}

impl RetainedFrame {
    pub(super) fn new(
        layout: RetainedLayout,
        state: &LayoutInteractionState,
        images: &HashMap<String, LayoutImage>,
        viewport: (u32, u32),
    ) -> Self {
        Self {
            layout,
            state: without_pseudo_styles(state),
            images: ImageSizes::of(images),
            viewport,
        }
    }

    /// Whether a frame with these inputs lays the page out as this one did.
    pub(super) fn holds_for(
        &self,
        state: &LayoutInteractionState,
        images: &HashMap<String, LayoutImage>,
        viewport: (u32, u32),
    ) -> bool {
        self.viewport == viewport
            && self.images == ImageSizes::of(images)
            && same_state(&self.state, state)
    }
}

fn without_pseudo_styles(state: &LayoutInteractionState) -> LayoutInteractionState {
    LayoutInteractionState {
        focused_node: state.focused_node,
        text_selection: state.text_selection,
        text_values: state.text_values.clone(),
        checked_overrides: state.checked_overrides.clone(),
        select_values: state.select_values.clone(),
        scroll_offsets: state.scroll_offsets.clone(),
        pseudo_styles: HashMap::new(),
    }
}

fn same_state(kept: &LayoutInteractionState, now: &LayoutInteractionState) -> bool {
    kept.focused_node == now.focused_node
        && kept.text_selection == now.text_selection
        && kept.text_values == now.text_values
        && kept.checked_overrides == now.checked_overrides
        && kept.select_values == now.select_values
        && kept.scroll_offsets == now.scroll_offsets
}

/// Which images there are and their natural sizes, the only thing layout reads of them.
#[derive(Debug, PartialEq, Eq)]
struct ImageSizes {
    count: usize,
    /// Sum of a digest of each source with its size: equal for the same images in any order.
    digest: u64,
}

impl ImageSizes {
    fn of(images: &HashMap<String, LayoutImage>) -> Self {
        let digest = images.iter().fold(0u64, |sum, (source, image)| {
            let mut bytes = Vec::with_capacity(source.len() + 8);
            bytes.extend_from_slice(source.as_bytes());
            bytes.extend_from_slice(&image.width.to_le_bytes());
            bytes.extend_from_slice(&image.height.to_le_bytes());
            sum.wrapping_add(crate::fnv1a_64(&bytes))
        });
        Self {
            count: images.len(),
            digest,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_dom::NodeId;
    use lumen_layout::ViewportScroll;

    fn image(width: u32, height: u32) -> LayoutImage {
        LayoutImage::new(width, height, vec![0; (width * height * 4) as usize])
    }

    #[test]
    fn image_sizes_ignore_order_but_not_sizes() {
        let a = HashMap::from([
            ("a".to_string(), image(1, 2)),
            ("b".to_string(), image(3, 4)),
        ]);
        let mut b = HashMap::new();
        b.insert("b".to_string(), image(3, 4));
        b.insert("a".to_string(), image(1, 2));
        assert_eq!(ImageSizes::of(&a), ImageSizes::of(&b));
        b.insert("a".to_string(), image(2, 2));
        assert_ne!(ImageSizes::of(&a), ImageSizes::of(&b));
        b.remove("a");
        assert_ne!(ImageSizes::of(&a), ImageSizes::of(&b));
    }

    #[test]
    fn only_what_layout_reads_matters() {
        let mut state = LayoutInteractionState::default();
        let kept = without_pseudo_styles(&state);
        state.pseudo_styles.insert(
            (NodeId(1), lumen_css::PseudoElement::Before),
            lumen_css::ComputedStyle::default(),
        );
        assert!(
            same_state(&kept, &state),
            "pseudo styles are compared apart"
        );
        state
            .scroll_offsets
            .insert(NodeId(1), ViewportScroll::default());
        assert!(
            !same_state(&kept, &state),
            "a scrolled container moves its content"
        );
    }
}
