//! Accessor properties (`get`/`set`) and own-property reflection.
//!
//! An accessor is stored in the property slot it belongs to as a marker object holding its
//! getter and setter, so every kind of storage (plain objects, function prototypes, class
//! instances, nodes) keeps one without a parallel table. Reads made through
//! `read_script_property` call the getter with the object that was read as `this`; writes look
//! the key up first (own or inherited) and call the setter instead of storing a value.

use super::{
    estimate_value_bytes, host_object_tag, host_usize_field, set_element_property, CallableFn,
    EvalAbort, EventRuntimeState, HostBuiltin, ScriptContext, ScriptValue,
};
use lumen_dom::Document;
use lumen_error::LumenError;
use lumen_limits::BudgetCounter;

const ACCESSOR_TAG: &str = "accessor";

/// A getter and setter function, each optional.
pub(crate) type AccessorPair = (Option<usize>, Option<usize>);

pub(crate) fn make_accessor(getter: Option<usize>, setter: Option<usize>) -> ScriptValue {
    let slot = |id: Option<usize>| id.map_or(ScriptValue::Undefined, ScriptValue::Function);
    ScriptValue::Object(vec![
        (
            crate::dom_api::TAG_KEY.to_string(),
            ScriptValue::String(ACCESSOR_TAG.to_string()),
        ),
        ("get".to_string(), slot(getter)),
        ("set".to_string(), slot(setter)),
    ])
}

pub(crate) fn accessor_parts(value: &ScriptValue) -> Option<AccessorPair> {
    let ScriptValue::Object(pairs) = value else {
        return None;
    };
    if host_object_tag(pairs) != Some(ACCESSOR_TAG) {
        return None;
    }
    let slot = |name: &str| {
        pairs
            .iter()
            .find(|(k, _)| k == name)
            .and_then(|(_, v)| match v {
                ScriptValue::Function(id) => Some(*id),
                _ => None,
            })
    };
    Some((slot("get"), slot("set")))
}

impl ScriptContext {
    /// Records that a page created an accessor, so writes start looking for setters.
    pub(super) fn note_accessor_defined(&mut self) {
        self.accessors_defined = true;
    }

