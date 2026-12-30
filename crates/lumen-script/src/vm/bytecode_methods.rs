//! Cached method calls and updates of plain objects and class instances in compiled code.
//! Every case outside these data properties takes the general path.

use std::sync::atomic::{AtomicU32, Ordering};

use super::*;
use crate::bytecode::{Key, Reg, Site};
use crate::key_index::KeyedList;

use super::bytecode_run::{instance_id, Frame};

type Properties = KeyedList<(String, ScriptValue)>;

#[inline]
fn cached_position(properties: &Properties, name: &str, hint: &AtomicU32) -> Option<usize> {
    let at = hint.load(Ordering::Relaxed) as usize;
    if properties
        .get(at)
        .is_some_and(|(stored, _)| crate::text_eq::same_key(stored, name))
    {
        return Some(at);
    }
    let found = properties.position_of(name)?;
    if let Ok(found) = u32::try_from(found) {
        hint.store(found, Ordering::Relaxed);
    }
    Some(found)
}

#[inline]
fn function(value: &ScriptValue) -> Option<usize> {
    match value {
        ScriptValue::Function(id) => Some(*id),
        _ => None,
    }
}

impl ScriptContext {
    /// A function an object stores itself or inherits directly, without running any getter.
    fn cached_method(
        properties: &Properties,
        name: &str,
        hint: &AtomicU32,
    ) -> Option<Option<usize>> {
        cached_position(properties, name, hint)
            .map(|at| properties.get(at).and_then(|(_, value)| function(value)))
    }

    fn fast_plain_or_instance_method(
        &self,
        receiver: &ScriptValue,
        name: &str,
        hint: &AtomicU32,
    ) -> Option<usize> {
        if self.native_receiver_call || name.starts_with("__") {
            return None;
        }
        match receiver {
            ScriptValue::ObjectRef(id) => {
                let properties = self.plain_objects.get(*id)?;
                if let Some((key, ScriptValue::String(kind))) = properties.first() {
                    if key == "__lumen_kind" && kind.as_str() == "regexp" {
                        return None;
                    }
                }
                if let Some(own) = Self::cached_method(properties, name, hint) {
                    return own;
                }
                if let Some(proto) = self.object_prototypes.get(id) {
                    let ScriptValue::ObjectRef(proto) = proto else {
                        return None;
                    };
                    let inherited = self.plain_objects.get(*proto)?;
                    return Self::cached_method(inherited, name, hint).flatten();
                }
                None
            }
            ScriptValue::Object(pairs) => {
                let id = instance_id(pairs)?;
                if self.calling_native
                    || self.tag_classes.contains_key("instance")
                    || matches!(
                        name,
                        "hasOwnProperty" | "propertyIsEnumerable" | "constructor"
                    )
                {
                    return None;
                }
                let inst = self.instances.get(id)?;
                if inst.base.is_some() {
                    return None;
                }
                let hinted = hint.load(Ordering::Relaxed) as usize;
                let own = match inst.fields.get(hinted) {
                    Some((stored, value)) if crate::text_eq::same_key(stored, name) => {
                        Some((hinted, value))
                    }
                    _ => inst
                        .fields
                        .iter()
                        .enumerate()
                        .find(|(_, (stored, _))| crate::text_eq::same_key(stored, name))
                        .map(|(at, (_, value))| (at, value)),
                };
                if let Some((at, value)) = own {
                    if let Ok(at) = u32::try_from(at) {
                        hint.store(at, Ordering::Relaxed);
                    }
                    return function(value);
                }
                let class = inst.class_fn_id;
                let owner = self.prototype_owner(class);
                if let Some(&proto) = self.fn_prototype_objects.get(&owner) {
                    let inherited = self.plain_objects.get(proto)?;
                    if let Some(found) = Self::cached_method(inherited, name, hint) {
                        return found;
                    }
                }
                // Deeper classes and prototypes keep the existing resolution order.
                match self.fn_prototype_raw_property(class, name) {
                    Some(value) => function(&value),
                    None => self.find_class_method(class, name),
                }
            }
            _ => None,
        }
    }

