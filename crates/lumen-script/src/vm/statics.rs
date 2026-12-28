//! Static methods of built-in constructors (`Date.now`, `Array.from`, ...) and the methods of functions (`call`, `apply`, `bind`).

use super::*;

impl ScriptContext {
    pub(super) fn date_static_method(
        &mut self,
        method: &str,
        args: Vec<ScriptValue>,
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        match method {
            "now" => Ok((ScriptValue::Number(current_epoch_ms_int()), None)),
            "parse" => {
                let s = args
                    .first()
                    .map(ScriptValue::to_js_string)
                    .unwrap_or_default();
                Ok((ScriptValue::Number(crate::date::parse(&s)), None))
            }
            "UTC" => {
                let fields: Vec<f64> = args.iter().take(7).map(ScriptValue::to_number).collect();
                Ok((ScriptValue::Number(crate::date::make_date(&fields)), None))
            }
            _ => Ok((ScriptValue::Undefined, None)),
        }
    }

    pub(super) fn array_static_method(
        &mut self,
        doc: &mut Document,
        method: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        match method {
            "isArray" => Ok((
                ScriptValue::Bool(args.first().is_some_and(|value| self.is_array(value))),
                None,
            )),
            "from" => {
                let source = args.first().unwrap_or(&ScriptValue::Undefined);
                let mapper = match args.get(1) {
                    None | Some(ScriptValue::Undefined) => None,
                    Some(ScriptValue::Function(id)) => Some(*id),
                    _ => {
                        return Err(EvalAbort::Lumen(record(
                            ErrorTier::Medium,
                            Subsystem::Script,
                            "SCRIPT_TYPE_ERROR",
                            "Array.from mapper must be callable",
                        )))
                    }
                };
                let mut items = Vec::new();
                self.alloc_heap(16)?;
                let iterable = match source {
                    ScriptValue::Array(_) | ScriptValue::String(_) | ScriptValue::Binary(_) => true,
                    ScriptValue::Object(pairs)
                        if matches!(
                            host_object_tag(pairs),
                            Some("map" | "set" | "iterator" | "generator")
                        ) =>
                    {
                        true
                    }
                    ScriptValue::Object(_) | ScriptValue::ObjectRef(_) => {
                        self.has_property(doc, source, "@@iterator")
                    }
                    ScriptValue::Undefined | ScriptValue::Null => {
                        return Err(EvalAbort::Lumen(record(
                            ErrorTier::Medium,
                            Subsystem::Script,
                            "SCRIPT_TYPE_ERROR",
                            "Array.from requires a source",
                        )))
                    }
                    _ => false,
                };
                if let (true, Some(mapper)) = (iterable, mapper) {
                    let mapped = self.map_iterable(
                        doc,
                        source,
                        (mapper, args.get(2).cloned()),
                        fuel,
                        call_depth,
                        event_state,
                    )?;
                    return Ok((ScriptValue::Array(JsArray::from(mapped)), None));
                }
                let values = if iterable {
                    Some(self.iterable_values(
                        doc,
                        source,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?)
                } else {
                    None
                };
                let length = match &values {
                    Some(values) => values.len(),
                    None => self.get_member_value(doc, source, "length")?.to_number() as usize,
                };
                // Read array-like properties lazily. A callback can change later indices,
                // and an untrusted length must never drive an unchecked allocation.
                for index in 0..length {
                    self.step_fuel(fuel)?;
                    let mut value = match &values {
                        Some(values) => values[index].clone(),
                        None => self.get_member_value(doc, source, &index.to_string())?,
                    };
                    if let Some(id) = mapper {
                        value = self.call_user_fn_with_this(
                            doc,
                            id,
                            vec![value, ScriptValue::Number(index as f64)],
                            args.get(2).cloned(),
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
                    }
                    self.charge_large_string(&value)?;
                    self.alloc_heap(estimate_value_bytes(&value))?;
                    items.push(value);
                }
                Ok((ScriptValue::Array(JsArray::from(items)), None))
            }
            "of" => {
                self.charge_array_bytes(&args)?;
                Ok((ScriptValue::Array(JsArray::from(args)), None))
            }
            _ => Ok((ScriptValue::Undefined, None)),
        }
    }

    /// Whether function `id` was written by a script and can be called with `new`.
    pub(super) fn is_script_class(&self, id: usize) -> bool {
        match self.functions.get(id) {
            Some(CallableFn::Class(_)) => true,
            Some(CallableFn::User { node, .. }) => {
                !node.is_arrow && !node.is_async && !node.is_generator
            }
            _ => false,
        }
    }

    /// `Array.from` and `Array.of` called on another constructor: a new object of `class`
    /// that holds `items`.
    pub(super) fn collect_into(
        &mut self,
        doc: &mut Document,
        class: usize,
        items: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let made = self.construct_function(
            doc,
            class,
            Vec::new(),
            fuel,
            depth,
            event_state.as_deref_mut(),
        )?;
        let length = ScriptValue::Number(items.len() as f64);
        let entries = items
            .into_iter()
            .enumerate()
            .map(|(index, item)| (index.to_string(), item))
            .chain([("length".to_owned(), length)]);
        for (key, value) in entries {
            self.step_fuel(fuel)?;
            self.call_reflect_method(
                doc,
                "set",
                vec![made.clone(), ScriptValue::String(key.into()), value],
                fuel,
                depth,
                event_state.as_deref_mut(),
            )?;
        }
        Ok(made)
    }

    pub(super) fn string_static_method(
        &mut self,
        method: &str,
        args: Vec<ScriptValue>,
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        match method {
            "fromCharCode" => {
                // Two halves of a surrogate pair given together make one character.
                let units = args.iter().map(|v| v.to_number() as i64 as u16);
                let s: String = char::decode_utf16(units)
                    .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
                    .collect();
                self.ensure_heap_room(s.len())?;
                Ok((ScriptValue::String(s.into()), None))
            }
            "fromCodePoint" => {
                let s: String = args
                    .iter()
                    .filter_map(|v| {
                        let code = v.to_number().max(0.0).trunc() as u32;
                        char::from_u32(code)
                    })
                    .collect();
                self.ensure_heap_room(s.len())?;
                Ok((ScriptValue::String(s.into()), None))
            }
            _ => Ok((ScriptValue::Undefined, None)),
        }
    }

    pub(super) fn number_static_method(
        &mut self,
        method: &str,
        args: Vec<ScriptValue>,
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        match method {
            "isNaN" => Ok((
                ScriptValue::Bool(
                    matches!(args.first(), Some(ScriptValue::Number(n)) if n.is_nan()),
                ),
                None,
            )),
            "isFinite" => Ok((
                ScriptValue::Bool(
                    matches!(args.first(), Some(ScriptValue::Number(n)) if n.is_finite()),
                ),
                None,
            )),
            "isInteger" => Ok((
                ScriptValue::Bool(
                    matches!(args.first(), Some(ScriptValue::Number(n)) if n.is_finite() && n.trunc() == *n),
                ),
                None,
            )),
            "isSafeInteger" => Ok((
                ScriptValue::Bool(
                    matches!(args.first(), Some(ScriptValue::Number(n)) if n.is_finite() && n.trunc() == *n && n.abs() <= 9_007_199_254_740_991.0),
                ),
                None,
            )),
            "parseInt" | "parseFloat" => Ok((
                call_global_builtin(self, method, &args)?.unwrap_or(ScriptValue::Number(f64::NAN)),
                None,
            )),
            _ => Ok((ScriptValue::Undefined, None)),
        }
    }

    pub(super) fn symbol_static_method(
        &mut self,
        method: &str,
        args: Vec<ScriptValue>,
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        match method {
            "for" => {
                let key = args
                    .first()
                    .map(ScriptValue::to_js_string)
                    .unwrap_or_default();
                Ok((
                    ScriptValue::String(crate::symbols::registered(&key).into()),
                    None,
                ))
            }
            "keyFor" => Ok((
                match args.first() {
                    Some(ScriptValue::String(symbol)) => crate::symbols::registered_key(symbol)
                        .map_or(ScriptValue::Undefined, |key| {
                            ScriptValue::String(key.to_string().into())
                        }),
                    _ => ScriptValue::Undefined,
                },
                None,
            )),
            "toString" => Ok((
                ScriptValue::String("function Symbol() { [native code] }".into()),
                None,
            )),
            _ => Ok((ScriptValue::Undefined, None)),
        }
    }

    pub(super) fn promise_static_method(
        &mut self,
        doc: &mut Document,
        method: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        match method {
            "resolve" => {
                let val = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                if matches!(val, ScriptValue::Object(ref p) if matches!(host_object_tag(p), Some("promise" | "arena_promise")))
                {
                    return Ok((val, None));
                }
                let pid = self.alloc_promise(PromiseStatus::Fulfilled(val))?;
                Ok((make_arena_promise_object(pid), None))
            }
            "reject" => {
                let err = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                let pid = self.alloc_promise(PromiseStatus::Rejected(err))?;
                Ok((make_arena_promise_object(pid), None))
            }
            "all" | "allSettled" | "race" | "any" => {
                let items = match args.first() {
                    Some(v) => self.iterable_values(doc, v, fuel, call_depth, event_state)?,
                    None => Vec::new(),
                };
                let pid = self.promise_combinator(method, items)?;
                Ok((make_arena_promise_object(pid), None))
            }
            // `{ promise, resolve, reject }`: the promise and the functions that settle it.
            "withResolvers" => {
                let pid = self.alloc_promise(PromiseStatus::Pending)?;
                let resolve = self.functions.len();
                self.functions
                    .push(CallableFn::Host(HostBuiltin::PromiseResolve(pid)));
                let reject = self.functions.len();
                self.functions
                    .push(CallableFn::Host(HostBuiltin::PromiseReject(pid)));
                let object = self.alloc_plain_object(vec![
                    ("promise".to_string(), make_arena_promise_object(pid)),
                    ("resolve".to_string(), ScriptValue::Function(resolve)),
                    ("reject".to_string(), ScriptValue::Function(reject)),
                ])?;
                Ok((object, None))
            }
            // `Promise.try(f, ...args)`: calls `f` now; its result or exception settles the
            // returned promise.
            "try" => {
                let mut args = args.into_iter();
                let callback = args.next().unwrap_or(ScriptValue::Undefined);
                let ScriptValue::Function(fn_id) = callback else {
                    return Err(EvalAbort::Lumen(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_TYPE_ERROR",
                        format!("Promise.try expects a function {}", self.describe_origin()),
                    )));
                };
                let pid = self.alloc_promise(PromiseStatus::Pending)?;
                match self.call_user_fn(doc, fn_id, args.collect(), fuel, call_depth, event_state) {
                    Ok(value) => self.resolve_promise_with(pid, value)?,
                    Err(abort) => self.reject_with_abort(pid, abort)?,
                }
                Ok((make_arena_promise_object(pid), None))
            }
            "toString" => Ok((
                ScriptValue::String("function Promise() { [native code] }".into()),
                None,
            )),
            _ => Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                format!("unknown Promise method '{method}'"),
            ))),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn function_method(
        &mut self,
        doc: &mut Document,
        fn_id: usize,
        receiver: ScriptValue,
        method: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        match method {
            "call" => {
                let this_arg = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                let call_args: Vec<ScriptValue> = args.into_iter().skip(1).collect();
                let res = self.call_user_fn_with_this(
                    doc,
                    fn_id,
                    call_args,
                    Some(this_arg),
                    fuel,
                    call_depth,
                    event_state,
                )?;
                Ok((res, None))
            }
            "apply" => {
                let this_arg = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                let call_args = match args.get(1) {
                    Some(list) => self.array_like_items(doc, list, fuel, call_depth)?,
                    None => Vec::new(),
                };
                let res = self.call_user_fn_with_this(
                    doc,
                    fn_id,
                    call_args,
                    Some(this_arg),
                    fuel,
                    call_depth,
                    event_state,
                )?;
                Ok((res, None))
            }
            "bind" => {
                let this_arg = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                let bound_args: Vec<ScriptValue> = args.into_iter().skip(1).collect();
                let bound_id = self.functions.len();
                self.functions.push(CallableFn::Bound {
                    target: fn_id,
                    this_arg,
                    bound_args,
                });
                Ok((ScriptValue::Function(bound_id), None))
            }
            "hasOwnProperty" | "propertyIsEnumerable" => Ok((
                self.own_property_test(
                    doc,
                    &receiver,
                    method,
                    &args,
                    fuel,
                    call_depth,
                    event_state,
                )?,
                None,
            )),
            "toString" => {
                let text = self.function_text(fn_id);
                self.ensure_heap_room(text.len())?;
                Ok((ScriptValue::String(text.into()), None))
            }
            // Methods inherited from a custom `[[Prototype]]` object, superclass statics,
            // or scripts installed on `Function.prototype` / `Object.prototype`.
            _ => {
                if let Some(proto) = self.function_proto_objects.get(&fn_id).cloned() {
                    if let ScriptValue::Function(inherited) =
                        self.get_member_value(doc, &proto, method)?
                    {
                        let result = self.call_user_fn_with_this(
                            doc,
                            inherited,
                            args,
                            Some(receiver),
                            fuel,
                            call_depth,
                            event_state,
                        )?;
                        return Ok((result, None));
                    }
                }
                if let Some(parent) = self.function_parent(fn_id) {
                    if let Some(StaticMember::Value(ScriptValue::Function(inherited))) =
                        self.static_member(parent, method)
                    {
                        let result = self.call_user_fn_with_this(
                            doc,
                            inherited,
                            args,
                            Some(receiver),
                            fuel,
                            call_depth,
                            event_state,
                        )?;
                        return Ok((result, None));
                    }
                }
                match self.inherited_function_member(method) {
                    ScriptValue::Function(inherited) => {
                        let result = self.call_user_fn_with_this(
                            doc,
                            inherited,
                            args,
                            Some(receiver),
                            fuel,
                            call_depth,
                            event_state,
                        )?;
                        Ok((result, None))
                    }
                    _ => Err(EvalAbort::Lumen(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_TYPE_ERROR",
                        format!(
                            "{}.{method} is not a function {}",
                            self.function_name(fn_id),
                            self.describe_origin()
                        ),
                    ))),
                }
            }
        }
    }
}
