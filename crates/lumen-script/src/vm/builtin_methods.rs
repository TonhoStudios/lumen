//! Methods of built-in receivers (strings, numbers, arrays, host objects, ...).

use super::*;

impl ScriptContext {
    // A saved intrinsic must not look itself up again through a script's replacement.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn call_builtin_method(
        &mut self,
        doc: &mut Document,
        receiver: ScriptValue,
        method: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        if self.is_regexp(&receiver) {
            return self.regexp_method(doc, receiver, method, args, fuel, call_depth, event_state);
        }
        if let Some(primitive) = boxed::primitive_of(&receiver).cloned() {
            return self.call_method(doc, primitive, method, args, fuel, call_depth, event_state);
        }
        match receiver {
            // `Array.apply(...)`, `Object.toString()`: what a constructor has no static method
            // for comes from `Function.prototype`.
            ScriptValue::Function(fn_id) if !self.knows_static(fn_id, method) => self
                .function_method(
                    doc,
                    fn_id,
                    receiver,
                    method,
                    args,
                    fuel,
                    call_depth,
                    event_state,
                ),
            ScriptValue::Function(fn_id) if fn_id == self.host_fns.date => {
                self.date_static_method(method, args)
            }
            ScriptValue::Function(fn_id) if fn_id == self.host_fns.array => {
                self.array_static_method(doc, method, args, fuel, call_depth, event_state)
            }
            ScriptValue::Function(fn_id) if fn_id == self.host_fns.object => {
                self.object_static_method(doc, method, args, fuel, call_depth, event_state)
            }
            ScriptValue::Function(fn_id) if fn_id == self.host_fns.string => {
                self.string_static_method(method, args)
            }
            ScriptValue::Function(fn_id) if fn_id == self.host_fns.number => {
                self.number_static_method(method, args)
            }
            ScriptValue::Function(fn_id) if fn_id == self.host_fns.symbol => {
                self.symbol_static_method(method, args)
            }
            ScriptValue::Function(fn_id) if fn_id == self.host_fns.promise => {
                self.promise_static_method(doc, method, args, fuel, call_depth, event_state)
            }
            ScriptValue::Function(fn_id) => self.function_method(
                doc,
                fn_id,
                receiver,
                method,
                args,
                fuel,
                call_depth,
                event_state,
            ),
            ScriptValue::Element(node_id) => self.element_receiver_method(
                doc,
                node_id,
                method,
                args,
                fuel,
                call_depth,
                event_state,
            ),
            ScriptValue::ObjectRef(id) => self.object_ref_method(
                doc,
                id,
                receiver,
                method,
                args,
                fuel,
                call_depth,
                event_state,
            ),
            ScriptValue::Object(pairs) => self.host_object_method(
                doc,
                pairs.into_vec(),
                method,
                args,
                fuel,
                call_depth,
                event_state,
            ),
            ScriptValue::Array(array) => {
                self.array_receiver_method(doc, array, method, args, fuel, call_depth, event_state)
            }
            ScriptValue::Binary(value) => {
                self.binary_receiver_method(doc, value, method, args, fuel, call_depth, event_state)
            }
            ScriptValue::String(s) => self.string_method(
                doc,
                s.to_string(),
                method,
                args,
                fuel,
                call_depth,
                event_state,
            ),
            ScriptValue::Number(n) => self.number_method(n, method, args),
            ScriptValue::Bool(b) => self.bool_method(b, method),
            ScriptValue::BigInt(value) => self.bigint_method(value, method, &args),
            other => Err(self.method_type_error(format!(
                "cannot call method '{}' on non-object value ({})",
                truncate_chars(method, 64),
                other.type_of()
            ))),
        }
    }
}