    /// Calls the getter when `value` is an accessor read from `receiver`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn resolve_accessor_read(
        &mut self,
        doc: &mut Document,
        receiver: &ScriptValue,
        value: ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let Some((getter, _)) = accessor_parts(&value) else {
            return Ok(value);
        };
        let Some(getter) = getter else {
            return Ok(ScriptValue::Undefined);
        };
        self.call_user_fn_with_this(
            doc,
            getter,
            Vec::new(),
            Some(receiver.clone()),
            fuel,
            depth,
            event,
        )
    }

    /// Runs the setter when `key` of `receiver` (own or inherited) is an accessor. Returns
    /// `true` when the write was handled: by the setter, or dropped because there is none.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn write_through_accessor(
        &mut self,
        doc: &mut Document,
        receiver: &ScriptValue,
        key: &str,
        value: &ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<bool, EvalAbort> {
        if !self.accessors_defined {
            return Ok(false);
        }
        let Some((_, setter)) = self.find_accessor(doc, receiver, key) else {
            return Ok(false);
        };
        if let Some(setter) = setter {
            self.call_user_fn_with_this(
                doc,
                setter,
                vec![value.clone()],
                Some(receiver.clone()),
                fuel,
                depth,
                event,
            )?;
        }
        Ok(true)
    }

    /// The accessor stored under `key` on `receiver` or its prototype chain. Built-in DOM
    /// properties are not consulted, so writing them never serializes or computes anything.
    fn find_accessor(
        &self,
        doc: &Document,
        receiver: &ScriptValue,
        key: &str,
    ) -> Option<AccessorPair> {
        let found = match receiver {
            ScriptValue::Element(node) => self.node_script_property(doc, *node, key),
            ScriptValue::ObjectRef(_) => self.get_member_value(doc, receiver, key).ok(),
            ScriptValue::Object(pairs) => match host_object_tag(pairs) {
                Some("fn_prototype") => host_usize_field(pairs, "__lumen_fn_id")
                    .and_then(|id| self.fn_prototype_raw_property(id, key)),
                Some("instance") => host_usize_field(pairs, "__lumen_instance_id")
                    .map(|id| self.instance_property(id, key)),
                Some("document") if !crate::dom_api::is_inert_document(pairs) => {
                    self.document_own_property(doc, key)
                }
                Some(_) => None,
                None => pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()),
            },
            _ => None,
        };
        found.as_ref().and_then(accessor_parts)
    }

    /// Own enumerable-or-not properties of an object, in insertion order, without internal
    /// slots. `None` for values that are not objects (arrays and strings are handled apart).
    pub(super) fn own_property_entries(
        &self,
        value: &ScriptValue,
    ) -> Option<Vec<(String, ScriptValue)>> {
        let visible = |pairs: &[(String, ScriptValue)]| -> Vec<(String, ScriptValue)> {
            pairs
                .iter()
                .filter(|(k, _)| !crate::object::is_hidden_key(k))
                .cloned()
                .collect()
        };
        match value {
            ScriptValue::ObjectRef(id) => self.plain_objects.get(*id).map(|p| visible(p)),
            ScriptValue::Object(pairs) => match host_object_tag(pairs) {
                Some("fn_prototype") => {
                    let id = host_usize_field(pairs, "__lumen_fn_id")?;
                    let mut out = self
                        .fn_prototypes
                        .get(&id)
                        .map(|p| visible(p))
                        .unwrap_or_default();
                    if let Some(CallableFn::Class(def)) = self.functions.get(id) {
                        for (name, method) in &def.methods {
                            if !out.iter().any(|(k, _)| k == name) {
                                out.push((name.clone(), ScriptValue::Function(*method)));
                            }
                        }
                    }
                    if !out.iter().any(|(k, _)| k == "constructor") {
                        out.insert(0, ("constructor".to_string(), ScriptValue::Function(id)));
                    }
                    Some(out)
                }
                Some("instance") => {
                    let id = host_usize_field(pairs, "__lumen_instance_id")?;
                    self.instances.get(id).map(|inst| visible(&inst.fields))
                }
                _ => Some(visible(pairs)),
            },
            ScriptValue::Function(id) => {
                let mut out = self
                    .function_properties
                    .get(id)
                    .map(|p| visible(p))
                    .unwrap_or_default();
                if let Some(getters) = self.function_getters.get(id) {
                    for (name, &(getter, _, _)) in getters {
                        out.push((name.clone(), make_accessor(Some(getter), None)));
                    }
                }
                Some(out)
            }
            ScriptValue::Element(node) => Some(
                self.node_properties
                    .get(node)
                    .map(|p| visible(p))
                    .unwrap_or_default(),
            ),
            _ => None,
        }
    }

    /// `Object.getOwnPropertyDescriptor` for an own property, or `None` when there is none.
    pub(super) fn own_property_descriptor(
        &mut self,
        object: &ScriptValue,
        key: &str,
    ) -> Result<Option<ScriptValue>, LumenError> {
        let Some(value) = self
            .own_property_entries(object)
            .and_then(|entries| entries.into_iter().find(|(k, _)| k == key))
            .map(|(_, v)| v)
        else {
            return self.native_method_descriptor(object, key);
        };
        let descriptor = match accessor_parts(&value) {
            Some((getter, setter)) => {
                let slot =
                    |id: Option<usize>| id.map_or(ScriptValue::Undefined, ScriptValue::Function);
                vec![
                    ("get".to_string(), slot(getter)),
                    ("set".to_string(), slot(setter)),
                    ("enumerable".to_string(), ScriptValue::Bool(true)),
                    ("configurable".to_string(), ScriptValue::Bool(true)),
                ]
            }
            None => vec![
                ("value".to_string(), value),
                ("writable".to_string(), ScriptValue::Bool(true)),
                ("enumerable".to_string(), ScriptValue::Bool(true)),
                ("configurable".to_string(), ScriptValue::Bool(true)),
            ],
        };
        self.alloc_plain_object(descriptor).map(Some)
    }

    /// The descriptor of a built-in method on a built-in prototype, such as
    /// `Element.prototype.setAttribute`: polyfills (ShadyDOM) copy natives through
    /// `Object.getOwnPropertyDescriptor` before patching them.
    fn native_method_descriptor(
        &mut self,
        object: &ScriptValue,
        key: &str,
    ) -> Result<Option<ScriptValue>, LumenError> {
        let ScriptValue::Object(pairs) = object else {
            return Ok(None);
        };
        if host_object_tag(pairs) != Some("fn_prototype") || key == "constructor" {
            return Ok(None);
        }
        let Some(owner) = host_usize_field(pairs, "__lumen_fn_id") else {
            return Ok(None);
        };
        if !matches!(self.functions.get(owner), Some(CallableFn::Host(_))) {
            return Ok(None);
        }
        if let Some(desc) = self.native_dom_accessor_descriptor(owner, key)? {
            return Ok(Some(desc));
        }
        let method = if owner == self.host_fns.event_target
            && matches!(
                key,
                "addEventListener" | "removeEventListener" | "dispatchEvent"
            ) {
            self.native_element_method(key)
                .unwrap_or(ScriptValue::Undefined)
        } else {
            self.fn_prototype_property(owner, key)
        };
        let ScriptValue::Function(id) = method else {
            return Ok(None);
        };
        if !matches!(self.functions.get(id), Some(CallableFn::Host(_))) {
            return Ok(None);
        }
        self.alloc_plain_object(vec![
            ("value".to_string(), method),
            ("writable".to_string(), ScriptValue::Bool(true)),
            ("enumerable".to_string(), ScriptValue::Bool(false)),
            ("configurable".to_string(), ScriptValue::Bool(true)),
        ])
        .map(Some)
    }

    fn ensure_dom_getter(&mut self, prop: &'static str) -> usize {
        if let Some(&id) = self.dom_getters.get(prop) {
            return id;
        }
        let id = self.functions.len();
        self.functions
            .push(CallableFn::Host(HostBuiltin::DomGetter(prop)));
        self.dom_getters.insert(prop, id);
        id
    }

    fn ensure_dom_setter(&mut self, prop: &'static str) -> usize {
        if let Some(&id) = self.dom_setters.get(prop) {
            return id;
        }
        let id = self.functions.len();
        self.functions
            .push(CallableFn::Host(HostBuiltin::DomSetter(prop)));
        self.dom_setters.insert(prop, id);
        id
    }

    fn native_dom_accessor_descriptor(
        &mut self,
        owner: usize,
        key: &str,
    ) -> Result<Option<ScriptValue>, LumenError> {
        let spec: Option<(&'static str, bool)> = if owner == self.host_fns.node {
            match key {
                "firstChild" => Some(("firstChild", false)),
                "lastChild" => Some(("lastChild", false)),
                "nextSibling" => Some(("nextSibling", false)),
                "previousSibling" => Some(("previousSibling", false)),
                "parentNode" => Some(("parentNode", false)),
                "parentElement" => Some(("parentElement", false)),
                "childNodes" => Some(("childNodes", false)),
                "nodeType" => Some(("nodeType", false)),
                "nodeName" => Some(("nodeName", false)),
                "nodeValue" => Some(("nodeValue", true)),
                "textContent" => Some(("textContent", true)),
                "isConnected" => Some(("isConnected", false)),
                "ownerDocument" => Some(("ownerDocument", false)),
                _ => None,
            }
        } else if owner == self.host_fns.element {
            match key {
                "innerHTML" => Some(("innerHTML", true)),
                "outerHTML" => Some(("outerHTML", true)),
                "children" => Some(("children", false)),
                "firstElementChild" => Some(("firstElementChild", false)),
                "lastElementChild" => Some(("lastElementChild", false)),
                "nextElementSibling" => Some(("nextElementSibling", false)),
                "previousElementSibling" => Some(("previousElementSibling", false)),
                "id" => Some(("id", true)),
                "className" => Some(("className", true)),
                "classList" => Some(("classList", false)),
                "tagName" => Some(("tagName", false)),
                "attributes" => Some(("attributes", false)),
                "scrollTop" => Some(("scrollTop", true)),
                "scrollLeft" => Some(("scrollLeft", true)),
                "scrollWidth" => Some(("scrollWidth", false)),
                "scrollHeight" => Some(("scrollHeight", false)),
                "clientWidth" => Some(("clientWidth", false)),
                "clientHeight" => Some(("clientHeight", false)),
                _ => None,
            }
        } else if owner == self.host_fns.html_element {
            match key {
                "style" => Some(("style", false)),
                "dataset" => Some(("dataset", false)),
                "innerText" => Some(("innerText", true)),
                "hidden" => Some(("hidden", true)),
                "tabIndex" => Some(("tabIndex", true)),
                "offsetWidth" => Some(("offsetWidth", false)),
                "offsetHeight" => Some(("offsetHeight", false)),
                "offsetTop" => Some(("offsetTop", false)),
                "offsetLeft" => Some(("offsetLeft", false)),
                _ => None,
            }
        } else if owner == self.host_fns.character_data {
            match key {
                "data" => Some(("data", true)),
                "length" => Some(("length", false)),
                _ => None,
            }
        } else if owner == self.host_fns.document {
            match key {
                "body" => Some(("body", false)),
                "head" => Some(("head", false)),
                "documentElement" => Some(("documentElement", false)),
                "title" => Some(("title", true)),
                "cookie" => Some(("cookie", true)),
                "readyState" => Some(("readyState", false)),
                "activeElement" => Some(("activeElement", false)),
                _ => None,
            }
        } else {
            None
        };
        let Some((prop, writable)) = spec else {
            return Ok(None);
        };
        let getter_id = self.ensure_dom_getter(prop);
        let setter_val = if writable {
            ScriptValue::Function(self.ensure_dom_setter(prop))
        } else {
            ScriptValue::Undefined
        };
        self.alloc_plain_object(vec![
            ("get".to_string(), ScriptValue::Function(getter_id)),
            ("set".to_string(), setter_val),
            ("enumerable".to_string(), ScriptValue::Bool(true)),
            ("configurable".to_string(), ScriptValue::Bool(true)),
        ])
        .map(Some)
    }

    /// Stores a property a script put on the document (a value or an accessor marker). They
    /// live with the document node, whichever way the script reached the document.
    pub(crate) fn set_document_own_property(
        &mut self,
        doc: &Document,
        key: &str,
        value: ScriptValue,
    ) -> Result<(), LumenError> {
        if accessor_parts(&value).is_some() {
            self.note_accessor_defined();
        }
        self.alloc_heap(key.len().saturating_add(estimate_value_bytes(&value)))?;
        let entries = self.node_properties.entry(doc.root()).or_default();
        if let Some((_, slot)) = entries.iter_mut().find(|(k, _)| k == key) {
            *slot = value;
        } else {
            entries.push((key.to_string(), value));
        }
        Ok(())
    }

    /// A property a script put on the document, if any.
    pub(crate) fn document_own_property(&self, doc: &Document, key: &str) -> Option<ScriptValue> {
        self.node_properties
            .get(&doc.root())
            .and_then(|entries| entries.iter().find(|(k, _)| k == key))
            .map(|(_, value)| value.clone())
    }

    /// Stores a data value or an accessor marker on a node as an own property.
    pub(super) fn define_node_property(
        &mut self,
        doc: &mut Document,
        node: lumen_dom::NodeId,
        key: &str,
        value: ScriptValue,
    ) -> Result<(), LumenError> {
        if accessor_parts(&value).is_none() {
            return set_element_property(self, doc, node, key, value);
        }
        self.alloc_heap(key.len().saturating_add(estimate_value_bytes(&value)))?;
        let entries = self.node_properties.entry(node).or_default();
        if let Some((_, slot)) = entries.iter_mut().find(|(k, _)| k == key) {
            *slot = value;
        } else {
            entries.push((key.to_string(), value));
        }
        Ok(())
    }
}

