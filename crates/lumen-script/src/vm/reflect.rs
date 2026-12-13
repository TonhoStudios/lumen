//! The `Reflect` object.
//!
//! Each method runs the operation the language already has: `construct` is `new`, `apply` a
//! call with an explicit `this`, `get`/`has` property reads and the `in` operator, and the
//! prototype and descriptor methods the matching `Object` functions. Methods that report
//! success return `true` instead of the object.

use lumen_dom::Document;
use lumen_error::{record, ErrorTier, Subsystem};
use lumen_limits::BudgetCounter;

use super::{EvalAbort, EventRuntimeState, ReceiverKey, ScriptContext, ScriptValue};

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

fn type_error(message: String) -> EvalAbort {
    EvalAbort::Lumen(record(
        ErrorTier::Medium,
        Subsystem::Script,
        "SCRIPT_TYPE_ERROR",
        message,
    ))
}

/// The elements of an argument list (`Reflect.apply(f, this, list)`).
fn list_items(value: Option<&ScriptValue>) -> Vec<ScriptValue> {
    match value {
        Some(ScriptValue::Array(array)) => array.snapshot(),
        _ => Vec::new(),
    }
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
        let key = || {
            args.get(1)
                .map(ScriptValue::to_js_string)
                .unwrap_or_default()
        };
        match name {
            "construct" => {
                let ScriptValue::Function(fn_id) = target else {
                    return Err(type_error(format!(
                        "Reflect.construct: target ({}) is not a constructor {}",
                        target.type_of(),
                        self.describe_origin()
                    )));
                };
                if let Some(ScriptValue::Function(new_target)) = args.get(2) {
                    if let Some(element) = self.element_for_new_target(doc, fn_id, *new_target)? {
                        return Ok(element);
                    }
                }
                let created = self.construct_function(
                    doc,
                    fn_id,
                    list_items(args.get(1)),
                    fuel,
                    depth,
                    event_state.as_deref_mut(),
                )?;
                // A different `newTarget` gives the object that constructor's prototype.
                if let Some(ScriptValue::Function(new_target)) = args.get(2) {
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
                    return Err(type_error(format!(
                        "Reflect.apply: target ({}) is not a function {}",
                        target.type_of(),
                        self.describe_origin()
                    )));
                };
                let this = args.get(1).cloned().unwrap_or(ScriptValue::Undefined);
                self.call_user_fn_with_this(
                    doc,
                    fn_id,
                    list_items(args.get(2)),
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
            "has" => Ok(ScriptValue::Bool(self.has_property(doc, &target, &key()))),
            "set" => {
                let value = args.get(2).cloned().unwrap_or(ScriptValue::Undefined);
                Ok(ScriptValue::Bool(self.reflect_set(
                    doc,
                    &target,
                    &key(),
                    value,
                )?))
            }
            "deleteProperty" => {
                if let ScriptValue::ObjectRef(id) = target {
                    let key = key();
                    if let Some(pairs) = self.plain_objects.get_mut(id) {
                        pairs.retain(|(name, _)| name != &key);
                    }
                }
                Ok(ScriptValue::Bool(true))
            }
            "ownKeys" => {
                self.object_static(doc, "getOwnPropertyNames", args, fuel, depth, event_state)
            }
            "getPrototypeOf" | "getOwnPropertyDescriptor" => {
                self.object_static(doc, name, args, fuel, depth, event_state)
            }
            "setPrototypeOf" | "defineProperty" | "preventExtensions" => {
                self.object_static(doc, name, args, fuel, depth, event_state)?;
                Ok(ScriptValue::Bool(true))
            }
            "isExtensible" => Ok(ScriptValue::Bool(true)),
            _ => Err(type_error(format!(
                "Reflect.{name} is not a function {}",
                self.describe_origin()
            ))),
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

    /// `Reflect.set` on the kinds of objects scripts can store properties on.
    fn reflect_set(
        &mut self,
        doc: &mut Document,
        target: &ScriptValue,
        key: &str,
        value: ScriptValue,
    ) -> Result<bool, EvalAbort> {
        match target {
            ScriptValue::ObjectRef(id) => self.set_plain_property(*id, key, value)?,
            ScriptValue::Function(id) => self.set_function_property(*id, key, value)?,
            ScriptValue::Array(array) => self.set_array_named_property(array, key, value)?,
            ScriptValue::Element(node) => {
                crate::dom_api::set_element_property(self, doc, *node, key, value)?;
            }
            ScriptValue::Object(pairs) => {
                if !crate::dom_api::set_host_object_property(self, doc, pairs, key, value)? {
                    return Ok(false);
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}
