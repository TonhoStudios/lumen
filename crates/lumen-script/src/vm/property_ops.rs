//! The basic operations on object properties: write, delete, test and list.
//!
//! Every way scripts reach them (`o.a = 1`, `o[k] = 1`, `delete o.a`, `'a' in o`,
//! `Reflect.*`, `Object.*`) goes through these functions, so proxies, accessors and the
//! restrictions set by `Object.freeze` and `Object.defineProperty` apply to all of them.

use std::collections::HashSet;

use super::*;

/// What `Object.defineProperty`, `Object.freeze` and the like forbid on a plain object.
#[derive(Debug, Clone, Default)]
pub(super) struct Restrictions {
    /// No property can be added.
    pub(super) closed: bool,
    /// No property can be changed (`Object.freeze`).
    pub(super) frozen: bool,
    /// No property can be deleted (`Object.seal`).
    pub(super) sealed: bool,
    /// Properties that cannot be changed.
    pub(super) read_only: HashSet<String>,
    /// Properties that cannot be deleted or defined again.
    pub(super) permanent: HashSet<String>,
}

/// The result of [`ScriptContext::write_property`].
#[derive(Debug)]
pub(super) enum Written {
    Done,
    /// The object does not accept the property (read-only, frozen).
    Refused,
    /// A host object held by value: the caller stores this new version where it read it.
    Replaced(ScriptValue),
}

fn type_error(message: String) -> EvalAbort {
    EvalAbort::Lumen(record(
        ErrorTier::Medium,
        Subsystem::Script,
        "SCRIPT_TYPE_ERROR",
        message,
    ))
}

/// The position of an index key: `"7"` but not `"07"`.
pub(super) fn array_index(key: &str) -> Option<usize> {
    key.parse::<u32>()
        .ok()
        .filter(|index| index.to_string() == key)
        .map(|index| index as usize)
}

impl ScriptContext {
    /// An own property shadows a proxy in the prototype slot. Do not invoke its
    /// traps while checking whether the receiver has that property.
    pub(super) fn inherited_proxy(&self, receiver: &ScriptValue, key: &str) -> Option<ScriptValue> {
        let ScriptValue::ObjectRef(id) = receiver else {
            return None;
        };
        let proto = self.object_prototypes.get(id)?;
        self.proxy_id(proto)?;
        (!self.owns_plain_property(*id, key)).then(|| proto.clone())
    }