/// Deepest nesting `json_ready` rewrites; deeper values are left as they are.
const JSON_ACCESSOR_DEPTH: usize = 64;

impl ScriptContext {
    /// A copy of `value` in which every accessor of a plain object holds its getter's result,
    /// so `JSON.stringify` serializes what a read would return. Values without accessors are
    /// returned unchanged, keeping their identity.
    pub(super) fn json_ready(
        &mut self,
        doc: &mut Document,
        value: &ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
        nesting: usize,
    ) -> Result<ScriptValue, EvalAbort> {
        if !self.accessors_defined || nesting > JSON_ACCESSOR_DEPTH {
            return Ok(value.clone());
        }
        match value {
            ScriptValue::Array(items) => {
                let snapshot = items.snapshot();
                let mut changed = false;
                let mut out = Vec::with_capacity(snapshot.len());
                for item in &snapshot {
                    self.step_fuel(fuel)?;
                    let ready = self.json_ready(doc, item, fuel, depth, nesting + 1)?;
                    changed |= !same_json_identity(item, &ready);
                    out.push(ready);
                }
                Ok(if changed {
                    ScriptValue::Array(crate::array::JsArray::from(out))
                } else {
                    value.clone()
                })
            }
            ScriptValue::ObjectRef(_) => {
                let Some(mut entries) = self.own_property_entries(value) else {
                    return Ok(value.clone());
                };
                entries.retain(|(k, _)| self.is_enumerable_own(value, k));
                let nested = entries.iter().any(|(_, v)| {
                    matches!(v, ScriptValue::ObjectRef(_) | ScriptValue::Array(_))
                        || accessor_parts(v).is_some()
                });
                if !nested {
                    return Ok(value.clone());
                }
                let mut changed = false;
                let mut out = Vec::with_capacity(entries.len());
                for (key, item) in entries {
                    self.step_fuel(fuel)?;
                    let read = if accessor_parts(&item).is_some() {
                        changed = true;
                        self.resolve_accessor_read(doc, value, item.clone(), fuel, depth, None)?
                    } else {
                        item.clone()
                    };
                    let ready = self.json_ready(doc, &read, fuel, depth, nesting + 1)?;
                    changed |= !same_json_identity(&read, &ready);
                    out.push((key, ready));
                }
                if changed {
                    Ok(self.alloc_plain_object(out)?)
                } else {
                    Ok(value.clone())
                }
            }
            _ => Ok(value.clone()),
        }
    }
}

fn same_json_identity(a: &ScriptValue, b: &ScriptValue) -> bool {
    match (a, b) {
        (ScriptValue::Array(x), ScriptValue::Array(y)) => x.same_array(y),
        (ScriptValue::ObjectRef(x), ScriptValue::ObjectRef(y)) => x == y,
        (ScriptValue::Array(_) | ScriptValue::ObjectRef(_), _) => false,
        _ => true,
    }
}
