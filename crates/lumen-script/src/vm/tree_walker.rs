//! Live `TreeWalker` and `NodeIterator` objects (`document.createTreeWalker`).
//!
//! A walker keeps a root, a `whatToShow` mask and a current node that scripts may move freely
//! (`walker.currentNode = node`), also to nodes outside the root. Every move reads the tree as
//! it is now, so polyfills such as ShadyDOM can read the real children of any node through a
//! shared walker. These native walkers have no filter: only `whatToShow` decides which nodes
//! are shown, and skipped nodes still have their children visited. Walkers and iterators made
//! with a filter are written in JavaScript (`prelude/traversal.js`).
use lumen_dom::{Document, NodeId, NodeKind};

use super::ScriptContext;

/// One walker: where it is rooted, which node kinds it shows, and where it is.
#[derive(Debug, Clone, Copy)]
pub(crate) struct WalkerState {
    root: NodeId,
    show: u32,
    current: NodeId,
}

impl WalkerState {
    /// The nodes this walker keeps: its root and where it is.
    pub(crate) const fn nodes(&self) -> [NodeId; 2] {
        [self.root, self.current]
    }
}

/// A move of a walker, named like its method.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WalkerMove {
    ParentNode,
    FirstChild,
    LastChild,
    PreviousSibling,
    NextSibling,
    PreviousNode,
    NextNode,
}

impl WalkerMove {
    pub(crate) fn from_method(method: &str) -> Option<Self> {
        Some(match method {
            "parentNode" => Self::ParentNode,
            "firstChild" => Self::FirstChild,
            "lastChild" => Self::LastChild,
            "previousSibling" => Self::PreviousSibling,
            "nextSibling" => Self::NextSibling,
            "previousNode" => Self::PreviousNode,
            "nextNode" => Self::NextNode,
            _ => return None,
        })
    }
}

/// Links of one node, or none when the node no longer exists.
#[derive(Clone, Copy)]
struct Links {
    parent: Option<NodeId>,
    first: Option<NodeId>,
    last: Option<NodeId>,
    prev: Option<NodeId>,
    next: Option<NodeId>,
}

fn links(doc: &Document, id: NodeId) -> Links {
    doc.node(id).map_or(
        Links {
            parent: None,
            first: None,
            last: None,
            prev: None,
            next: None,
        },
        |node| Links {
            parent: node.parent,
            first: node.first_child,
            last: node.last_child,
            prev: node.prev_sibling,
            next: node.next_sibling,
        },
    )
}

impl ScriptContext {
    pub(crate) fn walker_new(&mut self, root: NodeId, show: u32) -> usize {
        self.walkers.push(WalkerState {
            root,
            show,
            current: root,
        });
        self.walkers.len() - 1
    }

    pub(crate) fn walker_current(&self, walker_id: usize) -> Option<NodeId> {
        self.walkers.get(walker_id).map(|walker| walker.current)
    }

    pub(crate) fn walker_set_current(&mut self, walker_id: usize, node: NodeId) {
        if let Some(walker) = self.walkers.get_mut(walker_id) {
            walker.current = node;
        }
    }

    /// The `whatToShow` bit of a node.
    fn walker_node_bit(&self, doc: &Document, id: NodeId) -> u32 {
        match doc.node(id).map(|node| &node.kind) {
            Some(NodeKind::Element(_)) if self.is_fragment(id) || doc.is_shadow_root(id) => 0x400,
            Some(NodeKind::Element(_)) => 0x1,
            Some(NodeKind::Text(_)) => 0x4,
            Some(NodeKind::Comment(_)) => 0x80,
            Some(NodeKind::Document) => 0x100,
            None => 0,
        }
    }

