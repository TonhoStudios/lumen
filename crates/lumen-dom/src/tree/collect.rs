//! Freeing nodes nothing can reach any more.
//!
//! Nodes live in an arena indexed by [`NodeId`]. A node that leaves the tree stays there,
//! because a script may still hold it and insert it again; the script engine's garbage
//! collector knows when nothing does and frees it here. Ids are never reused: a freed slot
//! becomes an empty, unlinked comment, so a stale id held somewhere reads as a harmless empty
//! node instead of another node. The `max_dom_nodes` limit counts the nodes that are not freed.

use super::{Document, NodeId, NodeKind};

impl Document {
    /// Returns how many nodes are in use: allocated and not freed.
    #[must_use]
    pub fn live_node_count(&self) -> usize {
        self.nodes.len().saturating_sub(self.freed_count)
    }

    /// Returns `true` when `id` was freed by [`Self::free_unreachable_nodes`].
    #[must_use]
    pub fn is_freed(&self, id: NodeId) -> bool {
        self.freed.get(id.0 as usize).copied().unwrap_or(false)
    }

    /// Frees every node whose entry in `reachable` is `false` (missing entries count as
    /// reachable), and returns how many it freed.
    ///
    /// The caller decides what is reachable and must keep whole trees together: a node is
    /// freed only together with every node linked to it (its tree, shadow trees and the like).
    /// The document root is never freed.
    pub fn free_unreachable_nodes(&mut self, reachable: &[bool]) -> usize {
        if self.freed.len() < self.nodes.len() {
            self.freed.resize(self.nodes.len(), false);
        }
        let mut freed = 0;
        for index in 0..self.nodes.len() {
            let id = NodeId(u32::try_from(index).unwrap_or(u32::MAX));
            if id == self.root || reachable.get(index).copied().unwrap_or(true) || self.freed[index]
            {
                continue;
            }
            let node = &mut self.nodes[index];
            node.kind = NodeKind::Comment(String::new());
            node.parent = None;
            node.first_child = None;
            node.last_child = None;
            node.prev_sibling = None;
            node.next_sibling = None;
            node.depth = 0;
            self.canvases.remove(&id);
            self.layout_rects.remove(&id);
            self.transformed_rects.remove(&id);
            self.drop_sheet_rules(id);
            if let Some(root) = self.shadow_roots.remove(&id) {
                self.shadow_hosts.remove(&root);
            }
            if let Some(host) = self.shadow_hosts.remove(&id) {
                self.shadow_roots.remove(&host);
            }
            self.freed[index] = true;
            freed += 1;
        }
        if freed > 0 {
            self.document_elements.clear();
        }
        self.freed_count += freed;
        freed
    }
}

#[cfg(test)]
mod tests {
    use lumen_limits::ResourceLimits;

    use super::*;

    #[test]
    fn freed_nodes_stop_counting_toward_the_node_limit() {
        let limits = ResourceLimits {
            max_dom_nodes: 6,
            ..ResourceLimits::strict_for_tests()
        };
        let mut doc = Document::new(limits);
        let root = doc.root();
        let kept = doc.create_element("div", &[]).unwrap();
        doc.append_child(root, kept).unwrap();
        let garbage = doc.create_element("div", &[]).unwrap();
        let child = doc.create_text("x").unwrap();
        doc.append_child(garbage, child).unwrap();
        let more = doc.create_element("span", &[]).unwrap();
        assert_eq!(doc.live_node_count(), 5);

        let mut reachable = vec![true; doc.node_count()];
        for id in [garbage, child, more] {
            reachable[id.0 as usize] = false;
        }
        assert_eq!(doc.free_unreachable_nodes(&reachable), 3);
        assert_eq!(doc.live_node_count(), 2);
        assert!(doc.is_freed(garbage) && !doc.is_freed(kept));
        assert!(
            matches!(doc.node(garbage).map(|n| &n.kind), Some(NodeKind::Comment(text)) if text.is_empty())
        );

        // The freed slots make room under the limit again; ids are not reused.
        for _ in 0..4 {
            let id = doc.create_element("p", &[]).unwrap();
            assert!(!doc.is_freed(id));
        }
        assert!(doc.create_element("p", &[]).is_err());
        assert_eq!(doc.free_unreachable_nodes(&reachable), 0);
    }
}
