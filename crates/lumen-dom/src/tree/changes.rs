//! Which nodes changed, for the live lists scripts hold (`childNodes`, `children`,
//! `attributes`) and, kept apart, for styles computed again after scripts changed the page.

use super::{Document, NodeId};

/// How many changed nodes are kept before the document reports that anything may have changed.
const MAX_CHANGED_NODES: usize = 256;

/// The nodes whose children or attributes changed since they were last taken.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum DomChanges {
    /// Nothing changed.
    #[default]
    None,
    /// These nodes changed (the parent of a child that moved, the element of an attribute).
    Nodes(Vec<NodeId>),
    /// More nodes changed than are kept: any node may have changed.
    All,
}

impl DomChanges {
    fn note(&mut self, node: NodeId) {
        match self {
            Self::All => {}
            Self::None => *self = Self::Nodes(vec![node]),
            Self::Nodes(nodes) => {
                if nodes.last() == Some(&node) || nodes.contains(&node) {
                    return;
                }
                if nodes.len() >= MAX_CHANGED_NODES {
                    *self = Self::All;
                } else {
                    nodes.push(node);
                }
            }
        }
    }

    /// Whether `node` may have changed.
    #[must_use]
    pub fn includes(&self, node: NodeId) -> bool {
        match self {
            Self::None => false,
            Self::Nodes(nodes) => nodes.contains(&node),
            Self::All => true,
        }
    }
}

impl Document {
    /// Notes that the children or the attributes of `node` changed.
    pub(super) fn note_change(&mut self, node: NodeId) {
        self.revision += 1;
        self.changes.note(node);
        self.style_changes.note(node);
        self.layout_changes.note(node);
    }

    /// A number that grows whenever the tree, its texts or its sheets change, so what was read
    /// from the document can be kept while it stays the same.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Whether any node changed since the changes were last taken.
    #[must_use]
    pub fn has_changes(&self) -> bool {
        self.changes != DomChanges::None
    }

    /// The nodes that changed since the last call, which starts a new record.
    pub fn take_changes(&mut self) -> DomChanges {
        std::mem::take(&mut self.changes)
    }

    /// Whether any node changed since the style changes were last taken.
    #[must_use]
    pub fn has_style_changes(&self) -> bool {
        self.style_changes != DomChanges::None
    }

    /// The nodes that changed since styles were last computed, which starts a new record.
    /// Kept apart from [`Self::take_changes`], so live lists and styles each see every change.
    pub fn take_style_changes(&mut self) -> DomChanges {
        std::mem::take(&mut self.style_changes)
    }

    /// The nodes that changed since the page was last laid out for a script, which starts a new
    /// record. Frames take their own ([`Self::take_style_changes`]).
    pub fn take_layout_changes(&mut self) -> DomChanges {
        std::mem::take(&mut self.layout_changes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_limits::ResourceLimits;

    #[test]
    fn children_and_attributes_record_the_node_that_changed() {
        // The default limits leave room for more nodes than the record keeps.
        let mut doc = Document::new(ResourceLimits::default());
        let list = doc.create_element("ul", &[]).unwrap();
        let item = doc.create_element("li", &[]).unwrap();
        doc.take_changes();
        assert!(!doc.has_changes());

        doc.append_child(list, item).unwrap();
        doc.set_attribute(item, "class", "a").unwrap();
        let changes = doc.take_changes();
        assert!(changes.includes(list) && changes.includes(item));
        assert!(!changes.includes(doc.root()));
        assert_eq!(doc.take_changes(), DomChanges::None);

        doc.remove_attribute(item, "class").unwrap();
        assert_eq!(doc.take_changes(), DomChanges::Nodes(vec![item]));
        doc.remove_child(list, item).unwrap();
        assert_eq!(doc.take_changes(), DomChanges::Nodes(vec![list]));
        // Removing what is not there changes nothing.
        doc.remove_attribute(item, "class").unwrap();
        assert!(!doc.has_changes());

        // Past the bound, any node may have changed.
        let parent = doc.create_element("div", &[]).unwrap();
        for _ in 0..=MAX_CHANGED_NODES {
            let child = doc.create_element("p", &[]).unwrap();
            doc.append_child(parent, child).unwrap();
            doc.set_attribute(child, "id", "x").unwrap();
        }
        assert_eq!(doc.take_changes(), DomChanges::All);
    }

    #[test]
    fn style_changes_are_recorded_apart_from_live_list_changes() {
        let mut doc = Document::new(ResourceLimits::default());
        let list = doc.create_element("ul", &[]).unwrap();
        let item = doc.create_element("li", &[]).unwrap();
        doc.take_style_changes();
        doc.append_child(list, item).unwrap();
        // Live lists taking their changes leave the style record alone.
        assert!(doc.take_changes().includes(list));
        assert!(doc.has_style_changes());
        assert_eq!(doc.take_style_changes(), DomChanges::Nodes(vec![list]));
        assert!(!doc.has_style_changes());

        let host = doc.create_element("div", &[]).unwrap();
        doc.take_style_changes();
        doc.attach_shadow(host).unwrap();
        assert!(doc.take_style_changes().includes(host));
    }
}