    /// Moves walker `walker_id` as its method `step` does and returns the node reached, which
    /// becomes the current node; `None` leaves the current node where it was.
    pub(crate) fn walker_move(
        &mut self,
        doc: &Document,
        walker_id: usize,
        step: WalkerMove,
    ) -> Option<NodeId> {
        let walker = *self.walkers.get(walker_id)?;
        let shown = |id: NodeId| walker.show & self.walker_node_bit(doc, id) != 0;
        // Each loop is bounded by the number of nodes: a tree walk never visits one twice.
        let budget = doc.node_count().saturating_mul(2).saturating_add(4);
        let reached = match step {
            WalkerMove::ParentNode => {
                let mut node = Some(walker.current);
                let mut found = None;
                for _ in 0..budget {
                    let Some(id) = node.filter(|&id| id != walker.root) else {
                        break;
                    };
                    node = links(doc, id).parent;
                    if let Some(parent) = node.filter(|&parent| shown(parent)) {
                        found = Some(parent);
                        break;
                    }
                }
                found
            }
            WalkerMove::FirstChild | WalkerMove::LastChild => {
                children_step(doc, &walker, step == WalkerMove::FirstChild, &shown, budget)
            }
            WalkerMove::NextSibling | WalkerMove::PreviousSibling => sibling_step(
                doc,
                &walker,
                step == WalkerMove::NextSibling,
                &shown,
                budget,
            ),
            WalkerMove::NextNode => next_node(doc, &walker, &shown, budget),
            WalkerMove::PreviousNode => previous_node(doc, &walker, &shown, budget),
        };
        if let Some(id) = reached {
            self.walker_set_current(walker_id, id);
        }
        reached
    }
}

/// `firstChild()` / `lastChild()`: the first (last) shown node below the current one, looking
/// into skipped nodes.
fn children_step(
    doc: &Document,
    walker: &WalkerState,
    first: bool,
    shown: &impl Fn(NodeId) -> bool,
    budget: usize,
) -> Option<NodeId> {
    let start = |l: Links| if first { l.first } else { l.last };
    let along = |l: Links| if first { l.next } else { l.prev };
    let mut node = start(links(doc, walker.current));
    for _ in 0..budget {
        let id = node?;
        if shown(id) {
            return Some(id);
        }
        if let Some(child) = start(links(doc, id)) {
            node = Some(child);
            continue;
        }
        let mut climb = id;
        loop {
            if let Some(sibling) = along(links(doc, climb)) {
                node = Some(sibling);
                break;
            }
            let parent = links(doc, climb).parent?;
            if parent == walker.root || parent == walker.current {
                return None;
            }
            climb = parent;
        }
    }
    None
}

/// `nextSibling()` / `previousSibling()`: the next (previous) shown node at the current one's
/// level, looking into skipped siblings.
fn sibling_step(
    doc: &Document,
    walker: &WalkerState,
    forward: bool,
    shown: &impl Fn(NodeId) -> bool,
    budget: usize,
) -> Option<NodeId> {
    let along = |l: Links| if forward { l.next } else { l.prev };
    let into = |l: Links| if forward { l.first } else { l.last };
    let mut node = walker.current;
    if node == walker.root {
        return None;
    }
    for _ in 0..budget {
        let mut sibling = along(links(doc, node));
        while let Some(id) = sibling {
            node = id;
            if shown(id) {
                return Some(id);
            }
            sibling = into(links(doc, id)).or_else(|| along(links(doc, id)));
        }
        node = links(doc, node).parent?;
        if node == walker.root || shown(node) {
            return None;
        }
    }
    None
}

/// `nextNode()`: the next shown node in document order below the root.
fn next_node(
    doc: &Document,
    walker: &WalkerState,
    shown: &impl Fn(NodeId) -> bool,
    budget: usize,
) -> Option<NodeId> {
    let mut node = walker.current;
    for _ in 0..budget {
        if let Some(child) = links(doc, node).first {
            node = child;
        } else {
            let mut climb = node;
            loop {
                if climb == walker.root {
                    return None;
                }
                if let Some(sibling) = links(doc, climb).next {
                    node = sibling;
                    break;
                }
                climb = links(doc, climb).parent?;
            }
        }
        if shown(node) {
            return Some(node);
        }
    }
    None
}

/// `previousNode()`: the previous shown node in document order, up to the root.
fn previous_node(
    doc: &Document,
    walker: &WalkerState,
    shown: &impl Fn(NodeId) -> bool,
    budget: usize,
) -> Option<NodeId> {
    let mut node = walker.current;
    for _ in 0..budget {
        if node == walker.root {
            return None;
        }
        node = match links(doc, node).prev {
            // The deepest last descendant of the previous sibling comes just before.
            Some(mut sibling) => {
                while let Some(last) = links(doc, sibling).last {
                    sibling = last;
                }
                sibling
            }
            None => links(doc, node).parent?,
        };
        if shown(node) {
            return Some(node);
        }
    }
    None
}