    /// `object.key = value`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn write_property(
        &mut self,
        doc: &mut Document,
        object: &ScriptValue,
        key: &str,
        value: ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<Written, EvalAbort> {
        if self.proxy_id(object).is_some() {
            return self
                .proxy_set(doc, object, key, value, fuel, depth, event)
                .map(|accepted| {
                    if accepted {
                        Written::Done
                    } else {
                        Written::Refused
                    }
                });
        }
        if !self.proxies.is_empty() {
            if let Some((target, handler)) = self
                .inherited_proxy(object, key)
                .and_then(|p| self.proxy_target_handler(&p))
            {
                let next = depth.saturating_add(1);
                self.check_call_depth(next)?;
                if let Some(result) = self.proxy_trap(
                    doc,
                    &handler,
                    "set",
                    vec![
                        target,
                        ScriptValue::String(key.to_owned().into()),
                        value.clone(),
                        object.clone(),
                    ],
                    fuel,
                    next,
                    event.as_deref_mut(),
                )? {
                    return Ok(if result.is_truthy() {
                        Written::Done
                    } else {
                        Written::Refused
                    });
                }
            }
        }
        if key == "__proto__"
            && matches!(
                object,
                ScriptValue::Object(_)
                    | ScriptValue::ObjectRef(_)
                    | ScriptValue::Function(_)
                    | ScriptValue::Binary(_)
            )
            && self.set_object_prototype(object, &value)?
        {
            return Ok(Written::Done);
        }
        if !matches!(object, ScriptValue::Array(_))
            && self.write_through_accessor(
                doc,
                object,
                key,
                &value,
                fuel,
                depth,
                event.as_deref_mut(),
            )?
        {
            return Ok(Written::Done);
        }
        let value =
            self.dom_property_text(doc, object, key, value, fuel, depth, event.as_deref_mut())?;
        match object {
            ScriptValue::Array(array) => {
                if array.is_restricted(key) {
                    return Ok(Written::Refused);
                }
                if key == "length" {
                    self.set_array_length(array, &value)?;
                } else {
                    self.set_array_named_property(array, key, value)?;
                }
            }
            ScriptValue::Binary(target) => self.set_binary_member(target, key, value)?,
            ScriptValue::ObjectRef(id) => {
                if !self.accepts_write(*id, key) {
                    return Ok(Written::Refused);
                }
                self.set_plain_property(*id, key, value)?;
            }
            ScriptValue::Element(node) => {
                set_element_property(self, doc, *node, key, value)?;
                if self.has_pending_reactions() {
                    self.flush_elements(doc, fuel, depth)?;
                }
            }
            ScriptValue::Function(id) => {
                if let Some(setter) = self.static_setter(*id, key) {
                    self.call_user_fn_with_this(
                        doc,
                        setter,
                        vec![value],
                        Some(object.clone()),
                        fuel,
                        depth,
                        event,
                    )?;
                } else if self
                    .function_getters
                    .get(id)
                    .is_some_and(|getters| getters.contains_key(key))
                {
                    return Ok(Written::Refused);
                } else {
                    self.set_function_property(*id, key, value)?;
                }
            }
            ScriptValue::Object(pairs) => {
                if let Some(fields) = boxed::fields(pairs) {
                    if self.wrapper_intrinsic(pairs, key).is_some() {
                        return Ok(Written::Refused);
                    }
                    return self.write_property(doc, fields, key, value, fuel, depth, event);
                }
                if !set_host_object_property(self, doc, pairs, key, value.clone())? {
                    let mut pairs = pairs.clone();
                    if let Some((_, slot)) = pairs.iter_mut().find(|(name, _)| name == key) {
                        *slot = value;
                    } else {
                        self.charge_large_string(&value)?;
                        self.alloc_heap(key.len().saturating_add(estimate_value_bytes(&value)))?;
                        pairs.push((key.to_owned(), value));
                    }
                    return Ok(Written::Replaced(ScriptValue::Object(pairs)));
                }
            }
            ScriptValue::Undefined | ScriptValue::Null => {
                return Err(self.method_type_error(format!(
                    "cannot set properties of {} (setting '{}')",
                    object.to_js_string(),
                    truncate_chars(key, 64),
                )))
            }
            // Writing to another primitive has no effect.
            _ => {}
        }
        Ok(Written::Done)
    }

