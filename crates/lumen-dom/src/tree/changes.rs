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

/// One recorded DOM mutation with enough structure for incremental style invalidation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DomChangeEntry {
    /// A node whose own attributes, text, or non-append child list changed.
    Node(NodeId),
    /// `child` was appended as the new last child of `parent`.
    ChildAppended { parent: NodeId, child: NodeId },
}

/// Detailed DOM changes kept alongside [`DomChanges`] so incremental restyling can avoid
/// invalidating an entire parent subtree on `appendChild`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum DetailedDomChanges {
    /// Nothing changed.
    #[default]
    None,
    /// Specific mutations since the last take.
    Entries(Vec<DomChangeEntry>),
    /// More mutations occurred than are kept: any node may have changed.
    All,
}

impl DetailedDomChanges {
    fn note(&mut self, entry: DomChangeEntry) {
        match self {
            Self::All => {}
            Self::None => *self = Self::Entries(vec![entry]),
            Self::Entries(entries) => {
                if entries.last() == Some(&entry) || entries.contains(&entry) {
                    return;
                }
                if entries.len() >= MAX_CHANGED_NODES {
                    *self = Self::All;
                } else {
                    entries.push(entry);
                }
            }
        }
    }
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
        self.style_change_details.note(DomChangeEntry::Node(node));
        self.layout_change_details.note(DomChangeEntry::Node(node));
    }

    /// Notes that `child` was appended as the last child of `parent`.
    pub(super) fn note_child_appended(&mut self, parent: NodeId, child: NodeId) {
        self.revision += 1;
        self.changes.note(parent);
        self.style_changes.note(parent);
        self.layout_changes.note(parent);
        let entry = DomChangeEntry::ChildAppended { parent, child };
        self.style_change_details.note(entry);
        self.layout_change_details.note(entry);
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
        self.style_change_details = DetailedDomChanges::None;
        std::mem::take(&mut self.style_changes)
    }

    /// Detailed style changes since the last frame, clearing [`Self::take_style_changes`] too.
    pub fn take_style_change_details(&mut self) -> DetailedDomChanges {
        self.style_changes = DomChanges::None;
        std::mem::take(&mut self.style_change_details)
    }

    /// The nodes that changed since the page was last laid out for a script, which starts a new
    /// record. Frames take their own ([`Self::take_style_changes`]).
    pub fn take_layout_changes(&mut self) -> DomChanges {
        self.layout_change_details = DetailedDomChanges::None;
        std::mem::take(&mut self.layout_changes)
    }

    /// Detailed layout changes since the last script layout, clearing
    /// [`Self::take_layout_changes`] too.
    pub fn take_layout_change_details(&mut self) -> DetailedDomChanges {
        self.layout_changes = DomChanges::None;
        std::mem::take(&mut self.layout_change_details)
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

    #[test]
    fn detailed_changes_distinguish_append_from_attribute_and_insert_before() {
        let mut doc = Document::new(ResourceLimits::default());
        let list = doc.create_element("ul", &[]).unwrap();
        let a = doc.create_element("li", &[]).unwrap();
        let b = doc.create_element("li", &[]).unwrap();
        doc.take_style_change_details();
        doc.take_layout_change_details();

        doc.append_child(list, a).unwrap();
        assert_eq!(
            doc.take_style_change_details(),
            DetailedDomChanges::Entries(vec![DomChangeEntry::ChildAppended {
                parent: list,
                child: a,
            }])
        );
        assert_eq!(
            doc.take_layout_change_details(),
            DetailedDomChanges::Entries(vec![DomChangeEntry::ChildAppended {
                parent: list,
                child: a,
            }])
        );
        assert_eq!(doc.take_style_changes(), DomChanges::None);

        doc.insert_before(list, b, Some(a)).unwrap();
        assert_eq!(
            doc.take_style_change_details(),
            DetailedDomChanges::Entries(vec![DomChangeEntry::Node(list)])
        );
        doc.set_attribute(a, "class", "active").unwrap();
        assert_eq!(
            doc.take_style_change_details(),
            DetailedDomChanges::Entries(vec![DomChangeEntry::Node(a)])
        );
    }
}
