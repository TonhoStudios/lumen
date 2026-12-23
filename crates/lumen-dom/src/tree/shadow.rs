//! Shadow trees: shadow roots attached to host elements, and the views of the tree that
//! styles and layout use.
//!
//! A shadow root is a detached node (tag [`SHADOW_ROOT_TAG`]) whose children form the host's
//! shadow tree. Scripts see the ordinary tree: a host's `childNodes` are still its light
//! children, and `document.querySelector` does not enter shadow trees. Styles and layout use
//! two other views:
//!
//! - The **composed** tree adds each shadow tree under its host: the composed parent of a top
//!   level node of a shadow tree is the host. Style inheritance, selector ancestors and
//!   connectedness follow it.
//! - The **flat** tree is what gets rendered: a host shows its shadow tree instead of its light
//!   children, and every `<slot>` in a shadow tree holds the light children assigned to it (by
//!   their `slot` attribute), or its own children when none is assigned. Slots themselves get
//!   no box by default: they are `display: contents`.
use lumen_error::{ErrorTier, LumenError, Subsystem};

use super::{Document, NodeId, NodeKind, StylesheetSource};

/// Tag of the node that holds a shadow tree. No stylesheet targets it and it never gets a box.
pub const SHADOW_ROOT_TAG: &str = "#shadow-root";

impl Document {
    /// Attaches a new, empty shadow root to `host` and returns it.
    ///
    /// # Errors
    ///
    /// Fails when `host` is not an element or already has a shadow root, and when the node
    /// budget is exhausted.
    pub fn attach_shadow(&mut self, host: NodeId) -> Result<NodeId, LumenError> {
        if !matches!(self.node(host).map(|n| &n.kind), Some(NodeKind::Element(_))) {
            return Err(LumenError::new(
                ErrorTier::Medium,
                Subsystem::Dom,
                "DOM_SHADOW_HOST_INVALID",
                "a shadow root can only be attached to an element",
            ));
        }
        if self.shadow_roots.contains_key(&host) {
            return Err(LumenError::new(
                ErrorTier::Medium,
                Subsystem::Dom,
                "DOM_SHADOW_ROOT_EXISTS",
                "the element already has a shadow root",
            ));
        }
        let root = self.create_element(SHADOW_ROOT_TAG, &[])?;
        self.shadow_roots.insert(host, root);
        self.shadow_hosts.insert(root, host);
        // The host's children now take their styles through the shadow tree.
        self.note_change(host);
        Ok(root)
    }

    /// The shadow root attached to `host`, if any.
    #[must_use]
    pub fn shadow_root(&self, host: NodeId) -> Option<NodeId> {
        self.shadow_roots.get(&host).copied()
    }

    /// The host of `root` when `root` is a shadow root.
    #[must_use]
    pub fn shadow_host(&self, root: NodeId) -> Option<NodeId> {
        self.shadow_hosts.get(&root).copied()
    }

    /// Whether `node` is a shadow root.
    #[must_use]
    pub fn is_shadow_root(&self, node: NodeId) -> bool {
        self.shadow_hosts.contains_key(&node)
    }

    /// Whether `node` has a shadow root attached.
    #[must_use]
    pub fn is_shadow_host(&self, node: NodeId) -> bool {
        self.shadow_roots.contains_key(&node)
    }

    /// Whether any shadow root exists, so callers can skip shadow handling on plain pages.
    #[must_use]
    pub fn has_shadow_roots(&self) -> bool {
        !self.shadow_roots.is_empty()
    }

    /// The shadow root whose tree contains `node`, or `None` when `node` is in the document
    /// tree (or detached). Styles from a shadow root's `<style>` elements apply only there.
    #[must_use]
    pub fn style_scope(&self, node: NodeId) -> Option<NodeId> {
        if self.shadow_hosts.is_empty() {
            return None;
        }
        let root = self.tree_root(node);
        self.is_shadow_root(root).then_some(root)
    }

    /// The `<style>` and `<link rel="stylesheet">` sources inside the shadow trees of
    /// connected hosts, each with its shadow root, in document order of the hosts.
    #[must_use]
    pub fn collect_shadow_stylesheet_sources(&self) -> Vec<(NodeId, StylesheetSource)> {
        self.shadow_stylesheet_sources_matching(|_| true)
    }