    /// Calls a function found directly on a plain object, a class instance or its prototype.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn fast_method_call(
        &mut self,
        doc: &mut Document,
        frame: &mut Frame<'_>,
        object: Reg,
        site: u16,
        fuel: &mut BudgetCounter,
        depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<Option<ScriptValue>, EvalAbort> {
        let code = frame.code;
        let Some(Site::Call {
            args,
            method: Some(method),
            label,
            ..
        }) = code.sites.get(usize::from(site))
        else {
            return Ok(None);
        };
        let Some(hint) = code.read_hints.get(usize::from(site)) else {
            return Ok(None);
        };
        if let Key::Named(name) = method {
            if let Some(value) = self.fast_builtin_method_call(frame, object, name, args)? {
                return Ok(Some(value));
            }
        }
        let name: &str = match method {
            Key::Named(name) => name,
            Key::Register(reg) => match self.bytecode_reg_ref(frame, *reg) {
                ScriptValue::String(name) => name.as_str(),
                _ => return Ok(None),
            },
        };
        let receiver = self.bytecode_reg_ref(frame, object);
        if !matches!(receiver, ScriptValue::ObjectRef(_) | ScriptValue::Object(_)) {
            return Ok(None);
        }
        let Some(id) = self.fast_plain_or_instance_method(receiver, name, hint) else {
            return Ok(None);
        };
        let computed = match method {
            Key::Named(_) => None,
            Key::Register(reg) => match self.bytecode_reg_ref(frame, *reg) {
                ScriptValue::String(name) => Some(name.clone()),
                _ => None,
            },
        };
        let receiver = self.bytecode_reg_ref(frame, object).clone();
        let arguments = self.bytecode_collect_args(frame, args);
        let result = match self.call_user_fn_with_this(
            doc,
            id,
            arguments,
            Some(receiver),
            fuel,
            depth,
            event_state,
        ) {
            Ok(value) if self.has_pending_reactions() => {
                self.flush_elements(doc, fuel, depth).map(|()| value)
            }
            other => other,
        };
        match result {
            Err(EvalAbort::Lumen(mut err)) if err.code == "SCRIPT_TYPE_ERROR" => {
                let name: &str = match method {
                    Key::Named(name) => name,
                    Key::Register(_) => computed.as_ref().map_or("", |name| name.as_str()),
                };
                err.message = if name.is_empty() {
                    format!("{} (calling {label}[\"\"])", err.message)
                } else {
                    format!(
                        "{} (calling {label}.{})",
                        err.message,
                        super::errors::truncate_chars(name, 64)
                    )
                };
                Err(EvalAbort::Lumen(err))
            }
            other => other.map(Some),
        }
    }

    #[inline]
    fn is_unpatched_builtin_method(&self, class_id: usize, name: &str) -> bool {
        !self.fn_prototype_objects.contains_key(&class_id)
            && self
                .fn_prototypes
                .get(&class_id)
                .is_none_or(|props| props.iter().all(|(k, _)| k != name))
    }

