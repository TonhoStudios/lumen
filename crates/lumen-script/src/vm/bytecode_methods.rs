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
        let receiver = self.bytecode_reg_ref(frame, object);
        if !matches!(receiver, ScriptValue::ObjectRef(_) | ScriptValue::Object(_)) {
            return Ok(None);
        }
        let name: &str = match method {
            Key::Named(name) => name,
            Key::Register(reg) => match self.bytecode_reg_ref(frame, *reg) {
                ScriptValue::String(name) => name.as_str(),
                _ => return Ok(None),
            },
        };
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
