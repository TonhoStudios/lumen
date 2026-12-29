//! `addEventListener`, `removeEventListener` and `dispatchEvent` on objects that are not
//! nodes: `new EventTarget()` and instances of classes that extend it.
//!
//! The listeners are kept on the object itself, in a property scripts cannot see.

use super::*;

const LISTENERS: &str = "__lumen_listeners";

/// Whether an object that is not a node can hold its own listeners.
pub(super) fn can_listen(target: &ScriptValue) -> bool {
    match target {
        ScriptValue::ObjectRef(_) => true,
        ScriptValue::Object(pairs) => {
            matches!(host_object_tag(pairs), Some("instance" | "performance"))
        }
        _ => false,
    }
}

impl ScriptContext {
    /// Whether `stopImmediatePropagation()` was called on an event.
    pub(super) fn script_event_halted(&self, ev_id: usize) -> bool {
        self.script_events
            .get(ev_id)
            .is_some_and(|event| event.immediately_stopped)
    }

    /// An exception of an event listener is reported and the next listener runs; running out
    /// of a budget still ends the dispatch.
    pub(super) fn report_listener_result(
        &mut self,
        doc: &mut Document,
        event_type: &str,
        result: Result<ScriptValue, EvalAbort>,
        listener: usize,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<(), EvalAbort> {
        if result.is_ok() {
            return Ok(());
        }
        let script = self.function_script(listener);
        let what = format!("'{event_type}' event listener");
        self.report_callback_result(doc, &what, result, script, fuel, depth)
    }

    /// Reports the exception of a callback of `script` the engine called: to the page, and to
    /// the log and the console when the page does not cancel it.
    pub(super) fn report_callback_result(
        &mut self,
        doc: &mut Document,
        what: &str,
        result: Result<ScriptValue, EvalAbort>,
        script: Option<u32>,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<(), EvalAbort> {
        let Err(abort) = result else {
            return Ok(());
        };
        self.failed_script = None;
        let Err(abort) = self.report_uncaught(doc, abort, script, fuel, depth) else {
            return Ok(());
        };
        let value = match abort {
            EvalAbort::JsThrow(value) => value,
            EvalAbort::Lumen(err) => match self.caught_error(&err) {
                Some(value) => value,
                None => return Err(EvalAbort::Lumen(err)),
            },
        };
        let text = format_js_exception(self, &value);
        let _logged = record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_LISTENER_ERROR",
            format!("{what}: {text} {}", self.describe_origin()),
        );
        self.push_console_log(format!("Uncaught {text}"))?;
        Ok(())
    }

    /// The listeners of `target`, one `[type, listener, once]` array each.
    fn object_listeners(&self, target: &ScriptValue) -> Option<JsArray> {
        let pairs = match target {
            ScriptValue::ObjectRef(id) => self.plain_objects.get(*id)?.as_slice(),
            // `performance` is held by value: its prototype keeps its listeners, hidden.
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("performance") => {
                let class = self.host_class(pairs)?;
                return match self.fn_prototype_raw_property(class, LISTENERS)? {
                    ScriptValue::Array(list) => Some(list),
                    _ => None,
                };
            }
            ScriptValue::Object(pairs) => {
                self.instance_fields(host_usize_field(pairs, "__lumen_instance_id")?)?
            }
            _ => return None,
        };
        pairs
            .iter()
            .find(|(key, _)| key == LISTENERS)
            .and_then(|(_, list)| match list {
                ScriptValue::Array(list) => Some(list.clone()),
                _ => None,
            })
    }

    pub(super) fn object_event_method(
        &mut self,
        doc: &mut Document,
        target: &ScriptValue,
        method: &str,
        args: &[ScriptValue],
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<ScriptValue, EvalAbort> {
        if method == "dispatchEvent" {
            return self.dispatch_on_object(doc, target, args, fuel, depth);
        }
        let kind = args
            .first()
            .map_or_else(String::new, ScriptValue::to_js_string);
        let listener = args.get(1).cloned().unwrap_or(ScriptValue::Undefined);
        if !matches!(
            listener,
            ScriptValue::Function(_) | ScriptValue::Object(_) | ScriptValue::ObjectRef(_)
        ) {
            return Ok(ScriptValue::Undefined);
        }
        let existing = self.object_listeners(target);
        let position = existing.as_ref().and_then(|list| {
            list.items().iter().position(|entry| {
                listener_parts(entry).is_some_and(|(name, held, _)| {
                    name == kind && operators::strict_eq(&held, &listener)
                })
            })
        });
        if method == "removeEventListener" {
            if let (Some(list), Some(position)) = (existing, position) {
                list.items().remove(position);
            }
            return Ok(ScriptValue::Undefined);
        }
        if position.is_some() {
            return Ok(ScriptValue::Undefined);
        }
        let once = match args.get(2) {
            Some(options @ (ScriptValue::ObjectRef(_) | ScriptValue::Object(_))) => {
                self.get_member_value(doc, options, "once")?.is_truthy()
            }
            _ => false,
        };
        let list = match existing {
            Some(list) => list,
            None => {
                let list = JsArray::from(Vec::new());
                let held = ScriptValue::Array(list.clone());
                match target {
                    ScriptValue::ObjectRef(id) => self.set_plain_property(*id, LISTENERS, held)?,
                    ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("performance") => {
                        if let Some(class) = self.host_class(pairs) {
                            self.set_fn_prototype_property(class, LISTENERS.to_string(), held)?;
                        }
                    }
                    ScriptValue::Object(pairs) => {
                        if let Some(id) = host_usize_field(pairs, "__lumen_instance_id") {
                            self.set_instance_field(id, LISTENERS, held)?;
                        }
                    }
                    _ => {}
                }
                list
            }
        };
        self.alloc_heap(kind.len().saturating_add(64))?;
        list.items().push(ScriptValue::Array(JsArray::from(vec![
            ScriptValue::String(kind.into()),
            listener,
            ScriptValue::Bool(once),
        ])));
        Ok(ScriptValue::Undefined)
    }

    fn dispatch_on_object(
        &mut self,
        doc: &mut Document,
        target: &ScriptValue,
        args: &[ScriptValue],
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<ScriptValue, EvalAbort> {
        let event = args.first().cloned().unwrap_or(ScriptValue::Undefined);
        let ScriptValue::String(kind) = self.get_member_value(doc, &event, "type")? else {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                format!(
                    "dispatchEvent argument must be an Event object, got a value of type {} {}",
                    event.type_of(),
                    self.describe_origin()
                ),
            )));
        };
        let held = self.native_base(&event).unwrap_or_else(|| event.clone());
        let ev_id = match &held {
            ScriptValue::Object(pairs) => host_usize_field(pairs, "__lumen_event_id"),
            _ => None,
        };
        if let Some(state) = ev_id.and_then(|id| self.script_events.get_mut(id)) {
            state.target = None;
            state.current_target = None;
            state.target_object = Some(target.clone());
            state.propagation_stopped = false;
            state.immediately_stopped = false;
        }
        let entries = self
            .object_listeners(target)
            .map(|list| list.snapshot())
            .unwrap_or_default();
        for entry in &entries {
            let Some((name, listener, once)) = listener_parts(entry) else {
                continue;
            };
            if name != kind {
                continue;
            }
            if ev_id.is_some_and(|id| self.script_event_halted(id)) {
                break;
            }
            self.step_fuel(fuel)?;
            if once {
                if let Some(list) = self.object_listeners(target) {
                    list.items()
                        .retain(|held| !operators::strict_eq(held, entry));
                }
            }
            let (callback, this) = match &listener {
                ScriptValue::Function(id) => (Some(*id), target.clone()),
                object => match self.get_member_value(doc, object, "handleEvent")? {
                    ScriptValue::Function(id) => (Some(id), object.clone()),
                    _ => (None, ScriptValue::Undefined),
                },
            };
            let Some(callback) = callback else {
                continue;
            };
            let result = self.call_user_fn_with_this(
                doc,
                callback,
                vec![event.clone()],
                Some(this),
                fuel,
                depth,
                None,
            );
            self.report_listener_result(doc, &kind, result, callback, fuel, depth)?;
        }
        let prevented = ev_id
            .and_then(|id| self.script_events.get(id))
            .is_some_and(|state| state.default_prevented);
        Ok(ScriptValue::Bool(!prevented))
    }
}

/// The type, the listener and the `once` flag of a stored listener.
fn listener_parts(entry: &ScriptValue) -> Option<(String, ScriptValue, bool)> {
    let ScriptValue::Array(parts) = entry else {
        return None;
    };
    match parts.snapshot().as_slice() {
        [ScriptValue::String(kind), listener, once] => {
            Some((kind.clone().to_string(), listener.clone(), once.is_truthy()))
        }
        _ => None,
    }
}
