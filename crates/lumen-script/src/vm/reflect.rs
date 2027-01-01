//! The `Reflect` object.
//!
//! Each method runs the operation the language already has: `construct` is `new`, `apply` a
//! call with an explicit `this`, `get`/`has` property reads and the `in` operator, and the
//! prototype and descriptor methods the matching `Object` functions. Methods that report
//! success return `true` instead of the object.

use lumen_dom::Document;
use lumen_limits::BudgetCounter;

use super::property_ops::Written;
use super::{
    native_base, CallableFn, EvalAbort, EventRuntimeState, ReceiverKey, ScriptContext, ScriptValue,
};
use crate::array::JsArray;

/// What the error of a definition that an object refuses says.
const NOT_ACCEPTED: &str = "the object does not accept it";

/// The methods `Reflect` offers.
pub(super) const REFLECT_METHODS: [&str; 13] = [
    "apply",
    "construct",
    "defineProperty",
    "deleteProperty",
    "get",
    "getOwnPropertyDescriptor",
    "getPrototypeOf",
    "has",
    "isExtensible",
    "ownKeys",
    "preventExtensions",
    "set",
    "setPrototypeOf",
];

fn type_error(ctx: &ScriptContext, message: String) -> EvalAbort {
    ctx.guarded_error("SCRIPT_TYPE_ERROR", "SCRIPT_TYPE_IN_TRY", message)
}

