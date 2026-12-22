//! Live DOM lists: `childNodes`, `children` and `attributes` follow the document.
//!
//! A list is an ordinary array the context refreshes when the node it shows changes, so a
//! script that removes the first child until none is left (`while (list.length)
//! list[0].remove()`) sees the list shrink, and reading the property twice gives the same list.

use std::collections::HashMap;
use std::sync::Mutex;

use lumen_dom::{Document, DomChanges, NodeId};

use super::ScriptContext;
use crate::array::{ArrayKind, JsArray, WeakArray};
use crate::ScriptValue;

/// The most lists kept live; past it, new lists are plain snapshots.
const MAX_LIVE_LISTS: usize = 4_096;

/// What a live list shows of its node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum LiveKind {
    ChildNodes,
    Children,
    Attributes,
}

impl LiveKind {
    const fn array_kind(self) -> ArrayKind {
        match self {
            Self::ChildNodes => ArrayKind::NodeList,
            Self::Children => ArrayKind::HtmlCollection,
            Self::Attributes => ArrayKind::NamedNodeMap,
        }
    }

    fn items(self, doc: &Document, node: NodeId) -> Vec<ScriptValue> {
        match self {
            Self::ChildNodes => doc
                .children(node)
                .into_iter()
                .map(ScriptValue::Element)
                .collect(),
            Self::Children => doc
                .element_children(node)
                .into_iter()
                .map(ScriptValue::Element)
                .collect(),
            Self::Attributes => crate::dom_api::attribute_objects(doc, node),
        }
    }
}

/// The lists scripts hold, by node and kind. The context keeps them only weakly.
#[derive(Default)]
pub(crate) struct LiveLists(Mutex<HashMap<(NodeId, LiveKind), WeakArray>>);

impl std::fmt::Debug for LiveLists {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LiveLists")
    }
}

impl Clone for LiveLists {
    /// A copied context starts without live lists: the lists belong to the original.
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl LiveLists {
    fn lists(&self) -> std::sync::MutexGuard<'_, HashMap<(NodeId, LiveKind), WeakArray>> {
        self.0.lock().unwrap_or_else(|error| {
            self.0.clear_poison();
            error.into_inner()
        })
    }
}

impl ScriptContext {
    /// The live list of `kind` for `node`: the one scripts already hold, or a new one.
    pub(crate) fn live_list(&self, doc: &Document, node: NodeId, kind: LiveKind) -> JsArray {
        let mut lists = self.live_lists.lists();
        if let Some(list) = lists.get(&(node, kind)).and_then(WeakArray::upgrade) {
            // Changes not yet taken by `sync_live_lists` are already in the document.
            list.replace_items(kind.items(doc, node));
            return list;
        }
        let list = JsArray::of_kind(kind.items(doc, node), kind.array_kind());
        if lists.len() >= MAX_LIVE_LISTS {
            lists.retain(|_, list| list.upgrade().is_some());
        }
        if lists.len() < MAX_LIVE_LISTS {
            lists.insert((node, kind), list.downgrade());
        }
        list
    }

    /// Brings the live lists of the nodes that changed up to date with the document.
    pub(super) fn sync_live_lists(&self, doc: &mut Document) {
        let changes = doc.take_changes();
        if changes == DomChanges::None {
            return;
        }
        let mut lists = self.live_lists.lists();
        if lists.is_empty() {
            return;
        }
        lists.retain(|&(node, kind), weak| {
            let Some(list) = weak.upgrade() else {
                return false;
            };
            if changes.includes(node) {
                list.replace_items(kind.items(doc, node));
            }
            true
        });
    }
}
