//! Expression evaluation.

use super::*;

impl ScriptContext {
    pub(super) fn eval_expr(
        &mut self,
        doc: &mut Document,
        expr: &Expr,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        self.step_fuel(fuel)?;

        match expr {
            Expr::Undefined => Ok(ScriptValue::Undefined),
            Expr::Null => Ok(ScriptValue::Null),
            Expr::Bool(b) => Ok(ScriptValue::Bool(*b)),
            Expr::Number(n) => Ok(ScriptValue::Number(*n)),
            Expr::Str(s) => {
                self.ensure_heap_room(s.len())?;
                Ok(ScriptValue::String(s.clone()))
            }
            Expr::Ident(name) => match self.lookup_var(name) {
                Some(value) => Ok(value),
                // Properties of `window` are global names too (`innerWidth`, `scrollY`, ...).
                None => Ok(self.get_member_value(doc, &make_window_object(), name)?),
            },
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
                for prop in props {
                    match prop {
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
                                .eval_expr(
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
                                    .eval_expr(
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
                            for (k, v) in self.extract_object_spread_pairs(&val) {
                                if let Some((_, slot)) = out.iter_mut().find(|(ek, _)| ek == &k) {
                                    *slot = v;
                                } else {
                                    out.push((k, v));
                                }
                            }
                        }
                    }
                }
                Ok(self.alloc_plain_object(out)?)
            }
            Expr::Regex { pattern, flags } => {
                let mem = 48usize
                    .saturating_add(pattern.len())
                    .saturating_add(flags.len());
                self.alloc_heap(mem)?;
                Ok(make_regexp_object(pattern.clone(), flags.clone()))
            }
            Expr::Function {
                name,
                params,
                body,
                is_async,
                offset,
            } => {
                let mut captured = self.capture_scopes()?;
                let fn_id = self.functions.len();
                // A named function expression sees its own name inside its body, in a scope
                // of its own that parameters and local variables can shadow.
                if let Some(name) = name {
                    self.alloc_heap(name.len().saturating_add(64))?;
                    captured.push(Scope::new(HashMap::from([(
                        name.clone(),
                        ScriptValue::Function(fn_id),
                    )])));
                }
                self.functions.push(CallableFn::User {
                    params: params.clone(),
                    body: body.clone(),
                    captured,
                    is_async: *is_async,
                    super_class: self.active_super_class,
                    origin: self.code_origin(*offset),
                });
                if let Some(name) = name {
                    self.user_fn_names.insert(fn_id, Arc::from(name.as_str()));
                }
                Ok(ScriptValue::Function(fn_id))
            }
            Expr::Class {
                name,
                super_class,
                constructor,
                methods,
                initializers,
            } => {
                let class_fn_id = self.build_class_fn(
                    doc,
                    name.clone().unwrap_or_default(),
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
            Expr::Await(inner) => {
                let val =
                    self.eval_expr(doc, inner, fuel, call_depth, event_state.as_deref_mut())?;
                let mut micro_budget =
                    BudgetCounter::new(LimitKind::Microtasks, self.limits.max_microtasks);
                self.drain_microtasks_and_observers(
                    doc,
                    fuel,
                    &mut micro_budget,
                    event_state.as_deref_mut(),
                )?;
                while self.has_pending_fetches()
                    && arena_promise_id(&val).is_some()
                    && self.inspect_settled_promise(&val).is_none()
                {
                    self.poll_fetches()?;
                    self.drain_microtasks_and_observers(
                        doc,
                        fuel,
                        &mut micro_budget,
                        event_state.as_deref_mut(),
                    )?;
                    if self.has_pending_fetches() && self.inspect_settled_promise(&val).is_none() {
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                }
                if let Some((ok, settled)) = self.inspect_settled_promise(&val) {
                    if ok {
                        Ok(settled)
                    } else {
                        Err(EvalAbort::JsThrow(settled))
                    }
                } else if arena_promise_id(&val).is_some() {
                    Err(EvalAbort::JsThrow(ScriptValue::String(
                        "PROMISE_PENDING".to_string(),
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
                    let idx_val =
                        self.eval_expr(doc, index, fuel, call_depth, event_state.as_deref_mut())?;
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
                    let (receiver, _) = self.eval_method_receiver(
                        doc,
                        object,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?;
                    if matches!(receiver, ScriptValue::Null | ScriptValue::Undefined) {
                        return Ok(ScriptValue::Undefined);
                    }
                    return self.eval_member_call(
                        doc,
                        object,
                        key,
                        args,
                        fuel,
                        call_depth,
                        event_state,
                    );
                }
                let callee_val =
                    self.eval_expr(doc, callee, fuel, call_depth, event_state.as_deref_mut())?;
                if matches!(callee_val, ScriptValue::Null | ScriptValue::Undefined) {
                    return Ok(ScriptValue::Undefined);
                }
                let arg_vals =
                    self.eval_call_args(doc, args, fuel, call_depth, event_state.as_deref_mut())?;
                let ScriptValue::Function(fn_id) = callee_val else {
                    return Ok(ScriptValue::Undefined);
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
                let idx_val =
                    self.eval_expr(doc, index, fuel, call_depth, event_state.as_deref_mut())?;
                self.reject_nullish_read(&obj, object, &idx_val.to_js_string())?;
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
                Ok(self.alloc_plain_object(vec![("url".to_string(), ScriptValue::String(url))])?)
            }
            Expr::ImportCall(spec_expr) => {
                let spec_val = self.eval_expr(doc, spec_expr, fuel, call_depth, event_state)?;
                let spec = spec_val.to_js_string();
                match self.load_module_by_specifier(doc, &spec) {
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
                        let _ = record(
                            ErrorTier::Medium,
                            Subsystem::Script,
                            "MODULE_DYNAMIC_IMPORT_ERROR",
                            format!("import('{spec}') failed: {}", err.message),
                        );
                        let err_obj = ScriptValue::Object(vec![
                            ("name".to_string(), ScriptValue::String("Error".to_string())),
                            ("message".to_string(), ScriptValue::String(err.message)),
                        ]);
                        let pid = self.alloc_promise(PromiseStatus::Rejected(err_obj))?;
                        Ok(make_arena_promise_object(pid))
                    }
                }
            }
            Expr::SuperMember { property } => {
                let Some(super_id) = self.active_super_class else {
                    return Err(EvalAbort::Lumen(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_TYPE_ERROR",
                        "'super' referenced outside subclass method",
                    )));
                };
                Ok(self
                    .find_class_method(super_id, property)
                    .map_or(ScriptValue::Undefined, ScriptValue::Function))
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
                    return self.eval_member_call(
                        doc,
                        object,
                        key,
                        args,
                        fuel,
                        call_depth,
                        event_state,
                    );
                }

                match &**callee {
                    Expr::SuperMember { property } => {
                        let arg_vals = self.eval_call_args(
                            doc,
                            args,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
                        let Some(super_id) = self.active_super_class else {
                            return Err(EvalAbort::Lumen(record(
                                ErrorTier::Medium,
                                Subsystem::Script,
                                "SCRIPT_TYPE_ERROR",
                                "'super' method called outside subclass",
                            )));
                        };
                        let Some(method_fn_id) = self.find_class_method(super_id, property) else {
                            return Err(EvalAbort::Lumen(record(
                                ErrorTier::Medium,
                                Subsystem::Script,
                                "SCRIPT_TYPE_ERROR",
                                format!("super method '{property}' is not a function"),
                            )));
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
                    Expr::OptionalMember { object, property } => {
                        let obj = self.eval_expr(doc, object, fuel, call_depth, event_state)?;
                        if matches!(obj, ScriptValue::Null | ScriptValue::Undefined) {
                            Ok(ScriptValue::Undefined)
                        } else {
                            Ok(self.get_member_value(doc, &obj, property)?)
                        }
                    }
                    Expr::OptionalIndex { object, index } => {
                        let obj = self.eval_expr(
                            doc,
                            object,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
                        if matches!(obj, ScriptValue::Null | ScriptValue::Undefined) {
                            Ok(ScriptValue::Undefined)
                        } else {
                            let idx_val =
                                self.eval_expr(doc, index, fuel, call_depth, event_state)?;
                            Ok(self.get_index_value(doc, &obj, &idx_val)?)
                        }
                    }
                    Expr::OptionalCall { callee, args } => {
                        let member = match &**callee {
                            Expr::Member { object, property }
                            | Expr::OptionalMember { object, property } => {
                                Some((object, ReceiverKey::Named(property.as_str())))
                            }
                            Expr::Index { object, index }
                            | Expr::OptionalIndex { object, index } => {
                                Some((object, ReceiverKey::Indexed(index.as_ref())))
                            }
                            _ => None,
                        };
                        if let Some((object, key)) = member {
                            let (receiver, _) = self.eval_method_receiver(
                                doc,
                                object,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?;
                            if matches!(receiver, ScriptValue::Null | ScriptValue::Undefined) {
                                return Ok(ScriptValue::Undefined);
                            }
                            return self.eval_member_call(
                                doc,
                                object,
                                key,
                                args,
                                fuel,
                                call_depth,
                                event_state,
                            );
                        }
                        let callee_val = self.eval_expr(
                            doc,
                            callee,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
                        if matches!(callee_val, ScriptValue::Null | ScriptValue::Undefined) {
                            return Ok(ScriptValue::Undefined);
                        }
                        let arg_vals = self.eval_call_args(
                            doc,
                            args,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
                        let ScriptValue::Function(fn_id) = callee_val else {
                            return Ok(ScriptValue::Undefined);
                        };
                        self.call_user_fn(doc, fn_id, arg_vals, fuel, call_depth, event_state)
                    }
                    Expr::Ident(fn_name) => {
                        // The callee is read before the arguments run: `e(e = 0)` calls the
                        // old `e`.
                        let binding = self.lookup_var(fn_name);
                        let arg_vals = self.eval_call_args(
                            doc,
                            args,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
                        // A global built-in by name only while the name still refers to it,
                        // so a page's own `open` or `scroll` function runs instead.
                        let is_builtin = match &binding {
                            None => true,
                            Some(ScriptValue::Function(id)) => matches!(
                                self.functions.get(*id),
                                Some(CallableFn::Host(HostBuiltin::GlobalFn(name))) if *name == fn_name.as_str()
                            ),
                            Some(_) => false,
                        };
                        if is_builtin {
                            if let Some(val) = call_global_builtin(self, fn_name, &arg_vals)? {
                                return Ok(val);
                            }
                        }
                        let callee_val = binding.unwrap_or(ScriptValue::Undefined);
                        let ScriptValue::Function(fn_id) = callee_val else {
                            return Err(EvalAbort::Lumen(record(
                                ErrorTier::Medium,
                                Subsystem::Script,
                                "SCRIPT_TYPE_ERROR",
                                format!(
                                    "'{fn_name}' is not a function (binding type {}) {}",
                                    callee_val.type_of(),
                                    self.describe_origin()
                                ),
                            )));
                        };
                        self.call_user_fn(doc, fn_id, arg_vals, fuel, call_depth, event_state)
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
                            return Err(EvalAbort::Lumen(record(
                                ErrorTier::Medium,
                                Subsystem::Script,
                                "SCRIPT_TYPE_ERROR",
                                format!(
                                    "{} is not a function (it is {}) {}",
                                    describe_expr(other, 4),
                                    callee_val.type_of(),
                                    self.describe_origin()
                                ),
                            )));
                        };
                        self.call_user_fn(doc, fn_id, arg_vals, fuel, call_depth, event_state)
                    }
                }
            }
            Expr::Unary { op, expr } => {
                if matches!(op, UnaryOp::Delete) {
                    let (object, property) = match &**expr {
                        Expr::Member { object, property } => (object, property.clone()),
                        Expr::Index { object, index } => {
                            let receiver = self.eval_expr(
                                doc,
                                object,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?;
                            let key = self.eval_expr(doc, index, fuel, call_depth, event_state)?;
                            if let ScriptValue::ObjectRef(id) = receiver {
                                if let Some(pairs) = self.plain_objects.get_mut(id) {
                                    let key = key.to_js_string();
                                    pairs.retain(|(name, _)| name != &key);
                                    self.forget_non_enumerable(id, &key);
                                }
                            }
                            return Ok(ScriptValue::Bool(true));
                        }
                        _ => {
                            let _ = self.eval_expr(doc, expr, fuel, call_depth, event_state)?;
                            return Ok(ScriptValue::Bool(true));
                        }
                    };
                    let receiver = self.eval_expr(doc, object, fuel, call_depth, event_state)?;
                    match receiver {
                        ScriptValue::ObjectRef(id) => {
                            if let Some(pairs) = self.plain_objects.get_mut(id) {
                                pairs.retain(|(name, _)| name != &property);
                            }
                            self.forget_non_enumerable(id, &property);
                        }
                        ScriptValue::Object(mut pairs) => {
                            pairs.retain(|(name, _)| name != &property);
                            if let Expr::Ident(name) = &**object {
                                self.assign_existing_or_global(name, ScriptValue::Object(pairs))?;
                            }
                        }
                        _ => {}
                    }
                    return Ok(ScriptValue::Bool(true));
                }
                let v = self.eval_expr(doc, expr, fuel, call_depth, event_state)?;
                Ok(match op {
                    UnaryOp::Not => ScriptValue::Bool(!v.is_truthy()),
                    UnaryOp::Neg => ScriptValue::Number(-v.to_number()),
                    UnaryOp::Pos => ScriptValue::Number(v.to_number()),
                    UnaryOp::BitNot => ScriptValue::Number(f64::from(!js_to_i32(&v))),
                    UnaryOp::Typeof => ScriptValue::String(v.type_of().to_string()),
                    UnaryOp::Void => ScriptValue::Undefined,
                    UnaryOp::Delete => ScriptValue::Bool(true),
                })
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
                let rv = self.eval_expr(doc, right, fuel, call_depth, event_state)?;
                if *op == BinaryOp::In {
                    return Ok(ScriptValue::Bool(self.has_property(
                        doc,
                        &rv,
                        &lv.to_js_string(),
                    )));
                }
                if let (
                    BinaryOp::Instanceof,
                    ScriptValue::Element(node),
                    ScriptValue::Function(fid),
                ) = (*op, &lv, &rv)
                {
                    return Ok(ScriptValue::Bool(
                        self.node_is_instance_of(doc, *node, *fid),
                    ));
                }
                Ok(self.eval_binary(*op, lv, rv)?)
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
                let rhs =
                    self.eval_expr(doc, value, fuel, call_depth, event_state.as_deref_mut())?;
                self.eval_assign(doc, target, *op, rhs, fuel, call_depth, event_state)
            }
        }
    }

    pub(super) fn apply_compound_assign(
        &mut self,
        op: AssignOp,
        cur: ScriptValue,
        rhs: ScriptValue,
    ) -> Result<ScriptValue, LumenError> {
        match op {
            AssignOp::AndAssign => Ok(if cur.is_truthy() { rhs } else { cur }),
            AssignOp::OrAssign => Ok(if cur.is_truthy() { cur } else { rhs }),
            AssignOp::NullishAssign => Ok(
                if matches!(cur, ScriptValue::Null | ScriptValue::Undefined) {
                    rhs
                } else {
                    cur
                },
            ),
            _ => self.eval_binary(assign_op_to_binary(op), cur, rhs),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn eval_update(
        &mut self,
        doc: &mut Document,
        target: &AssignTarget,
        delta: f64,
        prefix: bool,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let cur = match target {
            AssignTarget::Ident(name) => self.lookup_var(name).unwrap_or(ScriptValue::Undefined),
            AssignTarget::Member { object, property } => {
                let obj =
                    self.eval_expr(doc, object, fuel, call_depth, event_state.as_deref_mut())?;
                self.get_member_value(doc, &obj, property)?
            }
            AssignTarget::Index { object, index } => {
                let obj =
                    self.eval_expr(doc, object, fuel, call_depth, event_state.as_deref_mut())?;
                let idx =
                    self.eval_expr(doc, index, fuel, call_depth, event_state.as_deref_mut())?;
                self.get_index_value(doc, &obj, &idx)?
            }
            AssignTarget::Pattern(_) => {
                return Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_SYNTAX_ERROR",
                    "invalid destructuring target for '++' or '--'",
                )))
            }
        };
        let old_num = cur.to_number();
        let new_val = ScriptValue::Number(old_num + delta);
        let _ = self.eval_assign(
            doc,
            target,
            AssignOp::Assign,
            new_val.clone(),
            fuel,
            call_depth,
            event_state,
        )?;
        Ok(if prefix {
            new_val
        } else {
            ScriptValue::Number(old_num)
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn eval_assign(
        &mut self,
        doc: &mut Document,
        target: &AssignTarget,
        op: AssignOp,
        rhs: ScriptValue,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        if let AssignTarget::Pattern(pattern) = target {
            if op != AssignOp::Assign {
                return Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_SYNTAX_ERROR",
                    "destructuring assignment must use '='",
                )));
            }
            self.bind_pattern_in_scope(
                doc,
                pattern,
                rhs.clone(),
                false,
                fuel,
                call_depth,
                event_state,
                0,
            )?;
            return Ok(rhs);
        }
        match target {
            // Handled above.
            AssignTarget::Pattern(_) => Ok(rhs),
            AssignTarget::Ident(name) => {
                let final_val = if op == AssignOp::Assign {
                    rhs
                } else {
                    let cur = self.lookup_var(name).unwrap_or(ScriptValue::Undefined);
                    self.apply_compound_assign(op, cur, rhs)?
                };
                self.assign_existing_or_global(name, final_val.clone())?;
                Ok(final_val)
            }
            AssignTarget::Member { object, property } => {
                let obj =
                    self.eval_expr(doc, object, fuel, call_depth, event_state.as_deref_mut())?;
                let final_val = if op == AssignOp::Assign {
                    rhs
                } else {
                    let cur = self.read_script_property(
                        doc,
                        &obj,
                        &ReceiverKey::Named(property),
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?;
                    self.apply_compound_assign(op, cur, rhs)?
                };
                if self.proxy_id(&obj).is_some() {
                    {
                        self.proxy_set(
                            doc,
                            &obj,
                            property,
                            final_val.clone(),
                            fuel,
                            call_depth,
                            event_state,
                        )?;
                        return Ok(final_val);
                    }
                }
                if property == "__proto__"
                    && matches!(
                        obj,
                        ScriptValue::Object(_)
                            | ScriptValue::ObjectRef(_)
                            | ScriptValue::Function(_)
                    )
                    && self.set_object_prototype(&obj, &final_val)?
                {
                    return Ok(final_val);
                }
                if self.write_through_accessor(
                    doc,
                    &obj,
                    property,
                    &final_val,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                )? {
                    return Ok(final_val);
                }
                if let (ScriptValue::Array(array), "length") = (&obj, property.as_str()) {
                    // Writing `length` truncates the array or pads it with holes.
                    let wanted = final_val.to_number();
                    if wanted >= 0.0 && wanted.fract() == 0.0 && wanted < f64::from(u32::MAX) {
                        let wanted = wanted as usize;
                        let len = array.len();
                        if wanted > len {
                            self.alloc_heap(
                                (wanted - len).saturating_mul(std::mem::size_of::<ScriptValue>()),
                            )?;
                        }
                        array.items().resize(wanted, ScriptValue::ArrayHole);
                    }
                } else if let ScriptValue::Array(array) = &obj {
                    self.set_array_named_property(array, property, final_val.clone())?;
                } else if let ScriptValue::Element(node_id) = obj {
                    set_element_property(self, doc, node_id, property, final_val.clone())?;
                    if self.has_pending_reactions() {
                        self.flush_elements(doc, fuel, call_depth)?;
                    }
                } else if let ScriptValue::ObjectRef(id) = obj {
                    self.set_plain_property(id, property, final_val.clone())?;
                } else if let ScriptValue::Object(mut pairs) = obj {
                    if !set_host_object_property(self, doc, &pairs, property, final_val.clone())? {
                        if let Some((_, slot)) = pairs.iter_mut().find(|(k, _)| k == property) {
                            *slot = final_val.clone();
                        } else {
                            self.alloc_heap(
                                property
                                    .len()
                                    .saturating_add(estimate_value_bytes(&final_val)),
                            )?;
                            pairs.push((property.clone(), final_val.clone()));
                        }
                        self.write_back_expr(
                            doc,
                            object,
                            ScriptValue::Object(pairs),
                            fuel,
                            call_depth,
                            event_state,
                        )?;
                    }
                } else if let ScriptValue::Function(fn_id) = obj {
                    if let Some(setter) = self.static_setter(fn_id, property) {
                        self.call_user_fn_with_this(
                            doc,
                            setter,
                            vec![final_val.clone()],
                            Some(ScriptValue::Function(fn_id)),
                            fuel,
                            call_depth,
                            event_state,
                        )?;
                    } else {
                        self.set_function_property(fn_id, property, final_val.clone())?;
                    }
                }
                Ok(final_val)
            }
            AssignTarget::Index { object, index } => {
                let (obj, location) = self.eval_method_receiver(
                    doc,
                    object,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                )?;
                let idx_val =
                    self.eval_expr(doc, index, fuel, call_depth, event_state.as_deref_mut())?;
                let final_val = if op == AssignOp::Assign {
                    rhs
                } else {
                    let cur = self.read_script_property(
                        doc,
                        &obj,
                        &ReceiverKey::Indexed(idx_val.clone()),
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?;
                    self.apply_compound_assign(op, cur, rhs)?
                };
                if !matches!(obj, ScriptValue::Array(_))
                    && self.write_through_accessor(
                        doc,
                        &obj,
                        &idx_val.to_js_string(),
                        &final_val,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?
                {
                    return Ok(final_val);
                }
                if let ScriptValue::Array(array) = &obj {
                    let idx_f = idx_val.to_number();
                    if idx_f >= 0.0 && idx_f < u32::MAX as f64 && idx_f.fract() == 0.0 {
                        let idx = idx_f as usize;
                        let len = array.len();
                        if idx >= len {
                            let gap_bytes =
                                (idx - len).saturating_mul(std::mem::size_of::<ScriptValue>());
                            self.alloc_heap(
                                gap_bytes.saturating_add(estimate_value_bytes(&final_val)),
                            )?;
                            let mut items = array.items();
                            items.resize(idx, ScriptValue::ArrayHole);
                            items.push(final_val.clone());
                        } else {
                            array.items()[idx] = final_val.clone();
                        }
                    } else {
                        let key = idx_val.to_js_string();
                        if key != "length" {
                            self.set_array_named_property(array, &key, final_val.clone())?;
                        }
                    }
                } else if let ScriptValue::Function(fn_id) = obj {
                    let key = idx_val.to_js_string();
                    if let Some(setter) = self.static_setter(fn_id, &key) {
                        self.call_user_fn_with_this(
                            doc,
                            setter,
                            vec![final_val.clone()],
                            Some(ScriptValue::Function(fn_id)),
                            fuel,
                            call_depth,
                            event_state,
                        )?;
                    } else {
                        self.set_function_property(fn_id, &key, final_val.clone())?;
                    }
                } else if let ScriptValue::Element(node_id) = obj {
                    set_element_property(
                        self,
                        doc,
                        node_id,
                        &idx_val.to_js_string(),
                        final_val.clone(),
                    )?;
                    if self.has_pending_reactions() {
                        self.flush_elements(doc, fuel, call_depth)?;
                    }
                } else if let ScriptValue::ObjectRef(id) = obj {
                    self.set_plain_property(id, &idx_val.to_js_string(), final_val.clone())?;
                } else if let ScriptValue::Object(mut pairs) = obj {
                    let key = idx_val.to_js_string();
                    if !set_host_object_property(self, doc, &pairs, &key, final_val.clone())? {
                        if let Some((_, slot)) = pairs.iter_mut().find(|(k, _)| k == &key) {
                            *slot = final_val.clone();
                        } else {
                            self.alloc_heap(
                                key.len().saturating_add(estimate_value_bytes(&final_val)),
                            )?;
                            pairs.push((key, final_val.clone()));
                        }
                        self.store_method_receiver(doc, location, ScriptValue::Object(pairs))?;
                    }
                }
                Ok(final_val)
            }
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
        let mut out = Vec::with_capacity(args.len());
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
            let label = match callee {
                Expr::Ident(name) => format!("'{name}'"),
                Expr::Member { property, .. } => format!("'.{property}'"),
                _ => format!("({})", callee_val.type_of()),
            };
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                format!(
                    "new target {label} ({}) is not a constructor {}",
                    callee_val.type_of(),
                    self.describe_origin()
                ),
            )));
        };
        self.construct_function(doc, fn_id, arg_vals, fuel, call_depth, event_state)
    }
}
