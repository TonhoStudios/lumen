//! Calling functions: user functions, bound functions and host built-ins.

use super::*;

impl ScriptContext {
    pub(super) fn call_user_fn(
        &mut self,
        doc: &mut Document,
        fn_id: usize,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        self.call_user_fn_with_this(doc, fn_id, args, None, fuel, call_depth, event_state)
    }

    /// Calls a function. While a script function runs, the offset of its body stays on
    /// `active_origins`, so errors can say where they happened.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn call_user_fn_with_this(
        &mut self,
        doc: &mut Document,
        fn_id: usize,
        args: Vec<ScriptValue>,
        this_val: Option<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let active = self.active_origins.len();
        let result =
            self.call_fn_with_this(doc, fn_id, args, this_val, fuel, call_depth, event_state);
        self.active_origins.truncate(active);
        if active == 0 && result.is_err() {
            self.failed_script = self.function_script(fn_id);
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn call_fn_with_this(
        &mut self,
        doc: &mut Document,
        fn_id: usize,
        args: Vec<ScriptValue>,
        this_val: Option<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let next_depth = call_depth.saturating_add(1);
        self.check_call_depth(next_depth)?;

        let Some(func) = self.functions.get(fn_id).cloned() else {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                "referenced function does not exist",
            )));
        };
        if matches!(func, CallableFn::Host(HostBuiltin::Collected)) {
            return Err(EvalAbort::Lumen(self.collected_function_error(fn_id)));
        }

        if let CallableFn::Host(builtin) = &func {
            if let Some(base) = this_val
                .as_ref()
                .filter(|_| native_base::reads_contents(*builtin))
                .and_then(|this| self.native_base(this))
            {
                if let (
                    HostBuiltin::ThisMethod(method @ ("then" | "catch" | "finally")),
                    Some(receiver),
                ) = (builtin, this_val.as_ref())
                {
                    if let Some(pid) = arena_promise_id(&base) {
                        let fn_arg = |idx: usize| -> Option<usize> {
                            match args.get(idx) {
                                Some(ScriptValue::Function(id)) => Some(*id),
                                _ => None,
                            }
                        };
                        let (on_ful, on_rej, on_fin) = match *method {
                            "then" => (fn_arg(0), fn_arg(1), None),
                            "catch" => (None, fn_arg(0), None),
                            _ => (None, None, fn_arg(0)),
                        };
                        return self.promise_reaction_with_species(
                            doc,
                            receiver,
                            pid,
                            on_ful,
                            on_rej,
                            on_fin,
                            fuel,
                            call_depth,
                            event_state,
                        );
                    }
                }
                let result = self.call_user_fn_with_this(
                    doc,
                    fn_id,
                    args,
                    Some(base.clone()),
                    fuel,
                    call_depth,
                    event_state,
                )?;
                // `map.set(...)` and `array.sort()` return the object they were called on.
                return Ok(match this_val {
                    Some(this) if operators::strict_eq(&result, &base) => this,
                    _ => result,
                });
            }
        }

        let (node, captured, fn_super_class, origin) = match func {
            CallableFn::Host(builtin) => {
                return match builtin {
                    HostBuiltin::Collected => {
                        Err(EvalAbort::Lumen(self.collected_function_error(fn_id)))
                    }
                    HostBuiltin::Url | HostBuiltin::UrlCanParse => {
                        let mut resolved_args = args;
                        for arg in &mut resolved_args {
                            if matches!(arg, ScriptValue::Object(_) | ScriptValue::ObjectRef(_)) {
                                let is_url_or_loc = matches!(
                                    arg,
                                    ScriptValue::Object(pairs)
                                        if matches!(host_object_tag(pairs), Some("url" | "location"))
                                );
                                if !is_url_or_loc {
                                    if let Ok(ScriptValue::Function(fn_id)) = self
                                        .read_script_property(
                                            doc,
                                            arg,
                                            &ReceiverKey::Named("toString"),
                                            fuel,
                                            call_depth,
                                            event_state.as_deref_mut(),
                                        )
                                    {
                                        if fn_id != self.host_fns.obj_to_string {
                                            if let Ok(str_val) = self.call_fn_with_this(
                                                doc,
                                                fn_id,
                                                Vec::new(),
                                                Some(arg.clone()),
                                                fuel,
                                                call_depth,
                                                event_state.as_deref_mut(),
                                            ) {
                                                *arg = str_val;
                                            }
                                        } else if let Ok(ScriptValue::String(href)) = self
                                            .read_script_property(
                                                doc,
                                                arg,
                                                &ReceiverKey::Named("href"),
                                                fuel,
                                                call_depth,
                                                event_state.as_deref_mut(),
                                            )
                                        {
                                            *arg = ScriptValue::String(href);
                                        }
                                    }
                                }
                            }
                        }
                        if matches!(builtin, HostBuiltin::UrlCanParse) {
                            return Ok(ScriptValue::Bool(crate::dom_api::can_parse_url(
                                self,
                                &resolved_args,
                            )));
                        }
                        match construct_url(self, &resolved_args) {
                            Ok(v) => Ok(v),
                            Err(err) if err.code == "INVALID_URL" => Err(EvalAbort::Lumen(err)),
                            Err(mut err) => {
                                err.message =
                                    format!("{} ({})", err.message, self.describe_origin());
                                Err(EvalAbort::Lumen(err))
                            }
                        }
                    }
                    HostBuiltin::UrlSearchParams => Ok(construct_url_search_params(self, &args)?),
                    HostBuiltin::MutationObserver => Ok(construct_mutation_observer(self, &args)?),
                    HostBuiltin::Proxy => {
                        let target = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                        let handler = args.get(1).cloned().unwrap_or(ScriptValue::Undefined);
                        if !target.is_object() || !handler.is_object() {
                            // Libraries try a proxy and catch the TypeError for values that
                            // cannot have one.
                            let bad = if target.is_object() {
                                &handler
                            } else {
                                &target
                            };
                            return Err(self.guarded_error(
                                "SCRIPT_TYPE_ERROR",
                                "SCRIPT_TYPE_IN_TRY",
                                format!(
                                    "Cannot create proxy with a non-object as target or handler \
                                     (got {}) {}",
                                    bad.type_of(),
                                    self.describe_origin()
                                ),
                            ));
                        }
                        self.alloc_heap(48)?;
                        let id = self.proxies.len();
                        let callable = matches!(target, ScriptValue::Function(_));
                        self.proxies.push((target, handler));
                        if callable {
                            // A proxy of a function stays callable, and `typeof` reports it
                            // as a function; its traps are looked up at each use.
                            let fid = self.functions.len();
                            self.functions
                                .push(CallableFn::Host(HostBuiltin::ProxyCall(id)));
                            return Ok(ScriptValue::Function(fid));
                        }
                        Ok(ScriptValue::Object(
                            vec![
                                (
                                    "__lumen_kind".to_string(),
                                    ScriptValue::String("proxy".into()),
                                ),
                                (
                                    "__lumen_proxy_id".to_string(),
                                    ScriptValue::Number(id as f64),
                                ),
                            ]
                            .into(),
                        ))
                    }
                    HostBuiltin::Promise => {
                        self.builtin_promise(doc, &args, fuel, next_depth, event_state)
                    }
                    HostBuiltin::ProxyCall(pid) => {
                        self.proxy_apply(doc, pid, args, this_val, fuel, next_depth, event_state)
                    }
                    HostBuiltin::PromiseResolve(pid) => {
                        let val = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                        self.resolve_promise_with(pid, val)?;
                        Ok(ScriptValue::Undefined)
                    }
                    HostBuiltin::CombinatorSlot(state, index, mode) => {
                        let val = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                        self.combinator_slot(state, index, mode, val)?;
                        Ok(ScriptValue::Undefined)
                    }
                    HostBuiltin::PromiseReject(pid) => {
                        let err = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                        if !self.promises.get(pid).is_some_and(|entry| entry.locked) {
                            self.settle_promise(pid, false, err)?;
                        }
                        Ok(ScriptValue::Undefined)
                    }
                    HostBuiltin::PromiseCapabilityCapture(slot) => {
                        if let Some(entry) = self.promise_capability_captures.get_mut(slot) {
                            if !matches!(entry.0, ScriptValue::Undefined)
                                || !matches!(entry.1, ScriptValue::Undefined)
                            {
                                return Err(EvalAbort::Lumen(record(
                                    ErrorTier::Medium,
                                    Subsystem::Script,
                                    "SCRIPT_TYPE_ERROR",
                                    "Promise capability executor already called",
                                )));
                            }
                            entry.0 = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                            entry.1 = args.get(1).cloned().unwrap_or(ScriptValue::Undefined);
                        }
                        Ok(ScriptValue::Undefined)
                    }
                    HostBuiltin::SetTimeout => Ok(self.schedule_timer(&args, false)?),
                    HostBuiltin::SetInterval => Ok(self.schedule_timer(&args, true)?),
                    HostBuiltin::ClearTimeout | HostBuiltin::CancelAnimationFrame => {
                        Ok(self.builtin_clear_timer(&args))
                    }
                    HostBuiltin::QueueMicrotask => {
                        let Some(ScriptValue::Function(cb_id)) = args.first() else {
                            return Err(EvalAbort::Lumen(record(
                                ErrorTier::Medium,
                                Subsystem::Script,
                                "SCRIPT_TYPE_ERROR",
                                "queueMicrotask requires a function callback",
                            )));
                        };
                        self.enqueue_microtask(Microtask {
                            reaction: PromiseReaction {
                                on_fulfilled: Some(*cb_id),
                                is_callback: true,
                                ..PromiseReaction::default()
                            },
                            settled_ok: true,
                            settled_value: ScriptValue::Undefined,
                        })?;
                        Ok(ScriptValue::Undefined)
                    }
                    HostBuiltin::RequestAnimationFrame => Ok(self.builtin_raf(&args)?),
                    HostBuiltin::Fetch => {
                        self.execute_fetch_builtin(doc, &args, fuel, call_depth, event_state)
                    }
                    HostBuiltin::Error => {
                        self.make_error(doc, "Error", args, fuel, next_depth, event_state)
                    }
                    HostBuiltin::NamedError(name) => {
                        self.make_error(doc, name, args, fuel, next_depth, event_state)
                    }
                    HostBuiltin::ErrorToString => {
                        let this = this_val.unwrap_or(ScriptValue::Undefined);
                        Ok(ScriptValue::String(
                            (self
                                .error_text(&this)
                                .unwrap_or_else(|| "Error".to_string()))
                            .into(),
                        ))
                    }
                    HostBuiltin::MathMethod(name) => Ok(call_math_method(name, &args)),
                    HostBuiltin::JsonParse => self.json_parse(doc, &args, fuel, next_depth),
                    HostBuiltin::JsonStringify => self.json_stringify(doc, &args, fuel, next_depth),
                    HostBuiltin::GetComputedStyle => Ok(self.get_computed_style(doc, &args)?),
                    test @ (HostBuiltin::IsNaN | HostBuiltin::IsFinite) => {
                        let number = args.first().map_or(f64::NAN, |value| match value {
                            ScriptValue::Array(_) => {
                                ScriptValue::String(value.to_js_string().into()).to_number()
                            }
                            _ => value.to_number(),
                        });
                        let result = if matches!(test, HostBuiltin::IsNaN) {
                            number.is_nan()
                        } else {
                            number.is_finite()
                        };
                        Ok(ScriptValue::Bool(result))
                    }
                    HostBuiltin::GlobalFn("eval") => {
                        self.indirect_eval(doc, args.first(), fuel, next_depth)
                    }
                    HostBuiltin::GlobalFn("requestIdleCallback") => {
                        // Runs as a short timer, told it has a full idle period.
                        let callback = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                        let time_remaining = self.idle_time_remaining_fn();
                        let deadline = self.alloc_plain_object(vec![
                            ("didTimeout".to_string(), ScriptValue::Bool(false)),
                            ("timeRemaining".to_string(), time_remaining),
                        ])?;
                        Ok(self.schedule_timer(
                            &[callback, ScriptValue::Number(1.0), deadline],
                            false,
                        )?)
                    }
                    HostBuiltin::GlobalFn("hostRequest") => Ok(self.library_request(doc, &args)?),
                    HostBuiltin::GlobalFn("reportError") => {
                        let value = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                        let script = self.active_origins.last().map(|origin| origin.script);
                        let result = Err(EvalAbort::JsThrow(value));
                        self.report_callback_result(
                            doc,
                            "reportError",
                            result,
                            script,
                            fuel,
                            next_depth,
                        )?;
                        Ok(ScriptValue::Undefined)
                    }
                    HostBuiltin::GlobalFn("cancelIdleCallback") => {
                        Ok(self.builtin_clear_timer(&args))
                    }
                    HostBuiltin::GlobalFn("structuredClone") => {
                        let value = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                        Ok(self.structured_clone(&value, 0)?)
                    }
                    HostBuiltin::GlobalFn(name) => {
                        let args = self.primitive_arguments(
                            doc,
                            name,
                            args,
                            fuel,
                            next_depth,
                            event_state,
                        )?;
                        Ok(call_global_builtin(self, name, &args)?
                            .unwrap_or(ScriptValue::Undefined))
                    }
                    HostBuiltin::ArrayMethod(name)
                        if this_val
                            .as_ref()
                            .is_some_and(|this| self.proxy_id(this).is_some()) =>
                    {
                        let this = this_val.unwrap_or(ScriptValue::Undefined);
                        self.array_method_through_proxy(doc, &this, name, args, fuel, next_depth)
                    }
                    HostBuiltin::ArrayMethod(name) => self
                        .invoke_array_method(
                            doc,
                            name,
                            this_val,
                            args,
                            fuel,
                            next_depth,
                            event_state,
                        )
                        .map(|(value, _)| value),
                    HostBuiltin::PromiseStaticMethod(name) => self
                        .call_builtin_method(
                            doc,
                            ScriptValue::Function(self.host_fns.promise),
                            name,
                            args,
                            fuel,
                            next_depth,
                            event_state,
                        )
                        .map(|(value, _)| value),
                    HostBuiltin::ThisMethod(name) | HostBuiltin::CollectionMethod(name) => {
                        let receiver = this_val.unwrap_or(ScriptValue::Undefined);
                        self.calling_native = matches!(receiver, ScriptValue::Object(_));
                        self.native_receiver_call = true;
                        let result = self.call_method(
                            doc,
                            receiver,
                            name,
                            args,
                            fuel,
                            next_depth,
                            event_state,
                        );
                        self.calling_native = false;
                        result.map(|(value, _)| value)
                    }
                    HostBuiltin::StringStaticMethod(name) => self
                        .call_builtin_method(
                            doc,
                            ScriptValue::Function(self.host_fns.string),
                            name,
                            args,
                            fuel,
                            next_depth,
                            event_state,
                        )
                        .map(|(value, _)| value),
                    HostBuiltin::StringMethod(name) => {
                        let receiver = match this_val {
                            Some(value)
                                if !matches!(value, ScriptValue::Undefined | ScriptValue::Null) =>
                            {
                                value
                            }
                            _ => {
                                return Err(EvalAbort::Lumen(record(
                                    ErrorTier::Medium,
                                    Subsystem::Script,
                                    "SCRIPT_TYPE_ERROR",
                                    format!(
                                        "String.prototype.{name} called on null or undefined {}",
                                        self.describe_origin()
                                    ),
                                )))
                            }
                        };
                        // Converting an object here would call this same method again.
                        if matches!(name, "toString" | "valueOf")
                            && boxed::primitive_of(&receiver).is_none()
                            && self.converts_through_methods(&receiver)
                        {
                            return Err(self.method_type_error(format!(
                                "String.prototype.{name} requires that 'this' be a String"
                            )));
                        }
                        let text = self.to_text(
                            doc,
                            receiver,
                            fuel,
                            next_depth,
                            event_state.as_deref_mut(),
                        )?;
                        // The native method itself, not a replacement on `String.prototype`.
                        self.string_method(
                            doc,
                            text.into(),
                            name,
                            args,
                            fuel,
                            next_depth,
                            event_state,
                        )
                        .map(|(value, _)| value)
                    }
                    HostBuiltin::DateGetter(name) => {
                        if !matches!(&this_val, Some(ScriptValue::Object(pairs)) if host_object_tag(pairs) == Some("date"))
                        {
                            return Err(EvalAbort::Lumen(record(
                                ErrorTier::Medium,
                                Subsystem::Script,
                                "SCRIPT_TYPE_ERROR",
                                "Date getter requires a Date receiver",
                            )));
                        }
                        self.call_builtin_method(
                            doc,
                            this_val.unwrap_or(ScriptValue::Undefined),
                            name,
                            args,
                            fuel,
                            next_depth,
                            event_state,
                        )
                        .map(|(value, _)| value)
                    }
                    HostBuiltin::RegExpMethod(name) => {
                        let recv = this_val.unwrap_or(ScriptValue::Undefined);
                        self.native_regexp_method(
                            doc,
                            recv,
                            name,
                            args,
                            fuel,
                            next_depth,
                            event_state,
                        )
                        .map(|(value, _)| value)
                    }
                    HostBuiltin::FunctionMethod(name) => {
                        let recv = this_val.unwrap_or(ScriptValue::Undefined);
                        self.native_receiver_call = true;
                        self.call_method(doc, recv, name, args, fuel, next_depth, event_state)
                            .map(|(value, _)| value)
                    }
                    HostBuiltin::ConsoleMethod(name) => self
                        .call_method(
                            doc,
                            make_console_object(),
                            name,
                            args,
                            fuel,
                            next_depth,
                            event_state,
                        )
                        .map(|(value, _)| value),
                    HostBuiltin::DateStaticMethod(name) => {
                        self.date_static_method(name, args).map(|(value, _)| value)
                    }
                    HostBuiltin::SymbolStaticMethod(name) => self
                        .symbol_static_method(name, args)
                        .map(|(value, _)| value),
                    HostBuiltin::NumberStaticMethod(name) => self
                        .call_builtin_method(
                            doc,
                            ScriptValue::Function(self.host_fns.number),
                            name,
                            args,
                            fuel,
                            next_depth,
                            event_state,
                        )
                        .map(|(value, _)| value),
                    HostBuiltin::ArrayStaticMethod(name) => {
                        let (made, _) = self.call_builtin_method(
                            doc,
                            ScriptValue::Function(self.host_fns.array),
                            name,
                            args,
                            fuel,
                            next_depth,
                            event_state.as_deref_mut(),
                        )?;
                        match (this_val, &made) {
                            (Some(ScriptValue::Function(class)), ScriptValue::Array(items))
                                if matches!(name, "from" | "of") && self.is_script_class(class) =>
                            {
                                let items = items.items().to_vec();
                                self.collect_into(doc, class, items, fuel, next_depth, event_state)
                            }
                            _ => Ok(made),
                        }
                    }
                    HostBuiltin::ReflectMethod(name) => {
                        self.call_reflect_method(doc, name, args, fuel, next_depth, event_state)
                    }
                    HostBuiltin::ObjectStaticMethod(name) => self
                        .call_builtin_method(
                            doc,
                            ScriptValue::Function(self.host_fns.object),
                            name,
                            args,
                            fuel,
                            next_depth,
                            event_state,
                        )
                        .map(|(value, _)| value),
                    HostBuiltin::HistoryMethod(name) => {
                        Ok(crate::dom_api::call_history_method(self, name, &args)?)
                    }
                    HostBuiltin::StorageMethod(name) => {
                        let Some(ScriptValue::Object(pairs)) = &this_val else {
                            return Err(self.method_type_error(format!(
                                "Storage.prototype.{name} called on an incompatible receiver"
                            )));
                        };
                        let Some(is_local) = crate::dom_api::host_storage_is_local(pairs) else {
                            return Err(self.method_type_error(format!(
                                "Storage.prototype.{name} called on an incompatible receiver"
                            )));
                        };
                        Ok(crate::dom_api::call_storage_method(
                            self, is_local, name, &args,
                        )?)
                    }
                    HostBuiltin::PerformanceEntryToJson => {
                        let Some(ref target) = this_val else {
                            return Err(self.method_type_error(
                                "PerformanceEntry.prototype.toJSON called on an incompatible receiver"
                                    .to_owned(),
                            ));
                        };
                        let pairs: Vec<(String, ScriptValue)> = self
                            .object_properties(target)
                            .map(|entries| {
                                entries
                                    .iter()
                                    .filter(|(k, v)| {
                                        !k.starts_with("__lumen_")
                                            && !k.starts_with("@@")
                                            && !matches!(v, ScriptValue::Function(_))
                                    })
                                    .cloned()
                                    .collect()
                            })
                            .unwrap_or_default();
                        Ok(self.alloc_plain_object(pairs)?)
                    }
                    HostBuiltin::RegistryMethod(name) => {
                        let Some(receiver @ ScriptValue::Object(_)) = this_val else {
                            return Err(EvalAbort::Lumen(record(
                                ErrorTier::Medium,
                                Subsystem::Script,
                                "SCRIPT_TYPE_ERROR",
                                "custom element method needs a registry",
                            )));
                        };
                        if !matches!(&receiver,ScriptValue::Object(p) if host_object_tag(p)==Some("custom_elements"))
                        {
                            return Err(EvalAbort::Lumen(record(
                                ErrorTier::Medium,
                                Subsystem::Script,
                                "SCRIPT_TYPE_ERROR",
                                "invalid custom element registry",
                            )));
                        }
                        // Straight to the native method: `call_method` would find a page
                        // wrapper stored under the same name and call it again.
                        let (value, _) = self.call_builtin_method(
                            doc,
                            receiver,
                            name,
                            args,
                            fuel,
                            next_depth,
                            event_state,
                        )?;
                        if self.has_pending_reactions() {
                            self.flush_elements(doc, fuel, next_depth)?;
                        }
                        Ok(value)
                    }
                    HostBuiltin::DomGetter(name) => {
                        let value = match this_val {
                            Some(ScriptValue::Element(node)) if name == "outerHTML" => {
                                crate::dom_api::outer_html(self, doc, node)?
                            }
                            Some(ScriptValue::Element(node)) => {
                                if crate::dom_api::is_geometry_property(name) {
                                    self.settle_layout(doc, node);
                                }
                                get_element_property(self, doc, node, name)?
                            }
                            Some(ScriptValue::Object(pairs))
                                if host_object_tag(&pairs) == Some("document") =>
                            {
                                let root = doc.root();
                                get_element_property(self, doc, root, name)?
                            }
                            Some(ScriptValue::Object(pairs))
                                if host_object_tag(&pairs) == Some("history") =>
                            {
                                match name {
                                    "length" => ScriptValue::Number(self.history_length() as f64),
                                    "state" => self.history_state().clone(),
                                    _ => ScriptValue::Undefined,
                                }
                            }
                            _ => ScriptValue::Undefined,
                        };
                        Ok(value)
                    }
                    HostBuiltin::DomSetter(name) => {
                        let mut val = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                        if let Some(receiver) = &this_val {
                            val = self.dom_property_text(
                                doc,
                                receiver,
                                name,
                                val,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?;
                        }
                        match this_val {
                            Some(ScriptValue::Element(node)) => {
                                set_element_property(self, doc, node, name, val)?;
                            }
                            Some(ScriptValue::Object(pairs))
                                if host_object_tag(&pairs) == Some("document") =>
                            {
                                let root = doc.root();
                                set_element_property(self, doc, root, name, val)?;
                            }
                            _ => {}
                        }
                        Ok(ScriptValue::Undefined)
                    }
                    HostBuiltin::DomMethod(name) => {
                        let args = match &this_val {
                            Some(receiver) => self.dom_method_text(
                                doc,
                                receiver,
                                name,
                                args,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?,
                            None => args,
                        };
                        let value = match this_val {
                            // `EventTarget.prototype.dispatchEvent.call(window, event)`.
                            Some(ScriptValue::Object(pairs))
                                if name == "dispatchEvent"
                                    && dispatches_at_document_root(&pairs) =>
                            {
                                return self.dispatch_at_root(
                                    doc,
                                    &pairs,
                                    &args,
                                    fuel,
                                    call_depth,
                                    event_state,
                                );
                            }
                            Some(ScriptValue::Element(node)) if name == "dispatchEvent" => {
                                return self.dispatch_script_event(
                                    doc,
                                    node,
                                    &args,
                                    fuel,
                                    call_depth,
                                    event_state,
                                );
                            }
                            Some(ScriptValue::Object(pairs))
                                if host_object_tag(&pairs) == Some("document")
                                    && crate::dom_api::DOCUMENT_PROTOTYPE_METHODS
                                        .contains(&name) =>
                            {
                                crate::dom_api::call_document_method(self, doc, name, args)?
                            }
                            Some(ScriptValue::Object(pairs))
                                if host_object_tag(&pairs) == Some("document") =>
                            {
                                let root = doc.root();
                                call_element_method(self, doc, root, name, args)?
                            }
                            Some(ScriptValue::Element(node)) => {
                                call_element_method(self, doc, node, name, args)?
                            }
                            // Script-backed documents (`DOMParser.parseFromString`,
                            // `DOMImplementation.createHTMLDocument`, `iframe.contentDocument`)
                            // store their root fragment in `__lib_holder`; allow extracted
                            // `Document.prototype.*` / `Element.prototype.*` methods via `.call()`.
                            Some(
                                ref target @ (ScriptValue::ObjectRef(_) | ScriptValue::Object(_)),
                            ) if matches!(
                                self.object_properties(target).and_then(|pairs| {
                                    pairs
                                        .iter()
                                        .find(|(k, _)| k == "__lib_holder")
                                        .map(|(_, v)| v)
                                }),
                                Some(ScriptValue::Element(_))
                            ) =>
                            {
                                let Some(ScriptValue::Element(holder)) =
                                    self.object_properties(target).and_then(|pairs| {
                                        pairs
                                            .iter()
                                            .find(|(k, _)| k == "__lib_holder")
                                            .map(|(_, v)| v.clone())
                                    })
                                else {
                                    unreachable!()
                                };
                                call_element_method(self, doc, holder, name, args)?
                            }
                            // WebIDL §3.7.4.1: `EventTarget` is inherited by `[Global]` `Window`,
                            // so `null` / `undefined` receivers default to `window` even in strict
                            // mode (`EventTarget.prototype.addEventListener.call(undefined, ...)`).
                            None | Some(ScriptValue::Undefined | ScriptValue::Null)
                                if matches!(
                                    name,
                                    "addEventListener" | "removeEventListener" | "dispatchEvent"
                                ) =>
                            {
                                let ScriptValue::Object(pairs) = make_window_object() else {
                                    unreachable!()
                                };
                                call_host_object_method(self, doc, &pairs, name, args, event_state)?
                                    .unwrap_or(ScriptValue::Undefined)
                            }
                            // `EventTarget.prototype.addEventListener.call(window, ...)`.
                            Some(ScriptValue::Object(pairs))
                                if matches!(
                                    name,
                                    "addEventListener" | "removeEventListener" | "dispatchEvent"
                                ) && matches!(
                                    host_object_tag(&pairs),
                                    Some("window" | "abort_signal" | "media_query_list")
                                ) =>
                            {
                                call_host_object_method(self, doc, &pairs, name, args, event_state)?
                                    .unwrap_or(ScriptValue::Undefined)
                            }
                            Some(target)
                                if matches!(
                                    name,
                                    "addEventListener" | "removeEventListener" | "dispatchEvent"
                                ) && object_events::can_listen(&target) =>
                            {
                                return self.object_event_method(
                                    doc, &target, name, &args, fuel, next_depth,
                                );
                            }
                            other => {
                                let receiver = match &other {
                                    None => "no receiver".to_string(),
                                    Some(ScriptValue::Object(pairs)) => host_object_tag(pairs)
                                        .map_or_else(
                                            || "a plain object".to_string(),
                                            |tag| format!("a {tag} host object"),
                                        ),
                                    Some(ScriptValue::Null) => "null".to_string(),
                                    Some(ScriptValue::ObjectRef(_)) => {
                                        "a script object that is not a node".to_string()
                                    }
                                    Some(value) => format!("a value of type {}", value.type_of()),
                                };
                                return Err(self.method_type_error(format!(
                                    "{name} called on an incompatible receiver ({receiver})"
                                )));
                            }
                        };
                        // Custom element reactions run when a DOM method returns, however
                        // it was called (`Element.prototype.setAttribute.call(el, ...)`).
                        if self.has_pending_reactions() {
                            self.flush_elements(doc, fuel, next_depth)?;
                        }
                        Ok(value)
                    }
                    HostBuiltin::NodeMethod(name) => {
                        let args = match &this_val {
                            Some(receiver) => self.dom_method_text(
                                doc,
                                receiver,
                                name,
                                args,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?,
                            None => args,
                        };
                        let node = match this_val {
                            Some(ScriptValue::Element(node)) => node,
                            Some(ScriptValue::Object(pairs))
                                if host_object_tag(&pairs) == Some("document") =>
                            {
                                doc.root()
                            }
                            _ => {
                                return Err(EvalAbort::Lumen(record(
                                    ErrorTier::Medium,
                                    Subsystem::Script,
                                    "SCRIPT_TYPE_ERROR",
                                    format!("{name} requires a DOM node receiver"),
                                )))
                            }
                        };
                        let value = call_element_method(self, doc, node, name, args)?;
                        if self.has_pending_reactions() {
                            self.flush_elements(doc, fuel, next_depth)?;
                        }
                        Ok(value)
                    }
                    HostBuiltin::MakeIterator => {
                        // A `String` object gives the characters of its text.
                        let this_val = match this_val.as_ref().and_then(boxed::primitive_of) {
                            Some(primitive) => Some(primitive.clone()),
                            None => this_val,
                        };
                        if let Some(ScriptValue::Object(ref pairs)) = this_val {
                            if matches!(
                                host_object_tag(pairs),
                                Some("iterator" | "generator" | "async_generator")
                            ) {
                                return Ok(this_val.unwrap_or(ScriptValue::Undefined));
                            }
                        }
                        if let Some(ScriptValue::Object(pairs)) = &this_val {
                            if let (Some(kind), Some((collection, slot))) =
                                (host_object_tag(pairs), CollectionSlot::of(pairs))
                            {
                                if matches!(kind, "map" | "set") {
                                    let projection = if collection.holds_values() {
                                        CollectionProjection::Values
                                    } else {
                                        CollectionProjection::Entries
                                    };
                                    let class = if kind == "map" {
                                        "map_iterator"
                                    } else {
                                        "set_iterator"
                                    };
                                    return Ok(
                                        self.collection_iterator_over(slot, projection, class)
                                    );
                                }
                            }
                        }
                        let items = match &this_val {
                            Some(value) if self.proxy_id(value).is_some() => {
                                self.array_like_items(doc, value, fuel, next_depth)?
                            }
                            Some(value) => {
                                self.iterable_values(doc, value, fuel, next_depth, event_state)?
                            }
                            None => Vec::new(),
                        };
                        let kind = match &this_val {
                            Some(ScriptValue::String(_)) => "string_iterator",
                            Some(ScriptValue::Object(pairs)) => match host_object_tag(pairs) {
                                Some("map") => "map_iterator",
                                Some("set") => "set_iterator",
                                _ => "array_iterator",
                            },
                            _ => "array_iterator",
                        };
                        Ok(self.iterator_over(items, kind))
                    }
                    HostBuiltin::Number => {
                        let n = match args.into_iter().next() {
                            Some(value) => self
                                .to_primitive(
                                    doc,
                                    value,
                                    Hint::Number,
                                    fuel,
                                    next_depth,
                                    event_state,
                                )?
                                .to_number(),
                            None => 0.0,
                        };
                        Ok(ScriptValue::Number(n))
                    }
                    // `Date()` without `new` returns the current time as text.
                    HostBuiltin::Date if self.pending_new_target.take().is_none() => {
                        Ok(ScriptValue::String(
                            (crate::date::format(current_epoch_ms_int(), "toString")).into(),
                        ))
                    }
                    HostBuiltin::Date => {
                        let ms = match args.as_slice() {
                            [] => current_epoch_ms_int(),
                            [ScriptValue::String(text)] => crate::date::parse(text),
                            [ScriptValue::Object(pairs)]
                                if host_object_tag(pairs) == Some("date") =>
                            {
                                let epoch = pairs
                                    .iter()
                                    .find(|(k, _)| k == "__lumen_epoch_ms")
                                    .and_then(|(_, v)| match v {
                                        ScriptValue::Array(arr) => arr.items().first().cloned(),
                                        _ => None,
                                    })
                                    .map_or(f64::NAN, |v| v.to_number());
                                crate::date::time_clip(epoch)
                            }
                            [value] => {
                                let prim = self.to_primitive(
                                    doc,
                                    value.clone(),
                                    coercion::Hint::Default,
                                    fuel,
                                    next_depth,
                                    event_state,
                                )?;
                                match prim {
                                    ScriptValue::String(text) => crate::date::parse(&text),
                                    other => crate::date::time_clip(other.to_number()),
                                }
                            }
                            fields => crate::date::make_date(
                                &fields
                                    .iter()
                                    .take(7)
                                    .map(ScriptValue::to_number)
                                    .collect::<Vec<_>>(),
                            ),
                        };
                        Ok(make_date_object(ms))
                    }
                    HostBuiltin::RegExp => {
                        // Called without `new`, a regular expression comes back as it is.
                        let constructing = self.pending_new_target.take().is_some();
                        if let (false, Some(pattern), None | Some(ScriptValue::Undefined)) =
                            (constructing, args.first(), args.get(1))
                        {
                            if self.is_regexp(pattern)
                                && !matches!(
                                    self.get_member_value(doc, pattern, "@@match")?,
                                    ScriptValue::Bool(false)
                                )
                                && matches!(
                                    self.get_member_value(doc, pattern, "constructor")?,
                                    ScriptValue::Function(class) if class == fn_id
                                )
                            {
                                return Ok(pattern.clone());
                            }
                        }
                        let (source, flags) = self.regexp_arguments(&args);
                        Ok(self.new_regexp(&source, &flags)?)
                    }
                    HostBuiltin::Object
                        if fn_id == self.host_fns.html_element
                            && matches!(this_val, Some(ScriptValue::Element(_))) =>
                    {
                        Ok(this_val.unwrap_or(ScriptValue::Undefined))
                    }
                    HostBuiltin::Object if fn_id == self.host_fns.function => self
                        .construct_function_from_source(doc, &args, false, false, fuel, next_depth),
                    HostBuiltin::Object if fn_id == self.host_fns.async_function => self
                        .construct_function_from_source(doc, &args, true, false, fuel, next_depth),
                    HostBuiltin::Object if fn_id == self.host_fns.generator_function => self
                        .construct_function_from_source(doc, &args, false, true, fuel, next_depth),
                    HostBuiltin::Object if fn_id == self.host_fns.async_generator_function => self
                        .construct_function_from_source(doc, &args, true, true, fuel, next_depth),
                    HostBuiltin::Object if fn_id == self.host_fns.object => {
                        Ok(self.object_from(args.into_iter().next())?)
                    }
                    // DOM Living Standard §4.7 `new DocumentFragment()`, §4.11 `new Text(data)`,
                    // §4.12 `new Comment(data)`.
                    HostBuiltin::Object if fn_id == self.host_fns.document_fragment => {
                        let id = doc.create_element("div", &[])?;
                        self.register_document_fragment(id)?;
                        Ok(ScriptValue::Element(id))
                    }
                    HostBuiltin::Object if self.text_interface == Some(fn_id) => {
                        let text = args
                            .first()
                            .filter(|v| !matches!(v, ScriptValue::Undefined))
                            .map(ScriptValue::to_js_string)
                            .unwrap_or_default();
                        let id = doc.create_text(&text)?;
                        self.mark_dom_mutated();
                        Ok(ScriptValue::Element(id))
                    }
                    HostBuiltin::Object if self.comment_interface == Some(fn_id) => {
                        let data = args
                            .first()
                            .filter(|v| !matches!(v, ScriptValue::Undefined))
                            .map(ScriptValue::to_js_string)
                            .unwrap_or_default();
                        let id = doc.create_comment(&data)?;
                        Ok(ScriptValue::Element(id))
                    }
                    // Only classes that extend `Iterator` make one.
                    HostBuiltin::Object if fn_id == self.host_fns.iterator => {
                        Err(self.method_type_error("Iterator cannot be called".to_owned()))
                    }
                    HostBuiltin::Object => match args.first() {
                        Some(v @ (ScriptValue::Object(_) | ScriptValue::ObjectRef(_))) => {
                            Ok(v.clone())
                        }
                        _ => Ok(self.alloc_plain_object(Vec::new())?),
                    },

                    HostBuiltin::EventTarget => Ok(self.alloc_plain_object(vec![(
                        "__lumen_proto_fn_id".to_string(),
                        ScriptValue::Number(self.host_fns.event_target as f64),
                    )])?),
                    HostBuiltin::Array => {
                        let items = if args.len() == 1 {
                            if let ScriptValue::Number(n) = args[0] {
                                if n < 0.0 || n.fract() != 0.0 || n > f64::from(u32::MAX) {
                                    return Err(EvalAbort::Lumen(record(
                                        ErrorTier::Medium,
                                        Subsystem::Script,
                                        "SCRIPT_RANGE_ERROR",
                                        format!("Invalid array length {}", self.describe_origin()),
                                    )));
                                }
                                let len = n as usize;
                                self.ensure_heap_room(
                                    len.saturating_mul(std::mem::size_of::<ScriptValue>()),
                                )?;
                                vec![ScriptValue::ArrayHole; len]
                            } else {
                                args
                            }
                        } else {
                            args
                        };
                        self.charge_array_bytes(&items)?;
                        Ok(ScriptValue::Array(JsArray::from(items)))
                    }
                    HostBuiltin::Symbol => {
                        let description = args
                            .first()
                            .filter(|value| !matches!(value, ScriptValue::Undefined))
                            .map(ScriptValue::to_js_string);
                        let id = self.next_symbol_id;
                        self.next_symbol_id = self.next_symbol_id.saturating_add(1);
                        Ok(ScriptValue::String(
                            (crate::symbols::unique(id, description.as_deref())).into(),
                        ))
                    }
                    HostBuiltin::Map | HostBuiltin::WeakMap => {
                        let kind = if matches!(builtin, HostBuiltin::WeakMap) {
                            Collection::WeakMap
                        } else {
                            Collection::Map
                        };
                        let items = match args.first() {
                            None | Some(ScriptValue::Undefined | ScriptValue::Null) => Vec::new(),
                            Some(source) => {
                                self.iterable_values(doc, source, fuel, next_depth, event_state)?
                            }
                        };
                        Ok(self.construct_map(kind, items)?)
                    }
                    HostBuiltin::Set | HostBuiltin::WeakSet => {
                        let kind = if matches!(builtin, HostBuiltin::WeakSet) {
                            Collection::WeakSet
                        } else {
                            Collection::Set
                        };
                        let items = match args.first() {
                            None | Some(ScriptValue::Undefined | ScriptValue::Null) => Vec::new(),
                            Some(source) => {
                                self.iterable_values(doc, source, fuel, next_depth, event_state)?
                            }
                        };
                        Ok(self.construct_set(kind, items)?)
                    }
                    HostBuiltin::Event => Ok(construct_event(self, &args, false)?),
                    HostBuiltin::CustomEvent => Ok(construct_event(self, &args, true)?),
                    HostBuiltin::AbortController => Ok(construct_abort_controller(self)?),
                    HostBuiltin::Image => Ok(ScriptValue::Object(
                        vec![
                            ("tagName".to_string(), ScriptValue::String("IMG".into())),
                            ("src".to_string(), ScriptValue::String(String::new().into())),
                            (
                                "width".to_string(),
                                args.first().cloned().unwrap_or(ScriptValue::Number(0.0)),
                            ),
                            (
                                "height".to_string(),
                                args.get(1).cloned().unwrap_or(ScriptValue::Number(0.0)),
                            ),
                            ("complete".to_string(), ScriptValue::Bool(false)),
                        ]
                        .into(),
                    )),
                    HostBuiltin::XmlHttpRequest => Ok(self.construct_xhr()?),
                    HostBuiltin::Request => Ok(self.construct_request(&args)?),
                    HostBuiltin::Intl(kind) => {
                        let options = args
                            .get(1)
                            .and_then(|value| self.object_properties(value))
                            .map(<[(String, ScriptValue)]>::to_vec)
                            .unwrap_or_default();
                        Ok(intl::construct(kind, args.first(), &options))
                    }
                    HostBuiltin::Headers | HostBuiltin::FormData => {
                        Ok(self.construct_map(Collection::Map, Vec::new())?)
                    }
                    HostBuiltin::NoopObserver => Ok(ScriptValue::Object(
                        vec![
                            (
                                "__lumen_kind".to_string(),
                                ScriptValue::String("noop_observer".into()),
                            ),
                            crate::dom_api::new_identity(),
                        ]
                        .into(),
                    )),
                    HostBuiltin::MessageChannel => Ok(self.construct_message_channel()?),
                    HostBuiltin::TextEncoder => Ok(ScriptValue::Object(
                        vec![
                            (
                                "__lumen_kind".to_string(),
                                ScriptValue::String("text_encoder".into()),
                            ),
                            crate::dom_api::new_identity(),
                            ("encoding".to_string(), ScriptValue::String("utf-8".into())),
                        ]
                        .into(),
                    )),
                    HostBuiltin::TextDecoder => {
                        let label = match args.first() {
                            None | Some(ScriptValue::Undefined) => "utf-8".to_string(),
                            Some(label) => label.to_js_string(),
                        };
                        let Some(encoding) = encoding::text_encoding(&label) else {
                            return Err(EvalAbort::Lumen(record(
                                ErrorTier::Medium,
                                Subsystem::Script,
                                "SCRIPT_RANGE_ERROR",
                                format!(
                                    "The encoding label provided ('{}') is invalid",
                                    truncate_chars(&label, 64)
                                ),
                            )));
                        };
                        let mut fields = vec![
                            (
                                "__lumen_kind".to_string(),
                                ScriptValue::String("text_decoder".into()),
                            ),
                            crate::dom_api::new_identity(),
                            (
                                "encoding".to_string(),
                                ScriptValue::String(encoding.to_string().into()),
                            ),
                        ];
                        for name in ["fatal", "ignoreBOM"] {
                            let given = match args.get(1) {
                                Some(options) => {
                                    self.get_member_value(doc, options, name)?.is_truthy()
                                }
                                None => false,
                            };
                            fields.push((name.to_string(), ScriptValue::Bool(given)));
                        }
                        Ok(ScriptValue::Object(fields.into()))
                    }
                    HostBuiltin::Binary(kind) if self.pending_new_target.take().is_none() => {
                        Err(self.method_type_error(format!(
                            "Constructor {} requires 'new'",
                            kind.class_name()
                        )))
                    }
                    HostBuiltin::Binary(kind) => {
                        self.construct_binary(doc, kind, &args, fuel, next_depth, event_state)
                    }
                    HostBuiltin::TypedArrayBase => Err(EvalAbort::Lumen(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_TYPE_ERROR",
                        "Abstract class TypedArray not directly constructable",
                    ))),
                    HostBuiltin::BinaryMethod(name) => self.call_binary_native(
                        doc,
                        &this_val.unwrap_or(ScriptValue::Undefined),
                        name,
                        args,
                        fuel,
                        next_depth,
                        event_state,
                    ),
                    HostBuiltin::IsBinaryView => Ok(ScriptValue::Bool(
                        args.first().is_some_and(|value| self.is_binary_view(value)),
                    )),
                    HostBuiltin::ObjHasOwnProperty | HostBuiltin::ObjPropertyIsEnumerable => {
                        let method = match builtin {
                            HostBuiltin::ObjHasOwnProperty => "hasOwnProperty",
                            _ => "propertyIsEnumerable",
                        };
                        let receiver = this_val.unwrap_or(ScriptValue::Undefined);
                        self.own_property_test(
                            doc,
                            &receiver,
                            method,
                            &args,
                            fuel,
                            next_depth,
                            event_state,
                        )
                    }
                    HostBuiltin::ObjIsPrototypeOf => {
                        let owner = match this_val.as_ref() {
                            Some(ScriptValue::Object(pairs))
                                if host_object_tag(pairs) == Some("fn_prototype") =>
                            {
                                host_usize_field(pairs, "__lumen_fn_id")
                            }
                            Some(ScriptValue::ObjectRef(obj_id)) => self
                                .fn_prototype_objects
                                .iter()
                                .find(|&(_, &oid)| oid == *obj_id)
                                .map(|(&fid, _)| fid),
                            _ => None,
                        };
                        let target = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                        if let Some(&ScriptValue::Function(fid)) = this_val.as_ref() {
                            return Ok(ScriptValue::Bool(
                                self.function_on_prototype_chain(doc, &target, fid),
                            ));
                        }
                        if let Some(proto) = this_val.as_ref().filter(|p| self.is_data_prototype(p))
                        {
                            return Ok(ScriptValue::Bool(
                                self.data_prototype_chain_contains(&target, proto),
                            ));
                        }
                        let is_object = matches!(
                            target,
                            ScriptValue::Object(_)
                                | ScriptValue::ObjectRef(_)
                                | ScriptValue::Array(_)
                                | ScriptValue::Binary(_)
                                | ScriptValue::Function(_)
                                | ScriptValue::Element(_)
                        );
                        match owner {
                            Some(fid) if is_object => Ok(self.eval_binary(
                                BinaryOp::Instanceof,
                                target,
                                ScriptValue::Function(fid),
                            )?),
                            _ => Ok(ScriptValue::Bool(false)),
                        }
                    }
                    HostBuiltin::ObjValueOf => {
                        Ok(this_val.clone().unwrap_or(ScriptValue::Undefined))
                    }
                    HostBuiltin::ObjToString | HostBuiltin::ObjToLocaleString => {
                        let this = this_val.unwrap_or(ScriptValue::Undefined);
                        let own_tag = match &this {
                            ScriptValue::Object(_)
                            | ScriptValue::ObjectRef(_)
                            | ScriptValue::Array(_) => self.read_script_property(
                                doc,
                                &this,
                                &ReceiverKey::Named("@@toStringTag"),
                                fuel,
                                next_depth,
                                event_state,
                            )?,
                            _ => ScriptValue::Undefined,
                        };
                        let name = match &own_tag {
                            ScriptValue::String(tag) => tag.as_str(),
                            _ => self.builtin_class_name(doc, &this),
                        };
                        Ok(ScriptValue::String(format!("[object {name}]").into()))
                    }
                    HostBuiltin::CryptoGetRandomValues => {
                        crate::vm::random::get_random_values(args.first())
                    }
                    HostBuiltin::PortPostMessage => Ok(self.port_post_message(
                        this_val,
                        args.first().cloned().unwrap_or(ScriptValue::Undefined),
                    )?),
                    HostBuiltin::PortListener(remove) => {
                        Ok(self.port_listener(this_val, &args, remove))
                    }
                    HostBuiltin::PortNoop => Ok(ScriptValue::Undefined),
                    HostBuiltin::WindowListener(remove) => {
                        self.document_listener(doc, true, remove, &args)?;
                        Ok(ScriptValue::Undefined)
                    }
                    HostBuiltin::WindowDispatchEvent => {
                        let ScriptValue::Object(window_pairs) = make_window_object() else {
                            unreachable!()
                        };
                        self.dispatch_at_root(
                            doc,
                            &window_pairs,
                            &args,
                            fuel,
                            next_depth,
                            event_state,
                        )
                    }
                    HostBuiltin::CssSupports => Ok(ScriptValue::Bool(css_supports(&args))),
                    HostBuiltin::IntlSupportedLocales => {
                        Ok(intl::supported_locales_of(args.first()))
                    }
                    HostBuiltin::PortDeliver => self.port_deliver(doc, &args, fuel, call_depth),
                    HostBuiltin::Xhr(method) => {
                        self.call_xhr_method(doc, method, this_val, &args, fuel, call_depth)
                    }
                    HostBuiltin::CryptoRandomUuid => {
                        Ok(ScriptValue::String(crate::vm::random::random_uuid().into()))
                    }
                    HostBuiltin::BigInt => self.make_bigint(args.first()),
                    HostBuiltin::BooleanMethod(name) => {
                        let this = this_val.as_ref().unwrap_or(&ScriptValue::Undefined);
                        let raw = boxed::primitive_of(this).unwrap_or(this);
                        let ScriptValue::Bool(flag) = raw else {
                            return Err(self.method_type_error(format!(
                                "Boolean.prototype.{name} requires that 'this' be a Boolean (got {})",
                                this.diagnostic_type_name()
                            )));
                        };
                        Ok(match name {
                            "valueOf" => ScriptValue::Bool(*flag),
                            "toString" => {
                                ScriptValue::String((if *flag { "true" } else { "false" }).into())
                            }
                            _ => ScriptValue::Undefined,
                        })
                    }
                };
            }
            CallableFn::Class(def) => {
                return Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    format!(
                        "Class constructor '{}' cannot be invoked without 'new'",
                        def.name
                    ),
                )));
            }
            CallableFn::Bound {
                target,
                this_arg,
                bound_args,
            } => {
                let mut combined = bound_args;
                combined.extend(args);
                return self.call_user_fn_with_this(
                    doc,
                    target,
                    combined,
                    Some(this_arg),
                    fuel,
                    next_depth,
                    event_state,
                );
            }
            CallableFn::User {
                node,
                captured,
                super_class,
                origin,
            } => {
                self.active_origins.push(origin);
                (node, captured, super_class, origin)
            }
        };

        if let Some(code) = self.compiled_code(&node, &captured) {
            if code.closure_info.is_none() {
                self.pending_new_target = None;
            }
            let this = if node.is_arrow {
                captured
                    .iter()
                    .rev()
                    .chain(self.scopes.first())
                    .find_map(|scope| scope.get("this"))
                    .unwrap_or(ScriptValue::Undefined)
            } else {
                match this_val {
                    None | Some(ScriptValue::Undefined | ScriptValue::Null) if !node.is_strict => {
                        make_window_object()
                    }
                    given => given.unwrap_or(ScriptValue::Undefined),
                }
            };
            let result = self.run_compiled(
                doc,
                code,
                captured,
                args,
                this,
                fn_super_class,
                fn_id,
                fuel,
                next_depth,
                event_state,
            );
            if node.is_async {
                return self.settled_by(result);
            }
            return result;
        }

        let mut frame =
            crate::scope::bindings_with_capacity(node.params.len() + node.vars.len() + 2);
        // Arrow functions see `this`, `new.target` and `arguments` of the code around them.
        let new_target = self.pending_new_target.take();
        if !node.is_arrow {
            let this = match this_val {
                None | Some(ScriptValue::Undefined | ScriptValue::Null) if !node.is_strict => {
                    make_window_object()
                }
                given => given.unwrap_or(ScriptValue::Undefined),
            };
            frame.insert(crate::JsStr::constant("this"), this);
            frame.insert(
                crate::JsStr::constant(NEW_TARGET_BINDING),
                new_target.map_or(ScriptValue::Undefined, ScriptValue::Function),
            );
            if node.uses_arguments {
                let args_arr = JsArray::of_kind(args.clone(), ArrayKind::Arguments);
                if !node.is_strict {
                    args_arr.set_named_property("callee", ScriptValue::Function(fn_id));
                    args_arr.set_named_enumerable("callee", false);
                }
                frame.insert(
                    crate::JsStr::constant("arguments"),
                    ScriptValue::Array(args_arr),
                );
            }
        }
        let mut args = args;
        let mut given = args.drain(..);
        for param in &node.params {
            if let Some(rest) = param.strip_prefix("...") {
                let remaining: Vec<ScriptValue> = given.by_ref().collect();
                frame.insert(
                    rest.to_string().into(),
                    ScriptValue::Array(JsArray::from(remaining)),
                );
                break;
            }
            frame.insert(
                param.clone(),
                given.next().unwrap_or(ScriptValue::Undefined),
            );
        }
        drop(given);
        self.recycle_args(args);
        for name in &node.vars {
            if !frame.contains_key(name) {
                frame.insert(name.clone(), ScriptValue::Undefined);
            }
        }

        if node.suspendable.is_some() {
            let mut scopes = Vec::with_capacity(captured.len() + 1);
            scopes.extend(captured.iter().cloned());
            scopes.push(Scope::new(frame));
            return self.start_coroutine(
                doc,
                node,
                scopes,
                fn_super_class,
                origin,
                None,
                fuel,
                next_depth,
                event_state,
            );
        }

        let prev_super = std::mem::replace(&mut self.active_super_class, fn_super_class);
        // The callee sees the globals, what it captured and its own frame, never its caller's
        // scopes: run it on a stack of its own and give the caller's back afterwards.
        let mut callee_scopes = self.spare_scope_stacks.pop().unwrap_or_default();
        callee_scopes.reserve(captured.len() + 2);
        callee_scopes.push(self.scopes[0].clone());
        callee_scopes.extend(captured.iter().cloned());
        let frame_at = callee_scopes.len();
        drop(captured);
        callee_scopes.push(Scope::reuse_or_new(self.spare_frames.pop(), frame));
        let caller_scopes = std::mem::replace(&mut self.scopes, callee_scopes);
        self.parked_scopes.push(caller_scopes);
        let result = self.exec_stmt_list(doc, &node.body, fuel, next_depth, event_state, true);
        let caller_scopes = self.parked_scopes.pop().unwrap_or_default();
        let mut used = std::mem::replace(&mut self.scopes, caller_scopes);
        // A frame no closure captured can hold the next call's bindings.
        used.truncate(frame_at + 1);
        if let Some(frame) = used.pop().and_then(Scope::into_reusable) {
            if self.spare_frames.len() < 64 {
                self.spare_frames.push(frame);
            }
        }
        used.clear();
        if self.spare_scope_stacks.len() < 64 {
            self.spare_scope_stacks.push(used);
        }
        self.active_super_class = prev_super;

        let result = result
            .map_err(EvalAbort::from)
            .and_then(|(flow, _)| match flow {
                ControlFlow::Return(value) => Ok(value),
                ControlFlow::Throw(error) => Err(EvalAbort::JsThrow(error)),
                _ => Ok(ScriptValue::Undefined),
            });
        if node.is_async {
            return self.settled_by(result);
        }
        result
    }

    /// The promise an async function that never awaits returns: settled with what its body
    /// returned or threw.
    fn settled_by(
        &mut self,
        result: Result<ScriptValue, EvalAbort>,
    ) -> Result<ScriptValue, EvalAbort> {
        let outcome = match result {
            Ok(value) => Ok(value),
            Err(EvalAbort::JsThrow(error)) => Err(error),
            Err(EvalAbort::Lumen(err)) => match self.caught_error(&err) {
                Some(error) => Err(error),
                None => return Err(EvalAbort::Lumen(err)),
            },
        };
        let promise = self.alloc_promise(PromiseStatus::Pending)?;
        match outcome {
            Ok(value) => self.resolve_promise_with(promise, value)?,
            Err(error) => self.settle_promise(promise, false, error)?,
        }
        Ok(make_arena_promise_object(promise))
    }

    /// Runs an error constructor.
    fn make_error(
        &mut self,
        doc: &mut Document,
        name: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let is_aggregate = name == "AggregateError";
        let message = match args.get(usize::from(is_aggregate)) {
            None | Some(ScriptValue::Undefined) => String::new(),
            Some(message) => self.to_text(
                doc,
                message.clone(),
                fuel,
                depth,
                event_state.as_deref_mut(),
            )?,
        };
        let error = self.construct_error(name, &args, &message)?;
        if let (true, ScriptValue::ObjectRef(id), Some(errors)) =
            (is_aggregate, &error, args.first())
        {
            let errors = self.iterable_values(doc, errors, fuel, depth, event_state)?;
            let errors = ScriptValue::Array(JsArray::from(errors));
            self.set_plain_property(*id, "errors", errors)?;
        }
        Ok(error)
    }
}
