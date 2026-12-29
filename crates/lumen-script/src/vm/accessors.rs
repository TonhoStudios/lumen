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
    ScriptValue::Object(
        vec![
            (
                crate::dom_api::TAG_KEY.to_string(),
                ScriptValue::String(ACCESSOR_TAG.to_string().into()),
            ),
            ("get".to_string(), slot(getter)),
            ("set".to_string(), slot(setter)),
        ]
        .into(),
    )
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
                Some(_) => self.patched_class_member(doc, pairs, key),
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
            let mut out: Vec<(String, ScriptValue)> = pairs
                .iter()
                .filter(|(k, _)| !crate::object::is_hidden_key(k))
                .cloned()
                .collect();
            super::property_ops::sort_index_keys(&mut out);
            out
        };
        match value {
            ScriptValue::ObjectRef(id) => self.plain_objects.get(*id).map(|p| visible(p)),
            ScriptValue::Object(pairs) if super::boxed::fields(pairs).is_some() => {
                self.own_property_entries(super::boxed::fields(pairs)?)
            }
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
        doc: &Document,
        object: &ScriptValue,
        key: &str,
    ) -> Result<Option<ScriptValue>, LumenError> {
        let Some(value) = self.own_value(object, key) else {
            if let ScriptValue::Function(id) = object {
                if key == "prototype" && !self.has_prototype_property(*id) {
                    return Ok(None);
                }
            }
            if matches!(object, ScriptValue::Function(_))
                && matches!(key, "prototype" | "name" | "length")
            {
                let own = key == "prototype";
                let value = self.get_member_value(doc, object, key)?;
                return self
                    .alloc_plain_object(vec![
                        ("value".to_string(), value),
                        ("writable".to_string(), ScriptValue::Bool(own)),
                        ("enumerable".to_string(), ScriptValue::Bool(false)),
                        ("configurable".to_string(), ScriptValue::Bool(!own)),
                    ])
                    .map(Some);
            }
            if let Some(descriptor) = self.native_method_descriptor(object, key)? {
                return Ok(Some(descriptor));
            }
            if !self.has_native_own(object, key) {
                return Ok(None);
            }
            let value = self.get_member_value(doc, object, key)?;
            let window = matches!(object, ScriptValue::Object(pairs)
                if host_object_tag(pairs) == Some("window"));
            let constant = !window && !matches!(value, ScriptValue::Function(_));
            let enumerable = window && self.is_enumerable_global(key);
            return self
                .alloc_plain_object(vec![
                    ("value".to_string(), value),
                    ("writable".to_string(), ScriptValue::Bool(!constant)),
                    ("enumerable".to_string(), ScriptValue::Bool(enumerable)),
                    ("configurable".to_string(), ScriptValue::Bool(!constant)),
                ])
                .map(Some);
        };
        let is_length =
            key == "length" && matches!(object, ScriptValue::Array(_) | ScriptValue::String(_));
        let enumerable = !is_length && self.is_enumerable_own(object, key);
        let (writable, configurable) = self.property_attributes(object, key);
        let descriptor = match accessor_parts(&value) {
            Some((getter, setter)) => {
                let slot =
                    |id: Option<usize>| id.map_or(ScriptValue::Undefined, ScriptValue::Function);
                vec![
                    ("get".to_string(), slot(getter)),
                    ("set".to_string(), slot(setter)),
                    ("enumerable".to_string(), ScriptValue::Bool(enumerable)),
                    ("configurable".to_string(), ScriptValue::Bool(configurable)),
                ]
            }
            None => vec![
                ("value".to_string(), value),
                ("writable".to_string(), ScriptValue::Bool(writable)),
                ("enumerable".to_string(), ScriptValue::Bool(enumerable)),
                ("configurable".to_string(), ScriptValue::Bool(configurable)),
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
        let accessors = if owner == self.host_fns.node {
            super::native_names::NODE_ACCESSORS
        } else if owner == self.host_fns.element {
            super::native_names::ELEMENT_ACCESSORS
        } else if owner == self.host_fns.html_element {
            super::native_names::HTML_ELEMENT_ACCESSORS
        } else if owner == self.host_fns.character_data {
            super::native_names::CHARACTER_DATA_ACCESSORS
        } else if owner == self.host_fns.document {
            super::native_names::DOCUMENT_ACCESSORS
        } else if self.tag_classes.get("history") == Some(&owner) {
            super::native_names::HISTORY_ACCESSORS
        } else {
            &[]
        };
        let spec = accessors.iter().find(|(name, _)| *name == key);
        let Some(&(prop, writable)) = spec else {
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
        self.charge_large_string(&value)?;
        self.alloc_heap(key.len().saturating_add(estimate_value_bytes(&value)))?;
        self.note_handler_property(doc.root(), key, &value);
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
        self.charge_large_string(&value)?;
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