    /// Collects scoped sheets for the same media environment as the host document.
    #[must_use]
    pub fn shadow_stylesheet_sources_matching(
        &self,
        matches: impl Fn(&str) -> bool,
    ) -> Vec<(NodeId, StylesheetSource)> {
        if self.shadow_roots.is_empty() {
            return Vec::new();
        }
        let mut sources = Vec::new();
        for id in self.composed_descendants(self.root()) {
            let Some(root) = self.shadow_root(id) else {
                continue;
            };
            for source in self.stylesheet_sources_below(root, &matches) {
                sources.push((root, source));
            }
        }
        sources
    }

    /// The root of the tree `node` belongs to: the document, a shadow root, or the top of a
    /// detached subtree.
    #[must_use]
    pub fn tree_root(&self, node: NodeId) -> NodeId {
        std::iter::successors(Some(node), |id| self.node(*id).and_then(|n| n.parent))
            .take(self.node_count())
            .last()
            .unwrap_or(node)
    }

    /// The parent in the composed tree: the light parent, except that the top level nodes of
    /// a shadow tree have the host as parent. A shadow root itself has none.
    #[must_use]
    pub fn composed_parent(&self, node: NodeId) -> Option<NodeId> {
        let parent = self.node(node)?.parent?;
        Some(self.shadow_host(parent).unwrap_or(parent))
    }

    /// Whether `node` is in the document, directly or inside the shadow tree of a connected
    /// host (`Node.isConnected`).
    #[must_use]
    pub fn is_connected(&self, node: NodeId) -> bool {
        let mut current = node;
        for _ in 0..=self.shadow_hosts.len() {
            let root = self.tree_root(current);
            if root == self.root() {
                return self.node(node).is_some();
            }
            match self.shadow_host(root) {
                Some(host) => current = host,
                None => return false,
            }
        }
        false
    }

    /// Depth in the composed tree (the document is 0).
    #[must_use]
    pub fn composed_depth(&self, node: NodeId) -> u16 {
        let steps = std::iter::successors(Some(node), |id| self.composed_parent(*id))
            .take(self.node_count())
            .count();
        u16::try_from(steps.saturating_sub(1)).unwrap_or(u16::MAX)
    }

    /// All nodes below `root` in the composed tree, in pre-order: for a host, its shadow root
    /// and shadow tree come before its light children. A parent always precedes its children.
    #[must_use]
    pub fn composed_descendants(&self, root: NodeId) -> Vec<NodeId> {
        if self.node(root).is_none() {
            return Vec::new();
        }
        let mut result = Vec::new();
        let mut stack = Vec::new();
        self.push_composed_children(root, &mut stack);
        while let Some(id) = stack.pop() {
            if result.len() >= self.nodes.len() {
                break;
            }
            result.push(id);
            self.push_composed_children(id, &mut stack);
        }
        result
    }

    fn push_composed_children(&self, node: NodeId, stack: &mut Vec<NodeId>) {
        self.push_children_reversed(node, stack);
        if let Some(root) = self.shadow_root(node) {
            stack.push(root);
        }
    }

    /// The children of `node` in the flat (rendered) tree: the shadow tree of a host instead
    /// of its light children, with every slot replaced by its assigned nodes or, when none is
    /// assigned, by its own children.
    #[must_use]
    pub fn flat_children(&self, node: NodeId) -> Vec<NodeId> {
        if self.shadow_roots.is_empty() {
            return self.children(node);
        }
        if let Some(root) = self.shadow_root(node) {
            return self.children(root);
        }
        if self.tag_name(node) == Some("slot") {
            if let Some(host) = self.shadow_host(self.tree_root(node)) {
                let assigned = self.assigned_nodes(host, node);
                if !assigned.is_empty() {
                    return assigned;
                }
            }
        }
        self.children(node)
    }

    /// The parent of `node` in the flat (rendered) tree, the inverse of `flat_children`.
    #[must_use]
    pub fn flat_parent(&self, node: NodeId) -> Option<NodeId> {
        let parent = self.node(node)?.parent?;
        if self.shadow_roots.is_empty() {
            return Some(parent);
        }
        if self.shadow_root(parent).is_some() {
            return self.assigned_slot(node);
        }
        Some(self.shadow_host(parent).unwrap_or(parent))
    }