    /// Direct fast path for unpatched `Map`, `Set`, and `Array` hot methods in compiled code.
    /// Avoids cloning the receiver and allocating an argument `Vec` on every call.
    fn fast_builtin_method_call(
        &mut self,
        frame: &Frame<'_>,
        object: Reg,
        name: &str,
        args: &[(Reg, bool)],
    ) -> Result<Option<ScriptValue>, EvalAbort> {
        if self.native_receiver_call || args.iter().any(|&(_, spread)| spread) {
            return Ok(None);
        }
        match self.bytecode_reg_ref(frame, object) {
            ScriptValue::Object(pairs) => match host_object_tag(pairs) {
                Some("map") => {
                    if !matches!(name, "get" | "has" | "set" | "delete") {
                        return Ok(None);
                    }
                    let Some(map_id) = host_usize_field(pairs, "__lumen_map_id") else {
                        return Ok(None);
                    };
                    if self
                        .collection_props
                        .contains_key(&CollectionSlot::Map(map_id))
                        || !self.is_unpatched_builtin_method(self.host_fns.map, name)
                    {
                        return Ok(None);
                    }
                    match name {
                        "get" => {
                            let key = args.first().map_or(&ScriptValue::Undefined, |&(r, _)| {
                                self.bytecode_reg_ref(frame, r)
                            });
                            Ok(Some(self.map_get(map_id, key)))
                        }
                        "has" => {
                            let key = args.first().map_or(&ScriptValue::Undefined, |&(r, _)| {
                                self.bytecode_reg_ref(frame, r)
                            });
                            Ok(Some(ScriptValue::Bool(self.map_has(map_id, key))))
                        }
                        "delete" => {
                            let key = args.first().map_or(ScriptValue::Undefined, |&(r, _)| {
                                self.bytecode_reg_ref(frame, r).clone()
                            });
                            Ok(Some(ScriptValue::Bool(self.map_delete(map_id, &key))))
                        }
                        "set" => {
                            let key = args.first().map_or(ScriptValue::Undefined, |&(r, _)| {
                                self.bytecode_reg_ref(frame, r).clone()
                            });
                            let val = args.get(1).map_or(ScriptValue::Undefined, |&(r, _)| {
                                self.bytecode_reg_ref(frame, r).clone()
                            });
                            let receiver = self.bytecode_reg_ref(frame, object).clone();
                            self.map_set(map_id, key, val)?;
                            Ok(Some(receiver))
                        }
                        _ => Ok(None),
                    }
                }
                Some("set") => {
                    if !matches!(name, "has" | "add" | "delete") {
                        return Ok(None);
                    }
                    let Some(set_id) = host_usize_field(pairs, "__lumen_set_id") else {
                        return Ok(None);
                    };
                    if self
                        .collection_props
                        .contains_key(&CollectionSlot::Set(set_id))
                        || !self.is_unpatched_builtin_method(self.host_fns.set, name)
                    {
                        return Ok(None);
                    }
                    match name {
                        "has" => {
                            let val = args.first().map_or(&ScriptValue::Undefined, |&(r, _)| {
                                self.bytecode_reg_ref(frame, r)
                            });
                            Ok(Some(ScriptValue::Bool(self.set_has(set_id, val))))
                        }
                        "delete" => {
                            let val = args.first().map_or(ScriptValue::Undefined, |&(r, _)| {
                                self.bytecode_reg_ref(frame, r).clone()
                            });
                            Ok(Some(ScriptValue::Bool(self.set_delete(set_id, &val))))
                        }
                        "add" => {
                            let val = args.first().map_or(ScriptValue::Undefined, |&(r, _)| {
                                self.bytecode_reg_ref(frame, r).clone()
                            });
                            let receiver = self.bytecode_reg_ref(frame, object).clone();
                            self.set_add(set_id, val)?;
                            Ok(Some(receiver))
                        }
                        _ => Ok(None),
                    }
                }
                _ => Ok(None),
            },
            ScriptValue::Array(array) => {
                if !matches!(name, "push" | "pop" | "slice")
                    || array.kind() != ArrayKind::Array
                    || array.named_property(name).is_some()
                    || !self.is_unpatched_builtin_method(self.host_fns.array, name)
                {
                    return Ok(None);
                }
                let array = array.clone();
                match name {
                    "push" => {
                        if args.len() == 1 {
                            let v = self.bytecode_reg_ref(frame, args[0].0).clone();
                            self.charge_large_string(&v)?;
                            let added = estimate_value_bytes(&v);
                            if added > 0 {
                                self.alloc_heap(added)?;
                            }
                            let mut items = array.items();
                            items.push(v);
                            return Ok(Some(ScriptValue::Number(items.len() as f64)));
                        }
                        let mut vals = Vec::with_capacity(args.len());
                        let mut added_bytes = 0usize;
                        for &(r, _) in args {
                            let v = self.bytecode_reg_ref(frame, r).clone();
                            self.charge_large_string(&v)?;
                            added_bytes = added_bytes.saturating_add(estimate_value_bytes(&v));
                            vals.push(v);
                        }
                        if added_bytes > 0 {
                            self.alloc_heap(added_bytes)?;
                        }
                        let mut items = array.items();
                        items.extend(vals);
                        Ok(Some(ScriptValue::Number(items.len() as f64)))
                    }
                    "pop" => {
                        let popped = array.items().pop();
                        let value =
                            popped.map_or(ScriptValue::Undefined, |v| v.array_item_value().clone());
                        Ok(Some(value))
                    }
                    "slice" => {
                        let start_val = args.first().map(|&(r, _)| self.bytecode_reg_ref(frame, r));
                        let end_val = args.get(1).map(|&(r, _)| self.bytecode_reg_ref(frame, r));
                        let out = {
                            let items = array.items();
                            let (start, end) = super::array_methods::slice_bounds_refs(
                                start_val,
                                end_val,
                                items.len(),
                            );
                            items[start..end].to_vec()
                        };
                        self.charge_array_bytes(&out)?;
                        Ok(Some(ScriptValue::Array(out.into())))
                    }
                    _ => Ok(None),
                }
            }
            _ => Ok(None),
        }
    }

