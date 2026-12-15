//! Styles of single elements, computed when they are asked for.

use std::collections::HashMap;

use lumen_dom::{Document, NodeId};
use lumen_error::LumenError;
use lumen_limits::ResourceLimits;

use crate::cascade::{ElementCascade, LineHeightSpec};
use crate::selectors::{DomView, InteractionState};
use crate::types::{ComputedStyle, Stylesheet};

/// The styles of some elements of a document. The style of an element depends on the rules that
/// match it and on its ancestors alone, so a script that changes the page and reads one style
/// back does not wait for the cascade of every other element.
///
/// The values hold for one state of the document: [`Self::clear`] them after a change of it, and
/// make a new set after a change of the sheets.
#[derive(Debug, Clone)]
pub struct ElementStyles {
    cascade: ElementCascade,
    state: InteractionState,
    computed: HashMap<NodeId, (ComputedStyle, LineHeightSpec)>,
}

impl ElementStyles {
    /// Starts without any style computed. The same `stylesheets` go to [`Self::style`].
    #[must_use]
    pub fn new(stylesheets: &[Stylesheet], limits: &ResourceLimits) -> Self {
        Self {
            cascade: ElementCascade::new(stylesheets, limits),
            state: InteractionState::default(),
            computed: HashMap::new(),
        }
    }

    /// Forgets every style, for a document that changed.
    pub fn clear(&mut self) {
        self.computed.clear();
        self.cascade.reset();
    }

    /// The style of `node`, or `None` when it is not an element of the page.
    pub fn style(
        &mut self,
        doc: &Document,
        stylesheets: &[Stylesheet],
        node: NodeId,
        limits: &ResourceLimits,
    ) -> Result<Option<&ComputedStyle>, LumenError> {
        if !doc.is_element(node) {
            return Ok(None);
        }
        // The root of the document comes first, as `rem` lengths need its font size.
        let mut chain = Vec::new();
        let mut current = Some(node);
        while let Some(id) = current.filter(|id| !self.computed.contains_key(id)) {
            chain.push(id);
            current = doc.composed_parent(id);
        }
        if current.is_none() && chain.last() != Some(&doc.root()) {
            return Ok(None);
        }
        for id in chain.into_iter().rev() {
            let entry = if doc.is_element(id) {
                let parent = doc
                    .composed_parent(id)
                    .and_then(|parent| self.computed.get(&parent))
                    .map(|(style, line_height)| (style, *line_height));
                self.cascade
                    .compute(doc, id, stylesheets, &self.state, limits, parent)?
            } else {
                (ComputedStyle::default(), LineHeightSpec::Normal)
            };
            self.computed.insert(id, entry);
        }
        Ok(self.computed.get(&node).map(|(style, _)| style))
    }
}
