//! Custom element reactions on existing nodes and newly inserted subtrees.
//!
//! Besides construction and connection, an element whose class lists an attribute in its
//! static `observedAttributes` gets `attributeChangedCallback(name, oldValue, newValue)` when
//! that attribute changes, and once per such attribute already present when it is upgraded.
use std::collections::HashMap;

use lumen_error::{record, ErrorTier, Subsystem};

use super::{
    catchable_error_name, format_js_exception, BudgetCounter, Document, EvalAbort, NodeId,
    ReceiverKey, ScriptContext, ScriptValue,
};

#[derive(Clone, Copy, Debug)]
pub(super) struct Upgrade {
    pub class: usize,
    connected: bool,
    constructing: bool,
    /// The constructor threw: the element gets no further reactions (the DOM's "failed").
    failed: bool,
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

impl AttributeReactions {
    /// The classes whose observed attributes are recorded.
    pub(super) fn class_ids(&self) -> impl Iterator<Item = usize> + '_ {
        self.observed.keys().copied()
    }

    /// The elements with attribute changes still to deliver.
    pub(super) fn pending_nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.pending.iter().map(|change| change.node)
    }

    /// Forgets the attribute values recorded for elements `gone` says were freed.
    pub(super) fn forget_nodes(&mut self, gone: impl Fn(NodeId) -> bool) {
        self.known_values.retain(|(node, _), _| !gone(*node));
    }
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
            let Some(class) = self
                .upgraded
                .get(&change.node)
                .filter(|state| !state.failed)
                .map(|state| state.class)
            else {
                continue;
            };
            let Some(id) = self.find_class_method(class, "attributeChangedCallback") else {
                continue;
            };
            let text = |value: Option<String>| {
                value.map_or(ScriptValue::Null, |s| ScriptValue::String(s.into()))
            };
            let result = self.call_user_fn_with_this(
                doc,
                id,
                vec![
                    ScriptValue::String(change.name.into()),
                    text(change.old),
                    text(change.new),
                    ScriptValue::Null,
                ],
                Some(ScriptValue::Element(change.node)),
                fuel,
                depth,
                None,
            );
            self.report_reaction_error(doc, change.node, "attributeChangedCallback", result)?;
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

    /// Upgrades the defined custom elements in a subtree that was just cloned or imported,
    /// connected or not, as the DOM does once `cloneNode`/`importNode` returns.
    pub(crate) fn queue_upgrade(&mut self, root: NodeId) {
        if !self.custom_elements.is_empty() {
            self.pending_elements.push((root, true));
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

    /// The element an element interface constructor gives a custom element class `new_target`
    /// (`Reflect.construct(HTMLElement, [], new.target)`, as the custom elements ES5 adapter
    /// does): the element that class is constructing, or else a new element under the name
    /// the class was defined with. `None` when `new_target` was not defined.
    pub(super) fn element_for_new_target(
        &mut self,
        doc: &mut Document,
        interface: usize,
        new_target: usize,
    ) -> Result<Option<ScriptValue>, EvalAbort> {
        let is_element_interface = interface == self.host_fns.html_element
            || interface == self.host_fns.element
            || self.node_interfaces.contains(&interface);
        if !is_element_interface {
            return Ok(None);
        }
        let Some(name) = self.custom_element_names.get(&new_target).cloned() else {
            return Ok(None);
        };
        if let Some((&node, _)) = self
            .upgraded
            .iter()
            .find(|(_, state)| state.class == new_target && state.constructing)
        {
            return Ok(Some(ScriptValue::Element(node)));
        }
        let node = doc.create_element(&name, &[])?;
        self.alloc_heap(48)?;
        self.upgraded.insert(
            node,
            Upgrade {
                class: new_target,
                connected: false,
                constructing: false,
                failed: false,
            },
        );
        Ok(Some(ScriptValue::Element(node)))
    }

    /// Whether `function` or one of its parents is an element interface.
    pub(super) fn descends_from_element(&self, function: usize) -> bool {
        let mut current = Some(function);
        for _ in 0..64 {
            let Some(id) = current else {
                return false;
            };
            let owner = self.prototype_owner(id);
            if owner == self.host_fns.html_element
                || owner == self.host_fns.element
                || self.node_interfaces.contains(&owner)
            {
                return true;
            }
            current = self.prototype_parent(id);
        }
        false
    }

    /// `new Class()` on a custom element constructor: creates the element under the name the
    /// class was defined with and runs the constructor on it, as the DOM does. Exceptions of
    /// the constructor reach the caller of `new`.
    pub(super) fn construct_custom_element(
        &mut self,
        doc: &mut Document,
        class: usize,
        name: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<ScriptValue, EvalAbort> {
        let node = doc.create_element(name, &[])?;
        self.alloc_heap(48)?;
        self.upgraded.insert(
            node,
            Upgrade {
                class,
                connected: false,
                constructing: true,
                failed: false,
            },
        );
        let result = self.call_class_constructor(
            doc,
            class,
            ScriptValue::Element(node),
            args,
            fuel,
            depth,
            None,
        );
        if let Some(state) = self.upgraded.get_mut(&node) {
            state.constructing = false;
            state.failed = result.is_err();
        }
        result?;
        Ok(ScriptValue::Element(node))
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
                    failed: false,
                },
            );
            let result = self.call_class_constructor(
                doc,
                class,
                ScriptValue::Element(node),
                Vec::new(),
                fuel,
                depth,
                None,
            );
            let constructed = self.report_reaction_error(doc, node, "constructor", result)?;
            if let Some(state) = self.upgraded.get_mut(&node) {
                state.constructing = false;
                state.failed = !constructed;
            }
            if !constructed {
                return Ok(());
            }
            // Attribute callbacks for the upgrade run before `connectedCallback`.
            self.queue_initial_attribute_reactions(doc, node, class);
            self.deliver_attribute_reactions(doc, fuel, depth)?;
        }
        let Some(state) = self.upgraded.get_mut(&node) else {
            return Ok(());
        };
        let connected = doc.is_connected(node);
        if state.failed || state.constructing || connected == state.connected {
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
            let result = self.call_user_fn_with_this(
                doc,
                id,
                Vec::new(),
                Some(ScriptValue::Element(node)),
                fuel,
                depth,
                None,
            );
            self.report_reaction_error(doc, node, callback, result)?;
        }
        Ok(())
    }

    /// An exception thrown by a custom element reaction (constructor, `connectedCallback`,
    /// `disconnectedCallback`, `attributeChangedCallback`) is reported, as browsers do, and
    /// does not reach the code whose DOM call caused the reaction: `el.removeAttribute(...)`
    /// returns normally and the script goes on. Resource limits still stop the script.
    /// Returns whether the reaction completed.
    fn report_reaction_error<T>(
        &mut self,
        doc: &Document,
        node: NodeId,
        callback: &str,
        result: Result<T, EvalAbort>,
    ) -> Result<bool, EvalAbort> {
        let exception = match result {
            Ok(_) => return Ok(true),
            Err(EvalAbort::JsThrow(value)) => format_js_exception(self, &value),
            Err(EvalAbort::Lumen(err)) if catchable_error_name(&err).is_some() => err.message,
            Err(abort) => return Err(abort),
        };
        let tag = doc.tag_name(node).unwrap_or("element").to_string();
        let _logged = record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_REACTION_ERROR",
            format!(
                "{callback} of <{tag}> threw and was reported without stopping the script \
                 that changed the element: {exception}"
            ),
        );
        Ok(false)
    }
}
