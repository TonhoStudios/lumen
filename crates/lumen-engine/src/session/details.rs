//! `<details>` that the user opens and closes through their `<summary>`.

use lumen_dom::{Document, NodeId};
use lumen_script::{ScriptEvent, ScriptEventKind};

use super::NavigatorSession;

/// The `<details>` that `summary` opens and closes: its parent, when it is the first
/// `<summary>` there.
pub(super) fn details_of(doc: &Document, summary: NodeId) -> Option<NodeId> {
    let is = |node: NodeId, name: &str| doc.tag_name(node) == Some(name);
    let details = doc
        .parent_element(summary)
        .filter(|parent| is(*parent, "details"))?;
    let first = doc
        .children(details)
        .into_iter()
        .find(|child| is(*child, "summary"))?;
    (first == summary).then_some(details)
}

/// The `<details>` a click on `target`, somewhere in its `<summary>`, opens or closes.
pub(super) fn clicked_details(doc: &Document, target: NodeId) -> Option<NodeId> {
    std::iter::successors(Some(target), |node| doc.parent_element(*node))
        .take(doc.node_count())
        .find_map(|node| details_of(doc, node))
}

impl NavigatorSession {
    /// Opens or closes `details` and tells the page. Opening one closes the others with its
    /// `name`, of which one at most is open.
    pub(super) fn toggle_details(&mut self, details: NodeId) {
        let Some(doc) = self.current_doc.as_mut() else {
            return;
        };
        let mut toggled = vec![details];
        if doc.get_attribute(details, "open").is_some() {
            let _ = doc.remove_attribute(details, "open");
        } else {
            let group = doc
                .get_attribute(details, "name")
                .filter(|name| !name.is_empty())
                .map(str::to_owned);
            if let Some(group) = group {
                let others = doc
                    .elements_by_tag_name("details")
                    .into_iter()
                    .filter(|id| {
                        *id != details
                            && doc.get_attribute(*id, "name") == Some(group.as_str())
                            && doc.get_attribute(*id, "open").is_some()
                    });
                toggled.extend(others.collect::<Vec<_>>());
            }
            for other in toggled.iter().skip(1) {
                let _ = doc.remove_attribute(*other, "open");
            }
            let _ = doc.set_attribute(details, "open", "");
        }
        self.document_mutated();
        for target in toggled {
            let _ = self.dispatch_ui_event(&ScriptEvent {
                kind: ScriptEventKind::Toggle,
                target,
                key: None,
                value: None,
            });
        }
    }
}