    /// `array.length = value` truncates the array or pads it with holes.
    pub(super) fn set_array_length(
        &mut self,
        array: &JsArray,
        value: &ScriptValue,
    ) -> Result<(), EvalAbort> {
        let wanted = value.to_number();
        if !(wanted >= 0.0 && wanted.fract() == 0.0 && wanted <= f64::from(u32::MAX)) {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_RANGE_ERROR",
                format!("invalid array length {}", self.describe_origin()),
            )));
        }
        let wanted = wanted as usize;
        let length = array.len();
        if wanted > length {
            self.alloc_heap((wanted - length).saturating_mul(std::mem::size_of::<ScriptValue>()))?;
        }
        array.items().resize(wanted, ScriptValue::ArrayHole);
        Ok(())
    }

    /// Whether plain object `id` lets scripts change or add `key`.
    pub(super) fn accepts_write(&self, id: usize, key: &str) -> bool {
        let Some(limits) = self.restrictions.get(&id) else {
            return true;
        };
        if limits.frozen || limits.read_only.contains(key) {
            return false;
        }
        !limits.closed || self.owns_plain_property(id, key)
    }

    fn owns_plain_property(&self, id: usize, key: &str) -> bool {
        self.plain_objects
            .get(id)
            .is_some_and(|pairs| pairs.position_of(key).is_some())
    }

    /// `delete object.key`. Returns whether the property is gone, and the new version of a
    /// host object held by value.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn delete_property(
        &mut self,
        doc: &mut Document,
        object: &ScriptValue,
        key: &str,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<(bool, Option<ScriptValue>), EvalAbort> {
        if let Some((target, handler)) = self.proxy_target_handler(object) {
            if let Some(result) = self.proxy_trap(
                doc,
                &handler,
                "deleteProperty",
                vec![target.clone(), ScriptValue::String(key.to_owned().into())],
                fuel,
                depth,
                event.as_deref_mut(),
            )? {
                return Ok((result.is_truthy(), None));
            }
            let (gone, replaced) = self.delete_property(doc, &target, key, fuel, depth, event)?;
            self.replace_proxy_target(object, replaced);
            return Ok((gone, None));
        }
        match object {
            ScriptValue::Object(pairs) if boxed::fields(pairs).is_some() => {
                if self.wrapper_intrinsic(pairs, key).is_some() {
                    return Ok((false, None));
                }
                if let Some(fields) = boxed::fields(pairs) {
                    return self.delete_property(doc, fields, key, fuel, depth, event);
                }
            }
            ScriptValue::ObjectRef(id) => {
                let fixed = self.restrictions.get(id).is_some_and(|limits| {
                    limits.frozen || limits.sealed || limits.permanent.contains(key)
                });
                if fixed {
                    return Ok((!self.owns_plain_property(*id, key), None));
                }
                if let Some(pairs) = self.plain_objects.get_mut(*id) {
                    while let Some(at) = pairs.position_of(key) {
                        pairs.remove_at(at);
                    }
                }
                self.forget_non_enumerable(*id, key);
                if let Some(limits) = self.restrictions.get_mut(id) {
                    limits.read_only.remove(key);
                }
            }
            ScriptValue::Array(array) => {
                if array.is_restricted(key) || key == "length" {
                    return Ok((false, None));
                }
                match array_index(key) {
                    Some(index) => {
                        if let Some(slot) = array.items().get_mut(index) {
                            *slot = ScriptValue::ArrayHole;
                        }
                    }
                    None => {
                        array.remove_named_property(key);
                    }
                }
            }
            ScriptValue::Binary(value) => {
                if array_index(key).is_some_and(|index| index < value.len()) {
                    return Ok((false, None));
                }
                value.named().remove_named_property(key);
            }
            ScriptValue::Function(id) => {
                if let Some(pairs) = self.function_properties.get_mut(id) {
                    pairs.retain(|(name, _)| name != key);
                }
                if let Some(getters) = self.function_getters.get_mut(id) {
                    getters.remove(key);
                }
            }
            ScriptValue::Element(node) => {
                self.note_handler_property(*node, key, &ScriptValue::Undefined);
                if let Some(pairs) = self.node_properties.get_mut(node) {
                    pairs.retain(|(name, _)| name != key);
                }
            }
            ScriptValue::Object(pairs) => match host_object_tag(pairs) {
                Some("window") => {
                    if let Some(global) = self.scopes.first() {
                        global.remove(key);
                    }
                }
                Some("fn_prototype") => {
                    if let Some(id) = host_usize_field(pairs, "__lumen_fn_id") {
                        if let Some(properties) = self.fn_prototypes.get_mut(&id) {
                            properties.retain(|(name, _)| name != key);
                        }
                        if let Some(flags) = self.prototype_enumerability.get_mut(&id) {
                            flags.remove(key);
                            if flags.is_empty() {
                                self.prototype_enumerability.remove(&id);
                            }
                        }
                    }
                }
                Some("instance") => {
                    if let Some(instance) = host_usize_field(pairs, "__lumen_instance_id")
                        .and_then(|id| self.instances.get_mut(id))
                    {
                        instance.fields.retain(|(name, _)| name != key);
                        instance.non_enumerable.retain(|name| name != key);
                    }
                }
                Some("document") => {
                    if !crate::dom_api::is_inert_document(pairs) {
                        if key == "onreadystatechange" {
                            self.set_change_handler(ScriptValue::Undefined);
                        }
                        self.note_handler_property(doc.root(), key, &ScriptValue::Undefined);
                        if let Some(entries) = self.node_properties.get_mut(&doc.root()) {
                            entries.retain(|(name, _)| name != key);
                        }
                    } else {
                        let mut pairs = pairs.clone();
                        let before = pairs.len();
                        pairs.retain(|(name, _)| name != key);
                        if pairs.len() != before {
                            return Ok((true, Some(ScriptValue::Object(pairs))));
                        }
                    }
                }
                Some("iterator") => {
                    if let Some(id) = host_usize_field(pairs, "__lumen_iter_id") {
                        self.delete_iterator_property(id, key);
                    }
                }
                Some("history" | "performance" | "custom_elements" | "math" | "json") => {
                    if let Some(class) = self.single_object_class(pairs) {
                        if let Some(properties) = self.fn_prototypes.get_mut(&class) {
                            properties.retain(|(name, _)| name != key);
                        }
                    }
                }
                Some("dataset" | "storage" | "style") => {
                    crate::dom_api::delete_host_object_property(self, doc, pairs, key)?;
                }
                _ => {
                    let mut pairs = pairs.clone();
                    let before = pairs.len();
                    pairs.retain(|(name, _)| name != key);
                    if pairs.len() != before {
                        return Ok((true, Some(ScriptValue::Object(pairs))));
                    }
                }
            },
            _ => {}
        }
        Ok((true, None))
    }

    /// `key in object`, through a proxy's `has` trap.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn contains_property(
        &mut self,
        doc: &mut Document,
        object: &ScriptValue,
        key: &str,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<bool, EvalAbort> {
        if let Some((target, handler)) = self.proxy_target_handler(object) {
            self.check_call_depth(depth)?;
            if let Some(result) = self.proxy_trap(
                doc,
                &handler,
                "has",
                vec![target.clone(), ScriptValue::String(key.to_owned().into())],
                fuel,
                depth,
                event.as_deref_mut(),
            )? {
                return Ok(result.is_truthy());
            }
            return self.contains_property(doc, &target, key, fuel, depth.saturating_add(1), event);
        }
        if matches!(
            object,
            ScriptValue::Undefined
                | ScriptValue::Null
                | ScriptValue::Bool(_)
                | ScriptValue::Number(_)
                | ScriptValue::String(_)
        ) {
            return Err(type_error(format!(
                "cannot use 'in' operator to search for '{key}' in {} {}",
                object.type_of(),
                self.describe_origin()
            )));
        }
        if !self.proxies.is_empty() {
            if let Some(proxy) = self.inherited_proxy(object, key) {
                return self.contains_property(
                    doc,
                    &proxy,
                    key,
                    fuel,
                    depth.saturating_add(1),
                    event,
                );
            }
        }
        Ok(self.has_property(doc, object, key))
    }

    /// Calls the trap `name` of a proxy handler; `None` when the handler has none.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn proxy_trap(
        &mut self,
        doc: &mut Document,
        handler: &ScriptValue,
        name: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<Option<ScriptValue>, EvalAbort> {
        if matches!(handler, ScriptValue::Null) {
            return Err(type_error(format!(
                "cannot perform '{name}' on a proxy that has been revoked {}",
                self.describe_origin()
            )));
        }
        let trap = self.read_script_property(
            doc,
            handler,
            &ReceiverKey::Named(name),
            fuel,
            depth,
            event.as_deref_mut(),
        )?;
        let ScriptValue::Function(trap) = trap else {
            return Ok(None);
        };
        self.call_fn_with_this(doc, trap, args, Some(handler.clone()), fuel, depth, event)
            .map(Some)
    }

    /// Keeps the new version of a proxy's target when the target is held by value.
    pub(super) fn replace_proxy_target(&mut self, proxy: &ScriptValue, value: Option<ScriptValue>) {
        if let (Some(id), Some(value)) = (self.proxy_id(proxy), value) {
            if let Some((target, _)) = self.proxies.get_mut(id) {
                *target = value;
            }
        }
    }

    /// The own property names of any object, symbols included, whether enumerable or not.
    pub(super) fn own_names(&self, object: &ScriptValue) -> Vec<String> {
        match object {
            ScriptValue::Array(items) => {
                let mut names: Vec<String> = items
                    .items()
                    .iter()
                    .enumerate()
                    .filter(|(_, value)| !value.is_array_hole())
                    .map(|(index, _)| index.to_string())
                    .collect();
                names.push("length".to_string());
                names.extend(items.named_keys());
                names
            }
            ScriptValue::Binary(value) => Self::binary_keys(value),
            ScriptValue::Object(pairs) if boxed::holds_text(pairs) => {
                let mut names = boxed::unboxed(pairs)
                    .map(|text| self.own_names(text))
                    .unwrap_or_default();
                if let Some(fields) = boxed::fields(pairs) {
                    names.extend(self.own_names(fields));
                }
                names
            }
            ScriptValue::String(text) => (0..text.chars().count())
                .map(|index| index.to_string())
                .chain(std::iter::once("length".to_string()))
                .collect(),
            _ => {
                let mut names = self.native_own_names(object);
                if let Some(text) = self.instance_text(object) {
                    names.extend(self.own_names(&text));
                }
                let natives = names.len();
                for (name, _) in self.own_property_entries(object).unwrap_or_default() {
                    if natives == 0 || !names[..natives].contains(&name) {
                        names.push(name);
                    }
                }
                names
            }
        }
    }

    /// The value (or accessor) of an own property of any object.
    pub(super) fn own_value(&self, object: &ScriptValue, key: &str) -> Option<ScriptValue> {
        match object {
            ScriptValue::Array(items) if key == "length" => {
                Some(ScriptValue::Number(items.len() as f64))
            }
            ScriptValue::Array(items) => match array_index(key) {
                Some(index) => items
                    .items()
                    .get(index)
                    .filter(|value| !value.is_array_hole())
                    .cloned(),
                None => items.named_property(key),
            },
            ScriptValue::Binary(value) => match array_index(key) {
                Some(index) => value.get(index),
                None => value.named().named_property(key),
            },
            ScriptValue::String(text) if key == "length" => {
                Some(ScriptValue::Number(text.chars().count() as f64))
            }
            ScriptValue::String(text) => array_index(key)
                .and_then(|index| text.chars().nth(index))
                .map(|c| ScriptValue::String(c.to_string().into())),
            ScriptValue::Object(pairs) if boxed::fields(pairs).is_some() => self
                .wrapper_intrinsic(pairs, key)
                .or_else(|| boxed::fields(pairs).and_then(|fields| self.own_value(fields, key))),
            ScriptValue::ObjectRef(id) => self
                .plain_objects
                .get(*id)
                .filter(|_| !crate::object::is_hidden_key(key))
                .and_then(|pairs| pairs.find_entry(key))
                .map(|(_, value)| value.clone()),
            _ => (key == "length" || array_index(key).is_some())
                .then(|| self.instance_text(object))
                .flatten()
                .and_then(|text| self.own_value(&text, key))
                .or_else(|| {
                    self.own_property_entries(object)
                        .and_then(|entries| entries.into_iter().find(|(name, _)| name == key))
                        .map(|(_, value)| value)
                }),
        }
    }

    /// Every own property name of `object`, through a proxy's `ownKeys` trap.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn all_own_names(
        &mut self,
        doc: &mut Document,
        object: &ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<Vec<String>, EvalAbort> {
        let Some((target, handler)) = self.proxy_target_handler(object) else {
            return Ok(self.own_names(object));
        };
        self.check_call_depth(depth)?;
        if let Some(result) = self.proxy_trap(
            doc,
            &handler,
            "ownKeys",
            vec![target.clone()],
            fuel,
            depth,
            event.as_deref_mut(),
        )? {
            return Ok(match result {
                ScriptValue::Array(items) => items
                    .items()
                    .iter()
                    .map(ScriptValue::to_js_string)
                    .collect(),
                _ => Vec::new(),
            });
        }
        self.all_own_names(doc, &target, fuel, depth.saturating_add(1), event)
    }

    /// The own enumerable names (not symbols) of a proxy, as `Object.keys` lists them.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn proxy_own_keys(
        &mut self,
        doc: &mut Document,
        proxy: &ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<Vec<String>, EvalAbort> {
        let mut keys = Vec::new();
        for key in self.all_own_names(doc, proxy, fuel, depth, event.as_deref_mut())? {
            self.step_fuel(fuel)?;
            if key.starts_with("@@") {
                continue;
            }
            let descriptor =
                self.describe_property(doc, proxy, &key, fuel, depth, event.as_deref_mut())?;
            let listed = self
                .object_properties(&descriptor)
                .and_then(|pairs| pairs.iter().find(|(name, _)| name == "enumerable"))
                .is_some_and(|(_, value)| value.is_truthy());
            if listed {
                keys.push(key);
            }
        }
        Ok(keys)
    }

    /// `Object.getOwnPropertyDescriptor(object, key)`, through the proxy trap.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn describe_property(
        &mut self,
        doc: &mut Document,
        object: &ScriptValue,
        key: &str,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        if let Some((target, handler)) = self.proxy_target_handler(object) {
            self.check_call_depth(depth)?;
            if let Some(result) = self.proxy_trap(
                doc,
                &handler,
                "getOwnPropertyDescriptor",
                vec![target.clone(), ScriptValue::String(key.to_owned().into())],
                fuel,
                depth,
                event.as_deref_mut(),
            )? {
                return Ok(result);
            }
            return self.describe_property(doc, &target, key, fuel, depth.saturating_add(1), event);
        }
        Ok(self
            .own_property_descriptor(doc, object, key)?
            .unwrap_or(ScriptValue::Undefined))
    }

    /// The `writable` and `configurable` attributes of an own property.
    pub(super) fn property_attributes(&self, object: &ScriptValue, key: &str) -> (bool, bool) {
        match object {
            ScriptValue::ObjectRef(id) => {
                self.restrictions.get(id).map_or((true, true), |limits| {
                    (
                        !limits.frozen && !limits.read_only.contains(key),
                        !limits.frozen && !limits.sealed && !limits.permanent.contains(key),
                    )
                })
            }
            ScriptValue::Array(items) => {
                let level = items.restriction();
                let writable = level < 3 && (key != "length" || !items.is_length_readonly());
                (writable, level < 2 && key != "length")
            }
            ScriptValue::String(_) => (false, false),
            _ => (true, true),
        }
    }

    /// `Object.preventExtensions` (1), `Object.seal` (2) and `Object.freeze` (3).
    pub(super) fn restrict_object(
        &mut self,
        object: &ScriptValue,
        level: u8,
    ) -> Result<(), LumenError> {
        match object {
            ScriptValue::ObjectRef(id) => {
                self.alloc_heap(32)?;
                let limits = self.restrictions.entry(*id).or_default();
                limits.closed = true;
                limits.sealed |= level >= 2;
                limits.frozen |= level >= 3;
            }
            ScriptValue::Array(items) => items.restrict(level),
            _ => {}
        }
        Ok(())
    }

    /// Whether `object` is at least as restricted as `level` (see [`Self::restrict_object`]).
    /// Primitives are always frozen.
    pub(super) fn is_restricted(&self, object: &ScriptValue, level: u8) -> bool {
        match object {
            ScriptValue::ObjectRef(id) => self.restrictions.get(id).is_some_and(|limits| {
                let names = self
                    .plain_objects
                    .get(*id)
                    .map(|properties| properties.as_slice())
                    .unwrap_or_default();
                let all = |set: &HashSet<String>| names.iter().all(|(name, _)| set.contains(name));
                let sealed = limits.sealed || all(&limits.permanent);
                limits.closed
                    && match level {
                        1 => true,
                        2 => sealed,
                        _ => limits.frozen || (sealed && all(&limits.read_only)),
                    }
            }),
            ScriptValue::Array(items) => items.restriction() >= level,
            ScriptValue::Object(_) | ScriptValue::Function(_) | ScriptValue::Element(_) => false,
            _ => true,
        }
    }
}

/// Puts index-like keys first, in numeric order, as objects list them; the others keep their
/// creation order.
pub(super) fn sort_index_keys(entries: &mut [(String, ScriptValue)]) {
    let starts_with_digit = |name: &str| name.as_bytes().first().is_some_and(u8::is_ascii_digit);
    if entries.iter().any(|(name, _)| starts_with_digit(name)) {
        entries.sort_by_key(|(name, _)| array_index(name).unwrap_or(usize::MAX));
    }
}