    /// The slot that shows `node`, a child of a shadow host.
    #[must_use]
    pub fn assigned_slot(&self, node: NodeId) -> Option<NodeId> {
        let root = self.shadow_root(self.node(node)?.parent?)?;
        let name = self.get_attribute(node, "slot").unwrap_or("");
        self.descendants(root).into_iter().find(|&id| {
            self.tag_name(id) == Some("slot")
                && self.get_attribute(id, "name").unwrap_or("") == name
        })
    }

    /// The light children of `host` assigned to `slot`: those whose `slot` attribute equals the
    /// slot's `name` (elements without one, and text, go to the unnamed slot). Each node goes
    /// to the first slot of the shadow tree with its name, in tree order.
    #[must_use]
    pub fn assigned_nodes(&self, host: NodeId, slot: NodeId) -> Vec<NodeId> {
        let Some(root) = self.shadow_root(host) else {
            return Vec::new();
        };
        let name = self.get_attribute(slot, "name").unwrap_or("");
        // Only the first slot with a given name receives nodes.
        let first_with_name = self.descendants(root).into_iter().find(|&id| {
            self.tag_name(id) == Some("slot")
                && self.get_attribute(id, "name").unwrap_or("") == name
        });
        if first_with_name != Some(slot) {
            return Vec::new();
        }
        self.children(host)
            .into_iter()
            .filter(|&child| match self.node(child).map(|n| &n.kind) {
                Some(NodeKind::Element(_)) => {
                    self.get_attribute(child, "slot").unwrap_or("") == name
                }
                Some(NodeKind::Text(text)) => name.is_empty() && !text.trim().is_empty(),
                _ => false,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use lumen_limits::ResourceLimits;

    use super::super::{Document, NodeId};

    fn element(doc: &mut Document, parent: NodeId, tag: &str, attrs: &[(&str, &str)]) -> NodeId {
        let id = doc.create_element(tag, attrs).unwrap();
        doc.append_child(parent, id).unwrap();
        id
    }

    #[test]
    fn flat_children_show_the_shadow_tree_with_slots_filled() {
        let mut doc = Document::new(ResourceLimits::strict_for_tests());
        let root = doc.root();
        let host = element(&mut doc, root, "x-card", &[]);
        let title = element(&mut doc, host, "h1", &[("slot", "title")]);
        let body = element(&mut doc, host, "p", &[]);
        let shadow = doc.attach_shadow(host).unwrap();
        let header = element(&mut doc, shadow, "header", &[]);
        let title_slot = element(&mut doc, header, "slot", &[("name", "title")]);
        let main = element(&mut doc, shadow, "main", &[]);
        let default_slot = element(&mut doc, main, "slot", &[]);
        let footer_slot = element(&mut doc, shadow, "slot", &[("name", "footer")]);
        let fallback = element(&mut doc, footer_slot, "span", &[]);

        assert_eq!(doc.children(host), vec![title, body]);
        assert_eq!(doc.flat_children(host), vec![header, main, footer_slot]);
        assert_eq!(doc.flat_children(footer_slot), vec![fallback]);
        assert_eq!(doc.flat_children(title_slot), vec![title]);
        assert_eq!(doc.flat_children(default_slot), vec![body]);
        assert_eq!(doc.assigned_nodes(host, title_slot), vec![title]);
    }

    #[test]
    fn shadow_trees_are_connected_through_their_host_and_composed_under_it() {
        let mut doc = Document::new(ResourceLimits::strict_for_tests());
        let root = doc.root();
        let host = element(&mut doc, root, "x-app", &[]);
        let shadow = doc.attach_shadow(host).unwrap();
        let inner = element(&mut doc, shadow, "div", &[]);
        let light = element(&mut doc, host, "span", &[]);

        assert!(doc.is_connected(inner));
        assert_eq!(doc.composed_parent(inner), Some(host));
        assert_eq!(doc.composed_depth(inner), 2);
        assert_eq!(doc.tree_root(inner), shadow);
        assert_eq!(
            doc.composed_descendants(root),
            vec![host, shadow, inner, light]
        );
        assert!(doc.attach_shadow(host).is_err());

        let detached = doc.create_element("x-other", &[]).unwrap();
        let detached_shadow = doc.attach_shadow(detached).unwrap();
        let hidden = element(&mut doc, detached_shadow, "div", &[]);
        assert!(!doc.is_connected(hidden));
    }
}
