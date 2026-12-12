//! Custom element reactions on existing nodes and newly inserted subtrees.
//!
//! Besides construction and connection, an element whose class lists an attribute in its
//! static `observedAttributes` gets `attributeChangedCallback(name, oldValue, newValue)` when
//! that attribute changes, and once per such attribute already present when it is upgraded.
use std::collections::HashMap;

use super::{
    BudgetCounter, Document, EvalAbort, NodeId, ReceiverKey, ScriptContext, ScriptValue,
};

#[derive(Clone, Copy, Debug)]
pub(super) struct Upgrade {
    pub class: usize,
    connected: bool,
    constructing: bool,
}

/// Observed attribute names per class, the last value each callback was told about, and the
/// changes still waiting to be delivered.
#[derive(Clone, Debug, Default)]
pub(super) struct AttributeReactions {
    observed: HashMap<usize, Vec<String>>,
    known_values: HashMap<(NodeId, String), String>,
    pending: Vec<AttributeChange>,
}

#[derive(Clone, Debug)]
struct AttributeChange {
    node: NodeId,
    name: String,
    old: Option<String>,
    new: Option<String>,
}

impl ScriptContext {
    pub(super) fn has_pending_reactions(&self) -> bool {
        !self.pending_elements.is_empty() || !self.attribute_reactions.pending.is_empty()
    }

    /// Reads the static `observedAttributes` of a class being defined, as `define` does.
    pub(super) fn read_observed_attributes(
        &mut self,
        doc: &mut Document,
        class: usize,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<(), EvalAbort> {
        let value = self.read_script_property(
            doc,
            &ScriptValue::Function(class),
            &ReceiverKey::Named("observedAttributes"),
            fuel,
            depth,
            None,
        )?;
        let names: Vec<String> = match value {
            ScriptValue::Array(items) => items
                .snapshot()
                .iter()
                .filter(|item| !item.is_array_hole())
                .map(ScriptValue::to_js_string)
                .collect(),
            _ => return Ok(()),
        };
        if names.is_empty() {
            return Ok(());
        }
        self.alloc_heap(names.iter().map(|n| n.len().saturating_add(24)).sum())?;
        self.attribute_reactions.observed.insert(class, names);
        Ok(())
    }

    /// Queues `attributeChangedCallback` for a changed attribute of an upgraded element.
    pub(crate) fn queue_attribute_reaction(&mut self, doc: &Document, node: NodeId, name: &str) {
        let Some(state) = self.upgraded.get(&node) else {
            return;
        };
        let observed = self
            .attribute_reactions
            .observed
            .get(&state.class)
            .is_some_and(|names| names.iter().any(|n| n == name));
        if !observed {
            return;
        }
        let new = doc.get_attribute(node, name).map(str::to_string);
        let key = (node, name.to_string());
        let old = match &new {
            Some(value) => self
                .attribute_reactions
                .known_values
                .insert(key, value.clone()),
            None => self.attribute_reactions.known_values.remove(&key),
        };
        self.attribute_reactions.pending.push(AttributeChange {
            node,
            name: name.to_string(),
            old,
            new,
        });
    }

    /// Queues one reaction per observed attribute an element has when it is upgraded.
    fn queue_initial_attribute_reactions(&mut self, doc: &Document, node: NodeId, class: usize) {
        let Some(names) = self.attribute_reactions.observed.get(&class) else {
            return;
        };
        let present: Vec<(String, String)> = names
            .iter()
            .filter_map(|name| {
                doc.get_attribute(node, name)
                    .map(|value| (name.clone(), value.to_string()))
            })
            .collect();
        for (name, value) in present {
            self.attribute_reactions
                .known_values
                .insert((node, name.clone()), value.clone());
            self.attribute_reactions.pending.push(AttributeChange {
                node,
                name,
                old: None,
                new: Some(value),
            });
        }
    }

    fn deliver_attribute_reactions(
        &mut self,
        doc: &mut Document,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<(), EvalAbort> {
        for change in std::mem::take(&mut self.attribute_reactions.pending) {
            self.step_fuel(fuel)?;
            let Some(class) = self.upgraded.get(&change.node).map(|state| state.class) else {
                continue;
            };
            let Some(id) = self.find_class_method(class, "attributeChangedCallback") else {
                continue;
            };
            let text = |value: Option<String>| value.map_or(ScriptValue::Null, ScriptValue::String);
            self.call_user_fn_with_this(
                doc,
                id,
                vec![
                    ScriptValue::String(change.name),
                    text(change.old),
                    text(change.new),
                    ScriptValue::Null,
                ],
                Some(ScriptValue::Element(change.node)),
                fuel,
                depth,
                None,
            )?;
        }
        Ok(())
    }

    pub(crate) fn queue_created_element(&mut self, doc: &Document, id: NodeId) {
        if doc
            .tag_name(id)
            .is_some_and(|name| self.custom_elements.contains_key(name))
        {
            self.pending_elements.push((id, true));
        }
    }

    pub(super) fn flush_elements(
        &mut self,
        doc: &mut Document,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<(), EvalAbort> {
        // Callbacks may queue more reactions; each round consumes fuel, so this ends.
        while self.has_pending_reactions() {
            for (root, explicit) in std::mem::take(&mut self.pending_elements) {
                let nodes = doc.descendants(root);
                for node in std::iter::once(root).chain(nodes) {
                    self.step_fuel(fuel)?;
                    self.react_element(doc, node, explicit, fuel, depth)?;
                }
            }
            self.deliver_attribute_reactions(doc, fuel, depth)?;
        }
        Ok(())
    }

    pub(super) fn react_element(
        &mut self,
        doc: &mut Document,
        node: NodeId,
        explicit: bool,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<(), EvalAbort> {
        let Some(name) = doc.tag_name(node) else {
            return Ok(());
        };
        let Some(&ScriptValue::Function(class)) = self.custom_elements.get(name) else {
            return Ok(());
        };
        if !self.upgraded.contains_key(&node) {
            if !explicit && !doc.is_connected(node) {
                return Ok(());
            }
            self.alloc_heap(48)?;
            // Mark before construction: a constructor may reenter the registry.
            self.upgraded.insert(
                node,
                Upgrade {
                    class,
                    connected: false,
                    constructing: true,
                },
            );
            self.call_class_constructor(
                doc,
                class,
                ScriptValue::Element(node),
                Vec::new(),
                fuel,
                depth,
                None,
            )?;
            if let Some(state) = self.upgraded.get_mut(&node) {
                state.constructing = false;
            }
            // Attribute callbacks for the upgrade run before `connectedCallback`.
            self.queue_initial_attribute_reactions(doc, node, class);
            self.deliver_attribute_reactions(doc, fuel, depth)?;
        }
        let Some(state) = self.upgraded.get_mut(&node) else {
            return Ok(());
        };
        let connected = doc.is_connected(node);
        if state.constructing || connected == state.connected {
            return Ok(());
        }
        state.connected = connected;
        let callback = if connected {
            "connectedCallback"
        } else {
            "disconnectedCallback"
        };
        let class = state.class;
        if let Some(id) = self.find_class_method(class, callback) {
            self.call_user_fn_with_this(
                doc,
                id,
                Vec::new(),
                Some(ScriptValue::Element(node)),
                fuel,
                depth,
                None,
            )?;
        }
        Ok(())
    }
}
