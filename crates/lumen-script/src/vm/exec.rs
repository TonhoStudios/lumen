//! Statement execution.

use super::*;

impl ScriptContext {
    pub(super) fn exec_stmt(
        &mut self,
        doc: &mut Document,
        stmt: &Stmt,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
        in_function: bool,
    ) -> Result<(ControlFlow, ScriptValue), LumenError> {
        self.step_fuel(fuel)?;

        match stmt {
            Stmt::Empty => Ok((ControlFlow::None, ScriptValue::Undefined)),
            Stmt::VarDecl {
                pattern,
                init,
                is_var,
            } => {
                if *is_var && init.is_none() {
                    return Ok((ControlFlow::None, ScriptValue::Undefined));
                }
                let val = match init {
                    Some(expr) => match self.eval_expr(
                        doc,
                        expr,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    ) {
                        Ok(v) => v,
                        Err(EvalAbort::JsThrow(tv)) => {
                            return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                        }
                        Err(EvalAbort::Lumen(e)) => return Err(e),
                    },
                    None => ScriptValue::Undefined,
                };
                match self.bind_pattern_in_scope(
                    doc,
                    pattern,
                    val,
                    *is_var,
                    fuel,
                    call_depth,
                    event_state,
                    0,
                ) {
                    Ok(()) => Ok((ControlFlow::None, ScriptValue::Undefined)),
                    Err(EvalAbort::JsThrow(tv)) => {
                        Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                    }
                    Err(EvalAbort::Lumen(e)) => Err(e),
                }
            }
            Stmt::FnDecl {
                name,
                params,
                body,
                is_async,
                offset,
            } => {
                let class_scope = if !name.is_empty() {
                    let s = Scope::default();
                    s.declare_undefined(name);
                    self.scopes.push(s.clone());
                    Some(s)
                } else {
                    None
                };
                let captured = match self.capture_scopes() {
                    Ok(c) => c,
                    Err(e) => {
                        if class_scope.is_some() {
                            self.scopes.pop();
                        }
                        return Err(e);
                    }
                };
                let fn_id = self.functions.len();
                self.functions.push(CallableFn::User {
                    params: params.clone(),
                    body: body.clone(),
                    captured,
                    is_async: *is_async,
                    super_class: self.active_super_class,
                    origin: self.code_origin(*offset),
                });
                self.user_fn_names.insert(fn_id, Arc::from(name.as_str()));
                if let Some(scope) = self.scopes.last() {
                    scope.insert(name.clone(), ScriptValue::Function(fn_id));
                }
                Ok((ControlFlow::None, ScriptValue::Undefined))
            }
            Stmt::ClassDecl {
                name,
                super_class,
                constructor,
                methods,
                initializers,
            } => {
                let class_fn_id = match self.build_class_fn(
                    doc,
                    name.clone(),
                    super_class.as_ref(),
                    constructor.as_ref(),
                    methods,
                    initializers,
                    fuel,
                    call_depth,
                    event_state,
                ) {
                    Ok(id) => id,
                    Err(EvalAbort::JsThrow(tv)) => {
                        return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                    }
                    Err(EvalAbort::Lumen(e)) => return Err(e),
                };
                if let Some(scope) = self.scopes.last() {
                    scope.insert(name.clone(), ScriptValue::Function(class_fn_id));
                }
                Ok((ControlFlow::None, ScriptValue::Undefined))
            }
            Stmt::Block(stmts) => {
                self.scopes.push(Scope::default());
                let res = self.exec_stmt_list(
                    doc,
                    stmts,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                    in_function,
                );
                self.scopes.pop();
                res
            }
            Stmt::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let c =
                    match self.eval_expr(doc, cond, fuel, call_depth, event_state.as_deref_mut()) {
                        Ok(v) => v,
                        Err(EvalAbort::JsThrow(tv)) => {
                            return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                        }
                        Err(EvalAbort::Lumen(e)) => return Err(e),
                    };
                if c.is_truthy() {
                    self.exec_stmt(doc, then_branch, fuel, call_depth, event_state, in_function)
                } else if let Some(else_stmt) = else_branch {
                    self.exec_stmt(doc, else_stmt, fuel, call_depth, event_state, in_function)
                } else {
                    Ok((ControlFlow::None, ScriptValue::Undefined))
                }
            }
            Stmt::Switch {
                discriminant,
                cases,
            } => {
                let disc_val = match self.eval_expr(
                    doc,
                    discriminant,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                ) {
                    Ok(v) => v,
                    Err(EvalAbort::JsThrow(tv)) => {
                        return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                    }
                    Err(EvalAbort::Lumen(e)) => return Err(e),
                };

                self.scopes.push(Scope::default());
                let switch_res = (|| -> Result<(ControlFlow, ScriptValue), LumenError> {
                    let mut matched_idx = None;
                    let mut default_idx = None;
                    for (idx, case) in cases.iter().enumerate() {
                        self.step_fuel(fuel)?;
                        match &case.test {
                            Some(test_expr) => {
                                let test_val = match self.eval_expr(
                                    doc,
                                    test_expr,
                                    fuel,
                                    call_depth,
                                    event_state.as_deref_mut(),
                                ) {
                                    Ok(v) => v,
                                    Err(EvalAbort::JsThrow(tv)) => {
                                        return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                                    }
                                    Err(EvalAbort::Lumen(e)) => return Err(e),
                                };
                                if strict_eq(&disc_val, &test_val) {
                                    matched_idx = Some(idx);
                                    break;
                                }
                            }
                            None => {
                                if default_idx.is_none() {
                                    default_idx = Some(idx);
                                }
                            }
                        }
                    }

                    let mut last = ScriptValue::Undefined;
                    if let Some(start_idx) = matched_idx.or(default_idx) {
                        for case in &cases[start_idx..] {
                            let (cf, val) = self.exec_stmt_list(
                                doc,
                                &case.body,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                                in_function,
                            )?;
                            last = val;
                            match cf {
                                ControlFlow::None => {}
                                ControlFlow::Break(None) => break,
                                ControlFlow::Break(Some(_))
                                | ControlFlow::Continue(_)
                                | ControlFlow::Return(_)
                                | ControlFlow::Throw(_) => return Ok((cf, last)),
                            }
                        }
                    }
                    Ok((ControlFlow::None, last))
                })();
                self.scopes.pop();
                switch_res
            }
            Stmt::VarDeclList(decls) => {
                self.exec_stmt_list(doc, decls, fuel, call_depth, event_state, in_function)
            }
            Stmt::DoWhile { body, cond } => {
                let mut last;
                loop {
                    self.step_fuel(fuel)?;
                    let (cf, val) = self.exec_stmt(
                        doc,
                        body,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                        in_function,
                    )?;
                    last = val;
                    match cf {
                        ControlFlow::None | ControlFlow::Continue(None) => {}
                        ControlFlow::Break(None) => break,
                        ControlFlow::Break(Some(l)) => {
                            return Ok((ControlFlow::Break(Some(l)), last))
                        }
                        ControlFlow::Continue(Some(l)) => {
                            return Ok((ControlFlow::Continue(Some(l)), last))
                        }
                        ControlFlow::Return(rv) => {
                            return Ok((ControlFlow::Return(rv), ScriptValue::Undefined))
                        }
                        ControlFlow::Throw(tv) => {
                            return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                        }
                    }
                    let c = match self.eval_expr(
                        doc,
                        cond,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    ) {
                        Ok(v) => v,
                        Err(EvalAbort::JsThrow(tv)) => {
                            return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                        }
                        Err(EvalAbort::Lumen(e)) => return Err(e),
                    };
                    if !c.is_truthy() {
                        break;
                    }
                }
                Ok((ControlFlow::None, last))
            }
            Stmt::While { cond, body } => {
                let mut last = ScriptValue::Undefined;
                loop {
                    self.step_fuel(fuel)?;
                    let c = match self.eval_expr(
                        doc,
                        cond,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    ) {
                        Ok(v) => v,
                        Err(EvalAbort::JsThrow(tv)) => {
                            return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                        }
                        Err(EvalAbort::Lumen(e)) => return Err(e),
                    };
                    if !c.is_truthy() {
                        break;
                    }
                    let (cf, val) = self.exec_stmt(
                        doc,
                        body,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                        in_function,
                    )?;
                    last = val;
                    match cf {
                        ControlFlow::None | ControlFlow::Continue(None) => {}
                        ControlFlow::Break(None) => break,
                        ControlFlow::Break(Some(l)) => {
                            return Ok((ControlFlow::Break(Some(l)), last))
                        }
                        ControlFlow::Continue(Some(l)) => {
                            return Ok((ControlFlow::Continue(Some(l)), last))
                        }
                        ControlFlow::Return(rv) => {
                            return Ok((ControlFlow::Return(rv), ScriptValue::Undefined))
                        }
                        ControlFlow::Throw(tv) => {
                            return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                        }
                    }
                }
                Ok((ControlFlow::None, last))
            }
            Stmt::For {
                init,
                cond,
                update,
                body,
            } => {
                self.scopes.push(Scope::default());
                let loop_res = (|| -> Result<(ControlFlow, ScriptValue), LumenError> {
                    if let Some(init_stmt) = init {
                        let (cf, _) = self.exec_stmt(
                            doc,
                            init_stmt,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                            in_function,
                        )?;
                        if !matches!(cf, ControlFlow::None) {
                            return Ok((cf, ScriptValue::Undefined));
                        }
                    }
                    let mut last = ScriptValue::Undefined;
                    loop {
                        self.step_fuel(fuel)?;
                        if let Some(cond_expr) = cond {
                            let c = match self.eval_expr(
                                doc,
                                cond_expr,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            ) {
                                Ok(v) => v,
                                Err(EvalAbort::JsThrow(tv)) => {
                                    return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                                }
                                Err(EvalAbort::Lumen(e)) => return Err(e),
                            };
                            if !c.is_truthy() {
                                break;
                            }
                        }
                        let (cf, val) = self.exec_stmt(
                            doc,
                            body,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                            in_function,
                        )?;
                        last = val;
                        match cf {
                            ControlFlow::None | ControlFlow::Continue(None) => {}
                            ControlFlow::Break(None) => break,
                            ControlFlow::Break(Some(l)) => {
                                return Ok((ControlFlow::Break(Some(l)), last))
                            }
                            ControlFlow::Continue(Some(l)) => {
                                return Ok((ControlFlow::Continue(Some(l)), last))
                            }
                            ControlFlow::Return(rv) => {
                                return Ok((ControlFlow::Return(rv), ScriptValue::Undefined));
                            }
                            ControlFlow::Throw(tv) => {
                                return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined));
                            }
                        }
                        if let Some(upd_expr) = update {
                            match self.eval_expr(
                                doc,
                                upd_expr,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            ) {
                                Ok(_) => {}
                                Err(EvalAbort::JsThrow(tv)) => {
                                    return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                                }
                                Err(EvalAbort::Lumen(e)) => return Err(e),
                            }
                        }
                    }
                    Ok((ControlFlow::None, last))
                })();
                self.scopes.pop();
                loop_res
            }
            Stmt::ForIn {
                pattern,
                iterable,
                body,
            } => {
                let obj_val = match self.eval_expr(
                    doc,
                    iterable,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                ) {
                    Ok(v) => v,
                    Err(EvalAbort::JsThrow(tv)) => {
                        return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                    }
                    Err(EvalAbort::Lumen(e)) => return Err(e),
                };
                let mut keys: Vec<String> = match &obj_val {
                    ScriptValue::Object(_)
                    | ScriptValue::ObjectRef(_)
                    | ScriptValue::Function(_)
                    | ScriptValue::Element(_) => self
                        .own_property_entries(&obj_val)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|(k, _)| k)
                        .filter(|k| self.is_enumerable_own(&obj_val, k))
                        .filter(|k| {
                            k != "constructor"
                                || !matches!(&obj_val, ScriptValue::Object(p) if host_object_tag(p) == Some("fn_prototype"))
                        })
                        .collect(),
                    ScriptValue::Array(items) => items
                        .items()
                        .iter()
                        .enumerate()
                        .filter(|(_, value)| !value.is_array_hole())
                        .map(|(i, _)| i.to_string())
                        .collect(),
                    ScriptValue::String(s) => {
                        (0..s.chars().count()).map(|i| i.to_string()).collect()
                    }
                    _ => Vec::new(),
                };
                // Enumerable keys inherited along the data-prototype chain, unless shadowed.
                let mut link = match &obj_val {
                    ScriptValue::ObjectRef(id) => self.object_prototypes.get(id).cloned(),
                    _ => None,
                };
                for _ in 0..64 {
                    let Some(proto) = link.take() else {
                        break;
                    };
                    let inherited: Vec<String> = match &proto {
                        ScriptValue::Array(items) => items
                            .items()
                            .iter()
                            .enumerate()
                            .filter(|(_, value)| !value.is_array_hole())
                            .map(|(i, _)| i.to_string())
                            .collect(),
                        _ => self
                            .own_property_entries(&proto)
                            .unwrap_or_default()
                            .into_iter()
                            .map(|(k, _)| k)
                            .filter(|k| self.is_enumerable_own(&proto, k))
                            .collect(),
                    };
                    for key in inherited {
                        if !keys.contains(&key) {
                            keys.push(key);
                        }
                    }
                    link = match proto {
                        ScriptValue::ObjectRef(id) => self.object_prototypes.get(&id).cloned(),
                        _ => None,
                    };
                }
                let mut last = ScriptValue::Undefined;
                for key in keys {
                    self.step_fuel(fuel)?;
                    self.scopes.push(Scope::default());
                    let bind_res = self.bind_pattern_in_current_scope(
                        doc,
                        pattern,
                        ScriptValue::String(key),
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                        0,
                    );
                    let res = match bind_res {
                        Ok(()) => self.exec_stmt(
                            doc,
                            body,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                            in_function,
                        ),
                        Err(EvalAbort::JsThrow(tv)) => {
                            Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                        }
                        Err(EvalAbort::Lumen(e)) => Err(e),
                    };
                    self.scopes.pop();
                    let (cf, val) = res?;
                    last = val;
                    match cf {
                        ControlFlow::None | ControlFlow::Continue(None) => {}
                        ControlFlow::Break(None) => break,
                        ControlFlow::Break(Some(l)) => {
                            return Ok((ControlFlow::Break(Some(l)), last))
                        }
                        ControlFlow::Continue(Some(l)) => {
                            return Ok((ControlFlow::Continue(Some(l)), last))
                        }
                        ControlFlow::Return(rv) => {
                            return Ok((ControlFlow::Return(rv), ScriptValue::Undefined))
                        }
                        ControlFlow::Throw(tv) => {
                            return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                        }
                    }
                }
                Ok((ControlFlow::None, last))
            }
            Stmt::ForOf {
                pattern,
                iterable,
                body,
            } => {
                let iter_val = match self.eval_expr(
                    doc,
                    iterable,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                ) {
                    Ok(v) => v,
                    Err(EvalAbort::JsThrow(tv)) => {
                        return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                    }
                    Err(EvalAbort::Lumen(e)) => return Err(e),
                };
                let items = match self.iterable_values(
                    doc,
                    &iter_val,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                ) {
                    Ok(items) => items,
                    Err(EvalAbort::JsThrow(tv)) => {
                        return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                    }
                    Err(EvalAbort::Lumen(e)) => return Err(e),
                };
                let mut last = ScriptValue::Undefined;
                for item in items {
                    self.step_fuel(fuel)?;
                    self.scopes.push(Scope::default());
                    let bind_res = self.bind_pattern_in_current_scope(
                        doc,
                        pattern,
                        item,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                        0,
                    );
                    let res = match bind_res {
                        Ok(()) => self.exec_stmt(
                            doc,
                            body,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                            in_function,
                        ),
                        Err(EvalAbort::JsThrow(tv)) => {
                            Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                        }
                        Err(EvalAbort::Lumen(e)) => Err(e),
                    };
                    self.scopes.pop();
                    let (cf, val) = res?;
                    last = val;
                    match cf {
                        ControlFlow::None | ControlFlow::Continue(None) => {}
                        ControlFlow::Break(None) => break,
                        ControlFlow::Break(Some(l)) => {
                            return Ok((ControlFlow::Break(Some(l)), last))
                        }
                        ControlFlow::Continue(Some(l)) => {
                            return Ok((ControlFlow::Continue(Some(l)), last))
                        }
                        ControlFlow::Return(rv) => {
                            return Ok((ControlFlow::Return(rv), ScriptValue::Undefined))
                        }
                        ControlFlow::Throw(tv) => {
                            return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                        }
                    }
                }
                Ok((ControlFlow::None, last))
            }
            Stmt::Return(expr_opt) => {
                let val = match expr_opt {
                    Some(expr) => match self.eval_expr(doc, expr, fuel, call_depth, event_state) {
                        Ok(v) => v,
                        Err(EvalAbort::JsThrow(tv)) => {
                            return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                        }
                        Err(EvalAbort::Lumen(e)) => return Err(e),
                    },
                    None => ScriptValue::Undefined,
                };
                Ok((ControlFlow::Return(val), ScriptValue::Undefined))
            }
            Stmt::Throw(expr) => {
                let val = match self.eval_expr(doc, expr, fuel, call_depth, event_state) {
                    Ok(v) => v,
                    Err(EvalAbort::JsThrow(tv)) => tv,
                    Err(EvalAbort::Lumen(e)) => return Err(e),
                };
                Ok((ControlFlow::Throw(val), ScriptValue::Undefined))
            }
            Stmt::Try {
                try_block,
                catch_param,
                catch_block,
                finally_block,
            } => {
                let scope_depth = self.scopes.len();
                self.scopes.push(Scope::default());
                let try_res = self.exec_stmt_list(
                    doc,
                    try_block,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                    in_function,
                );
                // An error can leave scopes of the blocks it left behind on the stack.
                self.scopes.truncate(scope_depth);
                let (mut cf, mut last) = match try_res {
                    Err(err) => match catchable_error_value(&err) {
                        Some(value) => (ControlFlow::Throw(value), ScriptValue::Undefined),
                        None => return Err(err),
                    },
                    Ok(done) => done,
                };

                if let ControlFlow::Throw(err_val) = cf {
                    if let Some(cb) = catch_block {
                        let mut catch_scope = HashMap::new();
                        if let Some(param) = catch_param {
                            catch_scope.insert(param.clone(), err_val);
                        }
                        self.scopes.push(Scope::new(catch_scope));
                        let catch_res = self.exec_stmt_list(
                            doc,
                            cb,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                            in_function,
                        );
                        self.scopes.pop();
                        let (c_cf, c_val) = catch_res?;
                        cf = c_cf;
                        last = c_val;
                    } else {
                        cf = ControlFlow::Throw(err_val);
                    }
                }

                if let Some(fb) = finally_block {
                    self.scopes.push(Scope::default());
                    let fin_res =
                        self.exec_stmt_list(doc, fb, fuel, call_depth, event_state, in_function);
                    self.scopes.pop();
                    let (f_cf, _) = fin_res?;
                    if !matches!(f_cf, ControlFlow::None) {
                        cf = f_cf;
                    }
                }

                Ok((cf, last))
            }
            Stmt::Labeled { label, body } => {
                let (cf, val) =
                    self.exec_stmt(doc, body, fuel, call_depth, event_state, in_function)?;
                match cf {
                    ControlFlow::Break(Some(ref l)) if l == label => Ok((ControlFlow::None, val)),
                    ControlFlow::Continue(Some(ref l)) if l == label => {
                        Ok((ControlFlow::None, val))
                    }
                    other => Ok((other, val)),
                }
            }
            Stmt::Break(label) => Ok((ControlFlow::Break(label.clone()), ScriptValue::Undefined)),
            Stmt::Continue(label) => {
                Ok((ControlFlow::Continue(label.clone()), ScriptValue::Undefined))
            }
            Stmt::Expr(expr) => match self.eval_expr(doc, expr, fuel, call_depth, event_state) {
                Ok(val) => Ok((ControlFlow::None, val)),
                Err(EvalAbort::JsThrow(tv)) => Ok((ControlFlow::Throw(tv), ScriptValue::Undefined)),
                Err(EvalAbort::Lumen(e)) => Err(e),
            },
            Stmt::ImportDecl { specifiers, source } => {
                let ns_val = self.load_module_by_specifier(doc, source)?;
                for spec in specifiers {
                    match spec {
                        ImportSpecifier::Namespace(local) => {
                            if let Some(scope) = self.scopes.last() {
                                scope.insert(local.clone(), ns_val.clone());
                            }
                        }
                        ImportSpecifier::Default(local) => {
                            if let Some((src_scope, src_name)) =
                                self.lookup_module_live_export(&ns_val, "default")
                            {
                                if let Some(scope) = self.scopes.last() {
                                    scope.insert_live_link(local.clone(), src_scope, src_name);
                                }
                            } else {
                                let val = self.read_module_export(&ns_val, "default");
                                if let Some(scope) = self.scopes.last() {
                                    scope.insert(local.clone(), val);
                                }
                            }
                        }
                        ImportSpecifier::Named { imported, local } => {
                            if let Some((src_scope, src_name)) =
                                self.lookup_module_live_export(&ns_val, imported)
                            {
                                if let Some(scope) = self.scopes.last() {
                                    scope.insert_live_link(local.clone(), src_scope, src_name);
                                }
                            } else {
                                let val = self.read_module_export(&ns_val, imported);
                                if let Some(scope) = self.scopes.last() {
                                    scope.insert(local.clone(), val);
                                }
                            }
                        }
                    }
                }
                Ok((ControlFlow::None, ScriptValue::Undefined))
            }
            Stmt::ExportDecl { stmt, names } => {
                let (cf, val) = if matches!(**stmt, Stmt::FnDecl { .. }) {
                    (ControlFlow::None, ScriptValue::Undefined)
                } else {
                    self.exec_stmt(doc, stmt, fuel, call_depth, event_state, in_function)?
                };
                if matches!(cf, ControlFlow::None) {
                    let cur_scope = self.scopes.last().cloned();
                    for name in names {
                        let exported_val = self.lookup_var(name).unwrap_or(ScriptValue::Undefined);
                        self.set_active_module_export(name, exported_val)?;
                        if let Some(ref scope) = cur_scope {
                            self.set_active_module_live_export(name, scope.clone(), name);
                        }
                    }
                }
                Ok((cf, val))
            }
            Stmt::ExportDefault(expr) => {
                match self.eval_expr(doc, expr, fuel, call_depth, event_state) {
                    Ok(val) => {
                        self.set_active_module_export("default", val)?;
                        Ok((ControlFlow::None, ScriptValue::Undefined))
                    }
                    Err(EvalAbort::JsThrow(tv)) => {
                        Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                    }
                    Err(EvalAbort::Lumen(e)) => Err(e),
                }
            }
            Stmt::ExportNamed { specifiers, source } => {
                if let Some(src) = source {
                    let ns_val = self.load_module_by_specifier(doc, src)?;
                    for ExportSpecifier { local, exported } in specifiers {
                        let val = self.read_module_export(&ns_val, local);
                        self.set_active_module_export(exported, val)?;
                        if let Some((src_scope, src_name)) =
                            self.lookup_module_live_export(&ns_val, local)
                        {
                            self.set_active_module_live_export(exported, src_scope, &src_name);
                        }
                    }
                } else {
                    let cur_scope = self.scopes.last().cloned();
                    for ExportSpecifier { local, exported } in specifiers {
                        let val = self.lookup_var(local).unwrap_or(ScriptValue::Undefined);
                        self.set_active_module_export(exported, val)?;
                        if let Some(ref scope) = cur_scope {
                            self.set_active_module_live_export(exported, scope.clone(), local);
                        }
                    }
                }
                Ok((ControlFlow::None, ScriptValue::Undefined))
            }
            Stmt::ExportAll { source, alias } => {
                let ns_val = self.load_module_by_specifier(doc, source)?;
                if let Some(alias_name) = alias {
                    self.set_active_module_export(alias_name, ns_val)?;
                } else if let ScriptValue::ObjectRef(id) = ns_val {
                    let props = self.plain_objects.get(id).cloned().unwrap_or_default();
                    for (k, v) in props {
                        if k != "default" {
                            self.set_active_module_export(&k, v)?;
                        }
                    }
                    if let Some(live_map) = self.module_live_exports.get(&id).cloned() {
                        for (k, (src_scope, src_name)) in live_map {
                            if k != "default" {
                                self.set_active_module_live_export(&k, src_scope, &src_name);
                            }
                        }
                    }
                }
                Ok((ControlFlow::None, ScriptValue::Undefined))
            }
        }
    }

    pub(super) fn hoist_fn_decls(&mut self, stmts: &[Stmt]) -> Result<(), LumenError> {
        for stmt in stmts {
            match stmt {
                Stmt::VarDecl {
                    pattern: BindingPattern::Ident(name),
                    is_var,
                    ..
                } => self.declare_undefined_for_kind(name, *is_var),
                Stmt::VarDeclList(decls) => {
                    for decl in decls {
                        if let Stmt::VarDecl {
                            pattern: BindingPattern::Ident(name),
                            is_var,
                            ..
                        } = decl
                        {
                            self.declare_undefined_for_kind(name, *is_var);
                        }
                    }
                }
                Stmt::FnDecl {
                    name,
                    params,
                    body,
                    is_async,
                    offset,
                } => {
                    let captured = self.capture_scopes()?;
                    let fn_id = self.functions.len();
                    self.functions.push(CallableFn::User {
                        params: params.clone(),
                        body: body.clone(),
                        captured,
                        is_async: *is_async,
                        super_class: self.active_super_class,
                        origin: self.code_origin(*offset),
                    });
                    self.user_fn_names.insert(fn_id, Arc::from(name.as_str()));
                    if let Some(scope) = self.scopes.last() {
                        scope.insert(name.clone(), ScriptValue::Function(fn_id));
                    }
                }
                Stmt::ExportDecl { stmt, .. } => {
                    self.hoist_fn_decls(std::slice::from_ref(stmt.as_ref()))?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn exec_stmt_list(
        &mut self,
        doc: &mut Document,
        stmts: &[Stmt],
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
        in_function: bool,
    ) -> Result<(ControlFlow, ScriptValue), LumenError> {
        self.hoist_fn_decls(stmts)?;
        let mut last = ScriptValue::Undefined;
        for stmt in stmts {
            if matches!(stmt, Stmt::FnDecl { .. }) {
                continue;
            }
            let (cf, val) = self.exec_stmt(
                doc,
                stmt,
                fuel,
                call_depth,
                event_state.as_deref_mut(),
                in_function,
            )?;
            last = val;
            if !matches!(cf, ControlFlow::None) {
                return Ok((cf, last));
            }
        }
        Ok((ControlFlow::None, last))
    }
}