impl ScriptContext {
    /// Runs `Reflect.<name>(...args)`.
    pub(super) fn call_reflect_method(
        &mut self,
        doc: &mut Document,
        name: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let target = args.first().cloned().unwrap_or(ScriptValue::Undefined);
        let mut args = args;
        if matches!(
            name,
            "get"
                | "set"
                | "has"
                | "defineProperty"
                | "deleteProperty"
                | "getOwnPropertyDescriptor"
        ) {
            if let Some(key) = args.get_mut(1) {
                let held = std::mem::replace(key, ScriptValue::Undefined);
                *key = self.property_key(doc, held, fuel, depth, event_state.as_deref_mut())?;
            }
        }
        let key = || {
            args.get(1)
                .map(ScriptValue::to_js_string)
                .unwrap_or_default()
        };
        let list_at = match name {
            "construct" => 1,
            "apply" => 2,
            _ => 0,
        };
        if list_at > 0 && !args.get(list_at).is_some_and(ScriptValue::is_object) {
            return Err(type_error(
                self,
                format!(
                    "Reflect.{name}: the arguments list must be an object {}",
                    self.describe_origin()
                ),
            ));
        }
        match name {
            "construct" => {
                let ScriptValue::Function(fn_id) = target else {
                    return Err(type_error(
                        self,
                        format!(
                            "Reflect.construct: target ({}) is not a constructor {}",
                            target.type_of(),
                            self.describe_origin()
                        ),
                    ));
                };
                if args
                    .get(2)
                    .is_some_and(|v| !matches!(v, ScriptValue::Function(_)))
                {
                    return Err(type_error(
                        self,
                        format!(
                            "Reflect.construct: newTarget is not a constructor {}",
                            self.describe_origin()
                        ),
                    ));
                }
                if let Some(ScriptValue::Function(new_target)) = args.get(2) {
                    if let Some(element) = self.element_for_new_target(doc, fn_id, *new_target)? {
                        return Ok(element);
                    }
                }
                let values = match args.get(1) {
                    Some(list) => self.array_like_items(doc, list, fuel, depth)?,
                    None => Vec::new(),
                };
                if let Some(ScriptValue::Function(new_target)) = args.get(2) {
                    // A user function that descends from an element interface is an adapter of
                    // `HTMLElement`, as when the ES5 adapter is installed more than once.
                    let base = match self.functions.get(fn_id) {
                        Some(CallableFn::Class(_)) => true,
                        Some(CallableFn::User { .. }) => self.descends_from_element(fn_id),
                        _ => false,
                    };
                    if base && self.custom_element_names.contains_key(new_target) {
                        if let Some(element) = self.element_for_new_target(
                            doc,
                            self.host_fns.html_element,
                            *new_target,
                        )? {
                            let prev_target = self.pending_new_target.replace(*new_target);
                            let res = self.call_class_constructor(
                                doc,
                                fn_id,
                                element.clone(),
                                values,
                                fuel,
                                depth,
                                event_state,
                            );
                            self.pending_new_target = prev_target;
                            let constructed = res?;
                            return Ok(if constructed.is_object() {
                                constructed
                            } else {
                                element
                            });
                        }
                    }
                }
                // OrdinaryCreateFromConstructor uses newTarget before any initializer
                // executes. A replacement returned by the constructor keeps its own prototype.
                if let Some(ScriptValue::Function(new_target)) = args.get(2) {
                    if *new_target != fn_id
                        && matches!(
                            self.functions.get(fn_id),
                            Some(CallableFn::Class(_) | CallableFn::User { .. })
                        )
                    {
                        let prototype = self.read_script_property(
                            doc,
                            &ScriptValue::Function(*new_target),
                            &ReceiverKey::Named("prototype"),
                            fuel,
                            depth,
                            event_state.as_deref_mut(),
                        )?;
                        let receiver = if prototype.is_object() {
                            self.create_with_prototype(&prototype)?
                        } else {
                            self.alloc_plain_object(Vec::new())?
                        };
                        let previous = self.pending_new_target.replace(*new_target);
                        let result = self.call_class_constructor(
                            doc,
                            fn_id,
                            receiver.clone(),
                            values,
                            fuel,
                            depth,
                            event_state,
                        );
                        self.pending_new_target = previous;
                        let result = result?;
                        return Ok(if result.is_object() { result } else { receiver });
                    }
                }
                let prev_target = match args.get(2) {
                    Some(ScriptValue::Function(new_target)) => {
                        self.pending_new_target.replace(*new_target)
                    }
                    _ => None,
                };
                let created_res = self.construct_function(
                    doc,
                    fn_id,
                    values,
                    fuel,
                    depth,
                    event_state.as_deref_mut(),
                );
                if args
                    .get(2)
                    .is_some_and(|v| matches!(v, ScriptValue::Function(_)))
                {
                    self.pending_new_target = prev_target;
                }
                let created = created_res?;
                // A different `newTarget` gives the object that constructor's prototype.
                if let Some(ScriptValue::Function(new_target)) = args.get(2) {
                    let is_class = matches!(
                        self.functions.get(*new_target),
                        Some(CallableFn::Class(_) | CallableFn::User { .. })
                    );
                    let builtin = match self.functions.get(fn_id) {
                        Some(CallableFn::Host(builtin)) => Some(*builtin),
                        _ => None,
                    };
                    if is_class && builtin.is_some_and(native_base::holds_contents) {
                        return Ok(self.instance_with_base(*new_target, created)?);
                    }
                    if *new_target != fn_id {
                        let prototype = self.read_script_property(
                            doc,
                            &ScriptValue::Function(*new_target),
                            &ReceiverKey::Named("prototype"),
                            fuel,
                            depth,
                            event_state.as_deref_mut(),
                        )?;
                        self.object_static(
                            doc,
                            "setPrototypeOf",
                            vec![created.clone(), prototype],
                            fuel,
                            depth,
                            event_state,
                        )?;
                    }
                }
                Ok(created)
            }
            "apply" => {
                let ScriptValue::Function(fn_id) = target else {
                    return Err(type_error(
                        self,
                        format!(
                            "Reflect.apply: target ({}) is not a function {}",
                            target.type_of(),
                            self.describe_origin()
                        ),
                    ));
                };
                let this = args.get(1).cloned().unwrap_or(ScriptValue::Undefined);
                let values = match args.get(2) {
                    Some(list) => self.array_like_items(doc, list, fuel, depth)?,
                    None => Vec::new(),
                };
                self.call_user_fn_with_this(
                    doc,
                    fn_id,
                    values,
                    Some(this),
                    fuel,
                    depth,
                    event_state,
                )
            }
            "get" => {
                let key = key();
                self.read_script_property(
                    doc,
                    &target,
                    &ReceiverKey::Named(&key),
                    fuel,
                    depth,
                    event_state,
                )
            }
            "has" => self
                .contains_property(doc, &target, &key(), fuel, depth, event_state)
                .map(ScriptValue::Bool),
            "set" => {
                let value = args.get(2).cloned().unwrap_or(ScriptValue::Undefined);
                // A proxy's set trap may forward the original receiver to Reflect.set.
                // Defining a data property on that receiver must not enter the trap again.
                if let (
                    ScriptValue::ObjectRef(target_id),
                    Some(receiver @ ScriptValue::ObjectRef(id)),
                ) = (&target, args.get(3))
                {
                    let key = key();
                    if id != target_id && self.inherited_proxy(receiver, &key).is_some() {
                        if let Some((_, setter)) = self
                            .own_value(&target, &key)
                            .as_ref()
                            .and_then(super::accessors::accessor_parts)
                        {
                            let Some(setter) = setter else {
                                return Ok(ScriptValue::Bool(false));
                            };
                            self.call_user_fn_with_this(
                                doc,
                                setter,
                                vec![value],
                                Some(receiver.clone()),
                                fuel,
                                depth,
                                event_state,
                            )?;
                        } else {
                            if !self.accepts_write(*id, &key)
                                || (self.own_value(&target, &key).is_some()
                                    && !self.accepts_write(*target_id, &key))
                            {
                                return Ok(ScriptValue::Bool(false));
                            }
                            self.set_plain_property(*id, &key, value)?;
                        }
                        return Ok(ScriptValue::Bool(true));
                    }
                }
                // Another receiver gets the property. A proxy stands for its target, which is
                // what a `set` trap that passes its receiver on means.
                let holder = match args.get(3) {
                    Some(receiver @ (ScriptValue::ObjectRef(_) | ScriptValue::Object(_)))
                        if self.proxy_id(receiver).is_none() =>
                    {
                        receiver.clone()
                    }
                    _ => target,
                };
                let written =
                    self.write_property(doc, &holder, &key(), value, fuel, depth, event_state)?;
                Ok(ScriptValue::Bool(!matches!(written, Written::Refused)))
            }
            "deleteProperty" => {
                let (gone, _) =
                    self.delete_property(doc, &target, &key(), fuel, depth, event_state)?;
                Ok(ScriptValue::Bool(gone))
            }
            "ownKeys" => {
                let names = self.all_own_names(doc, &target, fuel, depth, event_state)?;
                let names: Vec<ScriptValue> = names
                    .into_iter()
                    .map(|s| ScriptValue::String(s.into()))
                    .collect();
                self.charge_array_bytes(&names)?;
                Ok(ScriptValue::Array(JsArray::from(names)))
            }
            "getPrototypeOf" | "getOwnPropertyDescriptor" => {
                self.object_static(doc, name, args, fuel, depth, event_state)
            }
            "defineProperty" => {
                match self.object_static(doc, name, args, fuel, depth, event_state) {
                    Ok(_) => Ok(ScriptValue::Bool(true)),
                    Err(EvalAbort::Lumen(err)) if err.message.contains(NOT_ACCEPTED) => {
                        Ok(ScriptValue::Bool(false))
                    }
                    Err(err) => Err(err),
                }
            }
            "setPrototypeOf" | "preventExtensions" => {
                self.object_static(doc, name, args, fuel, depth, event_state)?;
                Ok(ScriptValue::Bool(true))
            }
            "isExtensible" => self.object_static(doc, name, args, fuel, depth, event_state),
            _ => Err(type_error(
                self,
                format!(
                    "Reflect.{name} is not a function {}",
                    self.describe_origin()
                ),
            )),
        }
    }

    fn object_static(
        &mut self,
        doc: &mut Document,
        name: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        self.call_builtin_method(
            doc,
            ScriptValue::Function(self.host_fns.object),
            name,
            args,
            fuel,
            depth,
            event_state,
        )
        .map(|(value, _)| value)
    }
}