    /// Overwrites an existing writable data property of a plain object.
    pub(super) fn fast_plain_write(
        &mut self,
        frame: &Frame<'_>,
        object: Reg,
        value: Reg,
        site: u16,
    ) -> Result<bool, EvalAbort> {
        let ScriptValue::ObjectRef(id) = self.bytecode_reg_ref(frame, object) else {
            return Ok(false);
        };
        let id = *id;
        let Some(Site::Write { key, .. }) = frame.code.sites.get(usize::from(site)) else {
            return Ok(false);
        };
        let Some(hint) = frame.code.read_hints.get(usize::from(site)) else {
            return Ok(false);
        };
        let name: &str = match key {
            Key::Named(name) => name,
            Key::Register(reg) => match self.bytecode_reg_ref(frame, *reg) {
                ScriptValue::String(name) => name.as_str(),
                _ => return Ok(false),
            },
        };
        if name == "__proto__" || name.starts_with("__lumen_") || name.starts_with("@@") {
            return Ok(false);
        }
        if self.restrictions.contains_key(&id) {
            return Ok(false);
        }
        if !self.module_live_exports.is_empty() && self.module_live_exports.contains_key(&id) {
            return Ok(false);
        }
        let Some(properties) = self.plain_objects.get(id) else {
            return Ok(false);
        };
        if let Some((key, ScriptValue::String(kind))) = properties.first() {
            if key == "__lumen_kind" && kind.as_str() == "regexp" {
                return Ok(false);
            }
        }
        let Some(at) = cached_position(properties, name, hint) else {
            return Ok(false);
        };
        if accessors::accessor_parts(&properties[at].1).is_some() {
            return Ok(false);
        }

        let name_len = name.len();
        let new = self.bytecode_reg(frame, value);
        self.charge_large_string(&new)?;
        self.alloc_heap(
            name_len
                .saturating_add(estimate_value_bytes(&new))
                .saturating_add(24),
        )?;
        let mut old = ScriptValue::Undefined;
        if let Some((_, slot)) = self
            .plain_objects
            .get_mut(id)
            .and_then(|properties| properties.entry_mut_at(at))
        {
            old = std::mem::replace(slot, new);
        }
        self.release_heap(
            name_len
                .saturating_add(estimate_value_bytes(&old))
                .saturating_add(24),
        );
        self.release_replaced_large_string(&old);
        Ok(true)
    }
}
