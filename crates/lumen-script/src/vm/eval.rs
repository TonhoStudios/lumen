//! Expression evaluation.

use super::*;

impl ScriptContext {
    pub(super) fn eval_expr(
        &mut self,
        doc: &mut Document,
        expr: &Expr,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        self.step_fuel(fuel)?;
        // Half of what runs is a literal or a variable where it was last time. Those return
        // from here, without the large stack frame every other expression needs.
        match expr {
            Expr::Null => return Ok(ScriptValue::Null),
            Expr::Bool(value) => return Ok(ScriptValue::Bool(*value)),
            Expr::Number(value) => return Ok(ScriptValue::Number(*value)),
            Expr::Ident(name) => match self.innermost_binding(name) {
                // An object may stand for an accessor.
                None | Some(ScriptValue::Object(_)) => {}
                Some(value) => return Ok(value),
            },
            _ => {}
        }
        self.eval_node(doc, expr, fuel, call_depth, event_state)
    }

    /// Evaluates any expression, already counted against `fuel`.
    fn eval_node(
        &mut self,
        doc: &mut Document,
        expr: &Expr,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        match expr {
            Expr::Undefined => Ok(ScriptValue::Undefined),
            Expr::Null => Ok(ScriptValue::Null),
            Expr::Bool(b) => Ok(ScriptValue::Bool(*b)),
            Expr::Number(n) => Ok(ScriptValue::Number(*n)),
            Expr::BigInt(value) => Ok(ScriptValue::BigInt(Arc::clone(value))),
            Expr::Str(s) => {
                self.ensure_heap_room(s.len())?;
                Ok(ScriptValue::String(s.clone()))
            }
            Expr::Ident(name) => self.read_name(doc, name, fuel, call_depth, event_state),
            Expr::This => Ok(self.lookup_var("this").unwrap_or(ScriptValue::Undefined)),
            Expr::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    match item {
                        ArrayItem::Hole => out.push(ScriptValue::ArrayHole),
                        ArrayItem::Expr(e) => {
                            out.push(self.eval_expr(
                                doc,
                                e,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?);
                        }
                        ArrayItem::Spread(e) => {
                            let val = self.eval_expr(
                                doc,
                                e,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?;
                            out.extend(self.iterable_values(
                                doc,
                                &val,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?);
                        }
                    }
                }
                self.charge_array_bytes(&out)?;
                Ok(ScriptValue::Array(JsArray::from(out)))
            }
            Expr::Object(props) => {
                let mut out: Vec<(String, ScriptValue)> = Vec::with_capacity(props.len());
                let mut prototype = None;
                for prop in props {
                    match prop {
                        // `{__proto__: base}` sets the prototype instead of a property.
                        ObjectProp::KeyValue(key, value) if key == "__proto__" => {
                            prototype = Some(self.eval_expr(
                                doc,
                                value,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?);
                        }
                        ObjectProp::KeyValue(k, v_expr) => {
                            let val = self.eval_expr(
                                doc,
                                v_expr,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?;
                            if let Some((_, slot)) = out.iter_mut().find(|(ek, _)| ek == k) {
                                *slot = val;
                            } else {
                                out.push((k.clone(), val));
                            }
                        }
                        ObjectProp::Computed(k_expr, v_expr) => {
                            let k = self
                                .eval_property_key(
                                    doc,
                                    k_expr,
                                    fuel,
                                    call_depth,
                                    event_state.as_deref_mut(),
                                )?
                                .to_js_string();
                            let val = self.eval_expr(
                                doc,
                                v_expr,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?;
                            if let Some((_, slot)) = out.iter_mut().find(|(ek, _)| ek == &k) {
                                *slot = val;
                            } else {
                                out.push((k, val));
                            }
                        }
                        ObjectProp::Accessor {
                            key,
                            is_setter,
                            function,
                        } => {
                            let key = match key {
                                AccessorKey::Named(name) => name.clone(),
                                AccessorKey::Computed(expr) => self
                                    .eval_property_key(
                                        doc,
                                        expr,
                                        fuel,
                                        call_depth,
                                        event_state.as_deref_mut(),
                                    )?
                                    .to_js_string(),
                            };
                            let ScriptValue::Function(fn_id) = self.eval_expr(
                                doc,
                                function,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?
                            else {
                                continue;
                            };
                            self.note_accessor_defined();
                            // A getter and a setter of the same name share one accessor.
                            let existing = out
                                .iter()
                                .find(|(k, _)| k == &key)
                                .and_then(|(_, v)| accessors::accessor_parts(v))
                                .unwrap_or((None, None));
                            let accessor = if *is_setter {
                                accessors::make_accessor(existing.0, Some(fn_id))
                            } else {
                                accessors::make_accessor(Some(fn_id), existing.1)
                            };
                            if let Some((_, slot)) = out.iter_mut().find(|(k, _)| k == &key) {
                                *slot = accessor;
                            } else {
                                out.push((key, accessor));
                            }
                        }
                        ObjectProp::Spread(s_expr) => {
                            let val = self.eval_expr(
                                doc,
                                s_expr,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?;
                            for (k, v) in self.copied_properties(
                                doc,
                                &val,
                                &[],
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )? {
                                if let Some((_, slot)) = out.iter_mut().find(|(ek, _)| ek == &k) {
                                    *slot = v;
                                } else {
                                    out.push((k, v));
                                }
                            }
                        }
                    }
                }
                let object = self.alloc_plain_object(out)?;
                match &prototype {
                    Some(ScriptValue::Null) => {
                        if let ScriptValue::ObjectRef(id) = object {
                            self.alloc_heap(16)?;
                            self.object_prototypes.insert(id, ScriptValue::Null);
                        }
                    }
                    Some(
                        proto @ (ScriptValue::Object(_)
                        | ScriptValue::ObjectRef(_)
                        | ScriptValue::Function(_)
                        | ScriptValue::Array(_)
                        | ScriptValue::Binary(_)),
                    ) => {
                        self.set_object_prototype(&object, proto)?;
                    }
                    _ => {}
                }
                Ok(object)
            }
            Expr::Regex { pattern, flags } => Ok(self.new_regexp(pattern, flags)?),
            Expr::Template { strings, exprs } => {
                let mut text = strings.first().cloned().unwrap_or_default();
                for (index, part) in exprs.iter().enumerate() {
                    let value =
                        self.eval_expr(doc, part, fuel, call_depth, event_state.as_deref_mut())?;
                    text.push_str(&self.to_text(
                        doc,
                        value,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?);
                    text.push_str(strings.get(index + 1).map_or("", String::as_str));
                }
                self.ensure_heap_room(text.len())?;
                Ok(ScriptValue::String(text.into()))
            }
            Expr::TemplateObject(template) => Ok(template.object()),
            Expr::Function(node) => Ok(ScriptValue::Function(self.make_closure(node)?)),
            Expr::Class(class) => {
                let crate::ast::ClassExpr {
                    name,
                    inferred_name,
                    super_class,
                    constructor,
                    methods,
                    initializers,
                } = &**class;
                let class_fn_id = self.build_class_fn(
                    doc,
                    (name.as_deref().unwrap_or(inferred_name), name.is_some()),
                    super_class.as_deref(),
                    constructor.as_ref(),
                    methods,
                    initializers,
                    fuel,
                    call_depth,
                    event_state,
                )?;
                Ok(ScriptValue::Function(class_fn_id))
            }
            // The bodies of generators and async functions have these lowered to statements;
            // what remains is `await` at the top level of a module, which waits here.
            Expr::Yield { .. } => Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_SYNTAX_ERROR",
                format!("yield outside a generator {}", self.describe_origin()),
            ))),
            Expr::Await(inner) => {
                let val =
                    self.eval_expr(doc, inner, fuel, call_depth, event_state.as_deref_mut())?;
                let mut micro_budget =
                    BudgetCounter::new(LimitKind::Microtasks, self.limits.max_microtasks);
                self.run_queued_microtasks(
                    doc,
                    fuel,
                    &mut micro_budget,
                    event_state.as_deref_mut(),
                )?;
                while self.has_pending_fetches()
                    && arena_promise_id(&val).is_some()
                    && self.inspect_settled_promise(&val).is_none()
                {
                    let seen = crate::background_fetch::completion_generation();
                    self.poll_fetches()?;
                    self.run_queued_microtasks(
                        doc,
                        fuel,
                        &mut micro_budget,
                        event_state.as_deref_mut(),
                    )?;
                    if self.has_pending_fetches() && self.inspect_settled_promise(&val).is_none() {
                        lumen_limits::waiting(|| {
                            let _ = crate::background_fetch::wait_for_any_completion(
                                seen,
                                std::time::Duration::from_millis(25),
                            );
                        });
                    }
                }
                if let Some((ok, settled)) = self.inspect_settled_promise(&val) {
                    self.set_promise_handled(&val, true);
                    if ok {
                        Ok(settled)
                    } else {
                        Err(EvalAbort::JsThrow(settled))
                    }
                } else if arena_promise_id(&val).is_some() {
                    Err(EvalAbort::JsThrow(ScriptValue::String(
                        "PROMISE_PENDING".into(),
                    )))
                } else {
                    Ok(val)
                }
            }
            Expr::Sequence(items) => {
                let mut last = ScriptValue::Undefined;
                for item in items {
                    last =
                        self.eval_expr(doc, item, fuel, call_depth, event_state.as_deref_mut())?;
                }
                Ok(last)
            }
            Expr::OptionalMember { object, property } => {
                let obj =
                    self.eval_expr(doc, object, fuel, call_depth, event_state.as_deref_mut())?;
                if matches!(obj, ScriptValue::Null | ScriptValue::Undefined) {
                    Ok(ScriptValue::Undefined)
                } else {
                    self.read_script_property(
                        doc,
                        &obj,
                        &ReceiverKey::Named(property),
                        fuel,
                        call_depth,
                        event_state,
                    )
                }
            }
            Expr::OptionalIndex { object, index } => {
                let obj =
                    self.eval_expr(doc, object, fuel, call_depth, event_state.as_deref_mut())?;
                if matches!(obj, ScriptValue::Null | ScriptValue::Undefined) {
                    Ok(ScriptValue::Undefined)
                } else {
                    let idx_val = self.eval_property_key(
                        doc,
                        index,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?;
                    self.read_script_property(
                        doc,
                        &obj,
                        &ReceiverKey::Indexed(idx_val),
                        fuel,
                        call_depth,
                        event_state,
                    )
                }
            }
            Expr::OptionalCall { callee, args } => {
                let member = match &**callee {
                    Expr::Member { object, property }
                    | Expr::OptionalMember { object, property } => {
                        Some((object, ReceiverKey::Named(property.as_str())))
                    }
                    Expr::Index { object, index } | Expr::OptionalIndex { object, index } => {
                        Some((object, ReceiverKey::Indexed(index.as_ref())))
                    }
                    _ => None,
                };
                if let Some((object, key)) = member {
                    return self.eval_optional_member_call(
                        doc,
                        object,
                        key,
                        args,
                        true,
                        fuel,
                        call_depth,
                        event_state,
                    );
                }
                if matches!(&**callee, Expr::SuperMember { .. } | Expr::SuperIndex(_)) {
                    let method =
                        self.eval_expr(doc, callee, fuel, call_depth, event_state.as_deref_mut())?;
                    if nullish_kind(&method).is_some() {
                        return Ok(ScriptValue::Undefined);
                    }
                    let arg_vals = self.eval_call_args(
                        doc,
                        args,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?;
                    let ScriptValue::Function(method_fn_id) = method else {
                        return Err(self.not_a_function(callee, &method));
                    };
                    let this_val = self.lookup_var("this");
                    return self.call_user_fn_with_this(
                        doc,
                        method_fn_id,
                        arg_vals,
                        this_val,
                        fuel,
                        call_depth,
                        event_state,
                    );
                }
                let callee_val =
                    self.eval_expr(doc, callee, fuel, call_depth, event_state.as_deref_mut())?;
                if nullish_kind(&callee_val).is_some() {
                    return Ok(ScriptValue::Undefined);
                }
                let arg_vals =
                    self.eval_call_args(doc, args, fuel, call_depth, event_state.as_deref_mut())?;
                let ScriptValue::Function(fn_id) = callee_val else {
                    return Err(self.not_a_function(callee, &callee_val));
                };
                self.call_user_fn(doc, fn_id, arg_vals, fuel, call_depth, event_state)
            }
            Expr::Member { object, property } => {
                let obj =
                    self.eval_expr(doc, object, fuel, call_depth, event_state.as_deref_mut())?;
                self.reject_nullish_read(&obj, object, property)?;
                self.read_script_property(
                    doc,
                    &obj,
                    &ReceiverKey::Named(property),
                    fuel,
                    call_depth,
                    event_state,
                )
            }
            Expr::Index { object, index } => {
                let obj =
                    self.eval_expr(doc, object, fuel, call_depth, event_state.as_deref_mut())?;
                let idx_val = self.eval_property_key(
                    doc,
                    index,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                )?;
                if nullish_kind(&obj).is_some() {
                    self.reject_nullish_read(&obj, object, &idx_val.to_js_string())?;
                }
                self.read_script_property(
                    doc,
                    &obj,
                    &ReceiverKey::Indexed(idx_val),
                    fuel,
                    call_depth,
                    event_state,
                )
            }
            Expr::New { callee, args } => {
                self.eval_new(doc, callee, args, fuel, call_depth, event_state)
            }
            Expr::SuperCall(args) => self.eval_super_call(doc, args, fuel, call_depth, event_state),
            Expr::NewTarget => Ok(self
                .lookup_var(NEW_TARGET_BINDING)
                .unwrap_or(ScriptValue::Undefined)),
            Expr::ImportMeta => {
                let url = self.active_module_base_url().to_string();
                Ok(self.alloc_plain_object(vec![(
                    "url".to_string(),
                    ScriptValue::String(url.into()),
                )])?)
            }
            Expr::ImportCall(spec_expr, options_expr) => {
                let mut event_state = event_state;
                let spec_val =
                    self.eval_expr(doc, spec_expr, fuel, call_depth, event_state.as_deref_mut())?;
                let options = match options_expr {
                    Some(expr) => {
                        self.eval_expr(doc, expr, fuel, call_depth, event_state.as_deref_mut())?
                    }
                    None => ScriptValue::Undefined,
                };
                let request =
                    self.import_request(doc, spec_val, options, fuel, call_depth, event_state);
                let (spec, module_type) = match request {
                    Ok(request) => request,
                    Err(abort) => {
                        let reason = match abort {
                            EvalAbort::JsThrow(value) => value,
                            EvalAbort::Lumen(err) => match self.caught_error(&err) {
                                Some(value) => value,
                                None => return Err(EvalAbort::Lumen(err)),
                            },
                        };
                        let pid = self.alloc_promise(PromiseStatus::Rejected(reason))?;
                        return Ok(make_arena_promise_object(pid));
                    }
                };
                match self.load_module_by_specifier(doc, &spec, module_type.as_deref()) {
                    Ok(ns_val) => {
                        if std::env::var_os("LUMEN_DUMP_BODY").is_some() {
                            if let ScriptValue::ObjectRef(id) = ns_val {
                                let keys: Vec<String> = self
                                    .plain_objects
                                    .get(id)
                                    .map(|m| m.iter().map(|(k, _)| k.clone()).collect())
                                    .unwrap_or_default();
                                eprintln!("DYN_IMPORT_OK: {} -> {:?}", spec, keys);
                            }
                        }
                        let pid = self.alloc_promise(PromiseStatus::Fulfilled(ns_val))?;
                        Ok(make_arena_promise_object(pid))
                    }
                    Err(err) => {
                        let shown = truncate_chars(&spec, 160);
                        let _ = record(
                            ErrorTier::Medium,
                            Subsystem::Script,
                            "MODULE_DYNAMIC_IMPORT_ERROR",
                            format!("import('{shown}') failed: {}", err.message),
                        );
                        let err_obj = self.error_value("TypeError", &err.message)?;
                        let pid = self.alloc_promise(PromiseStatus::Rejected(err_obj))?;
                        Ok(make_arena_promise_object(pid))
                    }
                }
            }
            Expr::SuperMember { property } => {
                self.read_super_member(doc, property, fuel, call_depth, event_state)
            }
            Expr::SuperIndex(key) => {
                let key = self
                    .eval_property_key(doc, key, fuel, call_depth, event_state.as_deref_mut())?
                    .to_js_string();
                self.read_super_member(doc, &key, fuel, call_depth, event_state)
            }
            Expr::Call { callee, args } => {
                let member = match &**callee {
                    Expr::Member { object, property } => {
                        Some((object, ReceiverKey::Named(property.as_str())))
                    }
                    Expr::Index { object, index } => {
                        Some((object, ReceiverKey::Indexed(index.as_ref())))
                    }
                    _ => None,
                };
                if let Some((object, key)) = member {
                    let result = self.eval_member_call(
                        doc,
                        object,
                        key,
                        args,
                        fuel,
                        call_depth,
                        event_state,
                    );
                    // DOM methods change the document: the lists a script holds follow it
                    // before the next expression reads them.
                    if doc.has_changes() {
                        self.sync_live_lists(doc);
                    }
                    return result;
                }

                match &**callee {
                    Expr::SuperMember { .. } | Expr::SuperIndex(_) => {
                        let method = self.eval_expr(
                            doc,
                            callee,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
                        let arg_vals = self.eval_call_args(
                            doc,
                            args,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
                        let ScriptValue::Function(method_fn_id) = method else {
                            return Err(self.not_a_function(callee, &method));
                        };
                        let this_val = self.lookup_var("this");
                        self.call_user_fn_with_this(
                            doc,
                            method_fn_id,
                            arg_vals,
                            this_val,
                            fuel,
                            call_depth,
                            event_state,
                        )
                    }
                    Expr::OptionalMember { object, property } => self.eval_optional_member_call(
                        doc,
                        object,
                        ReceiverKey::Named(property),
                        args,
                        false,
                        fuel,
                        call_depth,
                        event_state,
                    ),
                    Expr::OptionalIndex { object, index } => self.eval_optional_member_call(
                        doc,
                        object,
                        ReceiverKey::Indexed(index),
                        args,
                        false,
                        fuel,
                        call_depth,
                        event_state,
                    ),
                    Expr::Ident(fn_name) => {
                        // The callee is read before the arguments run: `e(e = 0)` calls the
                        // old `e`.
                        let mut binding = match self.resolve_ident(
                            doc,
                            fn_name,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )? {
                            bindings::NameRef::Binding(value) => Some(value),
                            bindings::NameRef::Missing => None,
                            // A function found on the object of `with` is called on it.
                            bindings::NameRef::WithObject(object) => {
                                return self.call_member(
                                    doc,
                                    (callee, object, None),
                                    ReceiverKey::Named(fn_name),
                                    args,
                                    false,
                                    fuel,
                                    call_depth,
                                    event_state,
                                );
                            }
                        };
                        if let Some(stored) =
                            binding.take_if(|held| accessors::accessor_parts(held).is_some())
                        {
                            binding = Some(self.resolve_accessor_read(
                                doc,
                                &make_window_object(),
                                stored,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?);
                        }
                        let arg_vals = self.eval_call_args(
                            doc,
                            args,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
                        self.call_named(
                            doc,
                            fn_name,
                            binding,
                            arg_vals,
                            fuel,
                            call_depth,
                            event_state,
                        )
                    }
                    other => {
                        let callee_val = self.eval_expr(
                            doc,
                            other,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
                        let arg_vals = self.eval_call_args(
                            doc,
                            args,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
                        let ScriptValue::Function(fn_id) = callee_val else {
                            return Err(self.not_a_function(other, &callee_val));
                        };
                        self.call_user_fn(doc, fn_id, arg_vals, fuel, call_depth, event_state)
                    }
                }
            }
            Expr::Unary { op, expr } => {
                if matches!(op, UnaryOp::Delete) {
                    return self.eval_delete(doc, expr, fuel, call_depth, event_state);
                }
                if let (UnaryOp::Typeof, Expr::Ident(name)) = (op, &**expr) {
                    return self.typeof_name(doc, name, fuel, call_depth, event_state);
                }
                let v = self.eval_expr(doc, expr, fuel, call_depth, event_state)?;
                self.unary_value(doc, *op, v, fuel, call_depth)
            }
            Expr::Update { target, op, prefix } => {
                let delta = match op {
                    UpdateOp::Inc => 1.0,
                    UpdateOp::Dec => -1.0,
                };
                self.eval_update(doc, target, delta, *prefix, fuel, call_depth, event_state)
            }
            Expr::Binary { op, left, right } => {
                let lv = self.eval_expr(doc, left, fuel, call_depth, event_state.as_deref_mut())?;
                let rv =
                    self.eval_expr(doc, right, fuel, call_depth, event_state.as_deref_mut())?;
                self.binary_values(doc, *op, lv, rv, fuel, call_depth, event_state)
            }
            Expr::Logical { op, left, right } => {
                let lv = self.eval_expr(doc, left, fuel, call_depth, event_state.as_deref_mut())?;
                match op {
                    LogicalOp::And => {
                        if lv.is_truthy() {
                            self.eval_expr(doc, right, fuel, call_depth, event_state)
                        } else {
                            Ok(lv)
                        }
                    }
                    LogicalOp::Or => {
                        if lv.is_truthy() {
                            Ok(lv)
                        } else {
                            self.eval_expr(doc, right, fuel, call_depth, event_state)
                        }
                    }
                    LogicalOp::Nullish => {
                        if matches!(lv, ScriptValue::Null | ScriptValue::Undefined) {
                            self.eval_expr(doc, right, fuel, call_depth, event_state)
                        } else {
                            Ok(lv)
                        }
                    }
                }
            }
            Expr::Ternary {
                cond,
                then_expr,
                else_expr,
            } => {
                let cv = self.eval_expr(doc, cond, fuel, call_depth, event_state.as_deref_mut())?;
                if cv.is_truthy() {
                    self.eval_expr(doc, then_expr, fuel, call_depth, event_state)
                } else {
                    self.eval_expr(doc, else_expr, fuel, call_depth, event_state)
                }
            }
            Expr::Assign { target, op, value } => {
                self.eval_assignment(doc, target, *op, value, fuel, call_depth, event_state)
            }
        }
    }

    fn not_a_function(&self, callee: &Expr, value: &ScriptValue) -> EvalAbort {
        self.not_a_function_source(&describe_expr(callee, 4), value)
    }

    /// The `TypeError` of calling `value`, which the source wrote as `callee`.
    pub(super) fn not_a_function_source(&self, callee: &str, value: &ScriptValue) -> EvalAbort {
        self.method_type_error(format!(
            "{callee} is not a function (it is {})",
            value.type_of(),
        ))
    }

    /// `super.key`: read from the parent class itself in static members (where `this` is a
    /// class), otherwise from its prototype, with getters run on `this`.
    pub(super) fn read_super_member(
        &mut self,
        doc: &mut Document,
        key: &str,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let this = self.lookup_var("this").unwrap_or(ScriptValue::Undefined);
        let Some(super_id) = self.active_super_class else {
            return Ok(self.object_prototype_member(key));
        };
        let value = if let ScriptValue::Function(_) = this {
            match self.static_member(super_id, key) {
                Some(StaticMember::Getter(getter)) => accessors::make_accessor(Some(getter), None),
                Some(StaticMember::Value(value)) => value,
                None => ScriptValue::Undefined,
            }
        } else {
            self.super_member(super_id, key)
        };
        match accessors::accessor_parts(&value) {
            Some((Some(getter), _)) => self.call_user_fn_with_this(
                doc,
                getter,
                Vec::new(),
                Some(this),
                fuel,
                call_depth,
                event_state,
            ),
            Some((None, _)) => Ok(ScriptValue::Undefined),
            None => Ok(value),
        }
    }

    /// Writes `super.key = value` or `super[key] = value`: invokes a setter found on the
    /// superclass prototype (or constructor for static methods) with `this` as receiver;
    /// otherwise stores an own data property directly on `this` without triggering `this`'s
    /// own prototype setters.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn write_super_member(
        &mut self,
        doc: &mut Document,
        key: &str,
        value: ScriptValue,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(), EvalAbort> {
        let this = self.lookup_var("this").unwrap_or(ScriptValue::Undefined);
        if let Some(super_id) = self.active_super_class {
            let member = if let ScriptValue::Function(_) = this {
                match self.static_member(super_id, key) {
                    Some(StaticMember::Getter(getter)) => {
                        accessors::make_accessor(Some(getter), None)
                    }
                    Some(StaticMember::Value(v)) => v,
                    None => ScriptValue::Undefined,
                }
            } else {
                self.super_member(super_id, key)
            };
            if let Some((_, setter)) = accessors::accessor_parts(&member) {
                if let Some(setter) = setter {
                    self.call_user_fn_with_this(
                        doc,
                        setter,
                        vec![value],
                        Some(this),
                        fuel,
                        call_depth,
                        event_state,
                    )?;
                }
                return Ok(());
            }
        }
        if let ScriptValue::ObjectRef(id) = this {
            if let Some(pairs) = self.plain_objects.get_mut(id) {
                if let Some((_, slot)) = pairs.iter_mut().find(|(k, _)| k == key) {
                    *slot = value;
                } else {
                    pairs.push((key.to_string(), value));
                }
                return Ok(());
            }
        }
        let _ = self.write_property(doc, &this, key, value, fuel, call_depth, event_state)?;
        Ok(())
    }

    /// Keeps an argument list a call has emptied for the next call's arguments.
    pub(super) fn recycle_args(&mut self, mut args: Vec<ScriptValue>) {
        const MAX_SPARE_LISTS: usize = 64;
        const MAX_SPARE_CAPACITY: usize = 64;
        args.clear();
        if args.capacity() > 0
            && args.capacity() <= MAX_SPARE_CAPACITY
            && self.spare_arg_lists.len() < MAX_SPARE_LISTS
        {
            self.spare_arg_lists.push(args);
        }
    }

    pub(super) fn eval_call_args(
        &mut self,
        doc: &mut Document,
        args: &[CallArg],
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<Vec<ScriptValue>, EvalAbort> {
        let mut out = if args.is_empty() {
            Vec::new()
        } else {
            let mut out = self.spare_arg_lists.pop().unwrap_or_default();
            out.reserve(args.len());
            out
        };
        for arg in args {
            match arg {
                CallArg::Expr(e) => {
                    out.push(self.eval_expr(
                        doc,
                        e,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?);
                }
                CallArg::Spread(e) => {
                    let val =
                        self.eval_expr(doc, e, fuel, call_depth, event_state.as_deref_mut())?;
                    out.extend(self.iterable_values(
                        doc,
                        &val,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?);
                }
            }
        }
        Ok(out)
    }

    pub(super) fn eval_new(
        &mut self,
        doc: &mut Document,
        callee: &Expr,
        args: &[CallArg],
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let callee_val =
            self.eval_expr(doc, callee, fuel, call_depth, event_state.as_deref_mut())?;
        let arg_vals =
            self.eval_call_args(doc, args, fuel, call_depth, event_state.as_deref_mut())?;
        let ScriptValue::Function(fn_id) = callee_val else {
            return Err(self.not_a_constructor(&describe_constructor(callee), &callee_val));
        };
        self.construct_function(doc, fn_id, arg_vals, fuel, call_depth, event_state)
    }

    /// The value of a variable or global, getters included.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn read_name(
        &mut self,
        doc: &mut Document,
        name: &crate::ident::Ident,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        match self.resolve_ident(doc, name, fuel, call_depth, event_state.as_deref_mut())? {
            bindings::NameRef::Binding(value) if accessors::accessor_parts(&value).is_some() => {
                self.resolve_accessor_read(
                    doc,
                    &make_window_object(),
                    value,
                    fuel,
                    call_depth,
                    event_state,
                )
            }
            bindings::NameRef::Binding(value) => Ok(value),
            bindings::NameRef::WithObject(object) => self.read_script_property(
                doc,
                &object,
                &ReceiverKey::Named(name),
                fuel,
                call_depth,
                event_state,
            ),
            // Properties of `window` are global names too (`innerWidth`, `scrollY`, ...).
            bindings::NameRef::Missing => self
                .undeclared_name(doc, name)?
                .ok_or_else(|| self.not_defined_error(name)),
        }
    }

    /// `typeof name`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn typeof_name(
        &mut self,
        doc: &mut Document,
        name: &crate::ident::Ident,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        // `typeof` is the one way to ask about a name that may not exist.
        let resolved =
            match self.resolve_ident(doc, name, fuel, call_depth, event_state.as_deref_mut())? {
                bindings::NameRef::Binding(value)
                    if accessors::accessor_parts(&value).is_some() =>
                {
                    Some(self.resolve_accessor_read(
                        doc,
                        &make_window_object(),
                        value,
                        fuel,
                        call_depth,
                        event_state,
                    )?)
                }
                bindings::NameRef::Binding(value) => Some(value),
                bindings::NameRef::WithObject(object) => Some(self.read_script_property(
                    doc,
                    &object,
                    &ReceiverKey::Named(name),
                    fuel,
                    call_depth,
                    event_state,
                )?),
                bindings::NameRef::Missing => self.undeclared_name(doc, name)?,
            };
        Ok(ScriptValue::String(
            resolved
                .map_or("undefined", |value| value.type_of())
                .to_string()
                .into(),
        ))
    }

    /// A unary operator other than `delete`, applied to its operand's value.
    pub(super) fn unary_value(
        &mut self,
        doc: &mut Document,
        op: UnaryOp,
        v: ScriptValue,
        fuel: &mut BudgetCounter,
        call_depth: usize,
    ) -> Result<ScriptValue, EvalAbort> {
        let v = if matches!(op, UnaryOp::Neg | UnaryOp::Pos | UnaryOp::BitNot) {
            self.to_primitive(doc, v, Hint::Number, fuel, call_depth, None)?
        } else {
            v
        };
        if let ScriptValue::BigInt(value) = &v {
            match op {
                UnaryOp::Neg => return Ok(ScriptValue::BigInt(Arc::new(value.negated()))),
                UnaryOp::BitNot => {
                    return Ok(ScriptValue::BigInt(Arc::new(value.bit_not())));
                }
                UnaryOp::Pos => {
                    return Err(EvalAbort::Lumen(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_TYPE_ERROR",
                        "Cannot convert a BigInt value to a number",
                    )));
                }
                _ => {}
            }
        }
        Ok(match op {
            UnaryOp::Not => ScriptValue::Bool(!v.is_truthy()),
            UnaryOp::Neg => ScriptValue::Number(-v.to_number()),
            UnaryOp::Pos => ScriptValue::Number(v.to_number()),
            UnaryOp::BitNot => ScriptValue::Number(f64::from(!js_to_i32(&v))),
            UnaryOp::Typeof => ScriptValue::String(crate::JsStr::constant(v.type_of())),
            UnaryOp::Void => ScriptValue::Undefined,
            UnaryOp::Delete => ScriptValue::Bool(true),
        })
    }

    /// A binary operator applied to the values of its operands.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn binary_values(
        &mut self,
        doc: &mut Document,
        op: BinaryOp,
        lv: ScriptValue,
        rv: ScriptValue,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        if let (ScriptValue::Number(left), ScriptValue::Number(right)) = (&lv, &rv) {
            if let Some(result) = operators::number_binary(op, *left, *right) {
                return Ok(result);
            }
        }
        if op == BinaryOp::In {
            let key = self
                .property_key(doc, lv, fuel, call_depth, event_state.as_deref_mut())?
                .to_js_string();
            return self
                .contains_property(doc, &rv, &key, fuel, call_depth, event_state)
                .map(ScriptValue::Bool);
        }
        if let (BinaryOp::Instanceof, ScriptValue::Element(node), ScriptValue::Function(fid)) =
            (op, &lv, &rv)
        {
            return Ok(ScriptValue::Bool(
                self.node_is_instance_of(doc, *node, *fid),
            ));
        }
        if let (BinaryOp::Instanceof, ScriptValue::Function(fid)) = (op, &rv) {
            if !matches!(self.functions.get(*fid), Some(CallableFn::Host(_))) {
                let test = self.static_member(*fid, "@@hasInstance");
                if let Some(StaticMember::Value(ScriptValue::Function(test))) =
                    test.filter(|test| !self.is_ordinary_has_instance(test))
                {
                    let result = self.call_user_fn_with_this(
                        doc,
                        test,
                        vec![lv],
                        Some(rv),
                        fuel,
                        call_depth,
                        event_state,
                    )?;
                    return Ok(ScriptValue::Bool(result.is_truthy()));
                }
            }
        }
        if let (BinaryOp::Instanceof, ScriptValue::Function(fid)) = (op, &rv) {
            let on_chain = self.prototype_chain_has(doc, &lv, *fid);
            // The class of an instance says nothing about a prototype set later.
            if on_chain || self.linked_prototypes.contains_key(fid) {
                return Ok(ScriptValue::Bool(on_chain));
            }
        }
        let (lv, rv) = self.primitive_operands(doc, op, lv, rv, fuel, call_depth)?;
        Ok(self.eval_binary(op, lv, rv)?)
    }

    /// Calls what a name referred to before its arguments ran (`None`: nothing declares it).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn call_named(
        &mut self,
        doc: &mut Document,
        fn_name: &str,
        binding: Option<ScriptValue>,
        arg_vals: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        // A global built-in by name only while the name still refers to it,
        // so a page's own `open` or `scroll` function runs instead.
        let is_builtin = match &binding {
            None => true,
            Some(ScriptValue::Function(id)) => matches!(
                self.functions.get(*id),
                Some(CallableFn::Host(HostBuiltin::GlobalFn(name))) if *name == fn_name
            ),
            Some(_) => false,
        };
        if is_builtin {
            let converted = self.primitive_arguments(
                doc,
                fn_name,
                arg_vals.clone(),
                fuel,
                call_depth,
                event_state.as_deref_mut(),
            )?;
            if let Some(val) = call_global_builtin(self, fn_name, &converted)? {
                return Ok(val);
            }
        }
        let callee_val = match binding {
            Some(value) => value,
            None => self
                .undeclared_name(doc, fn_name)?
                .ok_or_else(|| self.not_defined_error(fn_name))?,
        };
        let ScriptValue::Function(fn_id) = callee_val else {
            return Err(self.method_type_error(format!(
                "'{fn_name}' is not a function (binding type {})",
                callee_val.type_of(),
            )));
        };
        if fn_name == "eval"
            && matches!(
                self.functions.get(fn_id),
                Some(CallableFn::Host(HostBuiltin::GlobalFn("eval")))
            )
        {
            let next_depth = call_depth + 1;
            self.check_call_depth(next_depth)?;
            return self.direct_eval(doc, arg_vals.first(), fuel, next_depth);
        }
        self.call_user_fn(doc, fn_id, arg_vals, fuel, call_depth, event_state)
    }

    /// The error of `new` on a value that is not a function; `label` describes the callee.
    pub(super) fn not_a_constructor(&self, label: &str, value: &ScriptValue) -> EvalAbort {
        let label = if label.is_empty() {
            "an expression"
        } else {
            label
        };
        EvalAbort::Lumen(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_TYPE_ERROR",
            format!(
                "new target {label} ({}) is not a constructor {}",
                value.type_of(),
                self.describe_origin()
            ),
        ))
    }
}
