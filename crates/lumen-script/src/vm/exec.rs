//! Statement execution.

use super::coroutines::{loop_flow, LoopFlow};
use super::iteration::ScriptIterator;
use super::*;
use crate::ast::{FnNode, LoopBinding, SwitchCase};

/// How a statement ended, with its completion value.
type Completion = (ControlFlow, ScriptValue);

const DONE: Completion = (ControlFlow::None, ScriptValue::Undefined);

impl ScriptContext {
    /// Runs a statement. What it throws is returned as [`ControlFlow::Throw`]; an `Err` is an
    /// engine error, which `try` may still turn into one scripts can catch.
    pub(super) fn exec_stmt(
        &mut self,
        doc: &mut Document,
        stmt: &Stmt,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
        in_function: bool,
    ) -> Result<Completion, LumenError> {
        self.step_fuel(fuel)?;
        self.relieve_heap_pressure(doc);
        let result = self.run_stmt(doc, stmt, fuel, call_depth, event_state, in_function);
        if doc.has_changes() {
            self.sync_live_lists(doc);
        }
        match result {
            Ok(done) => Ok(done),
            Err(EvalAbort::JsThrow(value)) => {
                Ok((ControlFlow::Throw(value), ScriptValue::Undefined))
            }
            Err(EvalAbort::Lumen(err)) => Err(err),
        }
    }

    fn run_stmt(
        &mut self,
        doc: &mut Document,
        stmt: &Stmt,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
        in_function: bool,
    ) -> Result<Completion, EvalAbort> {
        // The labels before a loop belong to it and to nothing else.
        let labels = std::mem::take(&mut self.loop_labels);
        match stmt {
            Stmt::Empty => Ok(DONE),
            Stmt::Expr(expr) => {
                let value = self.eval_expr(doc, expr, fuel, call_depth, event_state)?;
                Ok((ControlFlow::None, value))
            }
            Stmt::VarDecl {
                pattern,
                init,
                is_var,
            } => {
                let value = match init {
                    Some(expr) => {
                        self.eval_expr(doc, expr, fuel, call_depth, event_state.as_deref_mut())?
                    }
                    None if *is_var => return Ok(DONE),
                    None => ScriptValue::Undefined,
                };
                self.bind_pattern_in_scope(
                    doc,
                    pattern,
                    value,
                    *is_var,
                    fuel,
                    call_depth,
                    event_state,
                    0,
                )?;
                Ok(DONE)
            }
            Stmt::FnDecl(node) => {
                self.declare_function(node)?;
                Ok(DONE)
            }
            Stmt::ClassDecl(class) => {
                let crate::ast::ClassDecl {
                    name,
                    super_class,
                    constructor,
                    methods,
                    initializers,
                } = &**class;
                let class = self.build_class_fn(
                    doc,
                    (name, true),
                    super_class.as_ref(),
                    constructor.as_ref(),
                    methods,
                    initializers,
                    fuel,
                    call_depth,
                    event_state,
                )?;
                if let Some(scope) = self.scopes.last() {
                    scope.insert(name.clone().into(), ScriptValue::Function(class));
                }
                Ok(DONE)
            }
            Stmt::Block(stmts) => {
                // A block that declares nothing of its own needs no environment: names in it
                // resolve exactly as in the code around it, one level sooner.
                if !declares_in_block(stmts) {
                    return Ok(self.exec_stmt_list(
                        doc,
                        stmts,
                        fuel,
                        call_depth,
                        event_state,
                        in_function,
                    )?);
                }
                self.scopes.push(Scope::default());
                let result =
                    self.exec_stmt_list(doc, stmts, fuel, call_depth, event_state, in_function);
                self.scopes.pop();
                Ok(result?)
            }
            Stmt::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let branch = if self
                    .eval_expr(doc, cond, fuel, call_depth, event_state.as_deref_mut())?
                    .is_truthy()
                {
                    Some(then_branch)
                } else {
                    else_branch.as_ref()
                };
                match branch {
                    Some(stmt) => {
                        Ok(self.exec_stmt(doc, stmt, fuel, call_depth, event_state, in_function)?)
                    }
                    None => Ok(DONE),
                }
            }
            Stmt::Switch {
                discriminant,
                cases,
            } => self.run_switch(
                doc,
                discriminant,
                cases,
                fuel,
                call_depth,
                event_state,
                in_function,
            ),
            Stmt::VarDeclList(decls) => {
                Ok(self.exec_stmt_list(doc, decls, fuel, call_depth, event_state, in_function)?)
            }
            Stmt::DoWhile { body, cond } => self.run_loop(
                doc,
                (None, Some(cond), None, body),
                (&labels, true, false),
                fuel,
                call_depth,
                event_state,
                in_function,
            ),
            Stmt::With { object, body } => {
                let object =
                    self.eval_expr(doc, object, fuel, call_depth, event_state.as_deref_mut())?;
                if matches!(object, ScriptValue::Null | ScriptValue::Undefined) {
                    return Err(self.guarded_error(
                        "SCRIPT_TYPE_ERROR",
                        "SCRIPT_TYPE_IN_TRY",
                        format!(
                            "cannot use {} as the object of 'with' {}",
                            object.to_js_string(),
                            self.describe_origin()
                        ),
                    ));
                }
                let depth = self.scopes.len();
                self.alloc_heap(std::mem::size_of::<Scope>())?;
                self.scopes.push(Scope::with_object(object));
                let result = self.run_stmt(doc, body, fuel, call_depth, event_state, in_function);
                self.scopes.truncate(depth);
                result
            }
            Stmt::While { cond, body } => self.run_loop(
                doc,
                (None, Some(cond), None, body),
                (&labels, false, false),
                fuel,
                call_depth,
                event_state,
                in_function,
            ),
            Stmt::For {
                init,
                cond,
                update,
                body,
                fresh_scope,
            } => {
                let depth = self.scopes.len();
                if *fresh_scope
                    || init
                        .as_deref()
                        .is_some_and(|init| declares_in_block(std::slice::from_ref(init)))
                {
                    self.scopes.push(Scope::default());
                }
                let result = self.run_loop(
                    doc,
                    (init.as_deref(), cond.as_deref(), update.as_deref(), body),
                    (&labels, false, *fresh_scope),
                    fuel,
                    call_depth,
                    event_state,
                    in_function,
                );
                self.scopes.truncate(depth);
                result
            }
            Stmt::ForIn {
                pattern,
                binding,
                iterable,
                body,
            } => {
                let object =
                    self.eval_expr(doc, iterable, fuel, call_depth, event_state.as_deref_mut())?;
                let keys: Vec<ScriptValue> = self
                    .enumerable_keys(&object)
                    .into_iter()
                    .map(|s| ScriptValue::String(s.into()))
                    .collect();
                self.run_each(
                    doc,
                    (pattern, *binding, body, &labels),
                    ScriptIterator::Values(keys.into_iter()),
                    fuel,
                    call_depth,
                    event_state,
                    in_function,
                )
            }
            Stmt::ForOf {
                pattern,
                binding,
                iterable,
                body,
                ..
            } => {
                let value =
                    self.eval_expr(doc, iterable, fuel, call_depth, event_state.as_deref_mut())?;
                let iterator =
                    self.open_iterator(doc, &value, fuel, call_depth, event_state.as_deref_mut())?;
                self.run_each(
                    doc,
                    (pattern, *binding, body, &labels),
                    iterator,
                    fuel,
                    call_depth,
                    event_state,
                    in_function,
                )
            }
            Stmt::Return(expr) => {
                let value = match expr {
                    Some(expr) => self.eval_expr(doc, expr, fuel, call_depth, event_state)?,
                    None => ScriptValue::Undefined,
                };
                Ok((ControlFlow::Return(value), ScriptValue::Undefined))
            }
            Stmt::Throw(expr) => {
                let value = self.eval_expr(doc, expr, fuel, call_depth, event_state)?;
                Ok((ControlFlow::Throw(value), ScriptValue::Undefined))
            }
            Stmt::Try {
                try_block,
                catch_param,
                catch_block,
                finally_block,
            } => {
                let scope_depth = self.scopes.len();
                if declares_in_block(try_block) {
                    self.scopes.push(Scope::default());
                }
                let outer_handler = self.inside_try_catch;
                self.inside_try_catch |= catch_block.is_some();
                let result = self.exec_stmt_list(
                    doc,
                    try_block,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                    in_function,
                );
                self.inside_try_catch = outer_handler;
                // An error can leave scopes of the blocks it left behind on the stack.
                self.scopes.truncate(scope_depth);
                let mut done = self.catchable(result);

                if let (Ok((ControlFlow::Throw(_), _)), Some(block)) = (&done, catch_block) {
                    if let (Ok((ControlFlow::Throw(value), _)), Some(name)) = (done, catch_param) {
                        let scope = Scope::default();
                        scope.insert(name.clone(), value);
                        self.scopes.push(scope);
                    }
                    if declares_in_block(block) {
                        self.scopes.push(Scope::default());
                    }
                    let result = self.exec_stmt_list(
                        doc,
                        block,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                        in_function,
                    );
                    self.scopes.truncate(scope_depth);
                    done = self.catchable(result);
                }

                if let Some(block) = finally_block {
                    // The budgets that stop a script also keep it from running `finally`.
                    let done = done?;
                    if declares_in_block(block) {
                        self.scopes.push(Scope::default());
                    }
                    let result =
                        self.exec_stmt_list(doc, block, fuel, call_depth, event_state, in_function);
                    self.scopes.truncate(scope_depth);
                    let (flow, _) = result?;
                    return Ok(if matches!(flow, ControlFlow::None) {
                        done
                    } else {
                        (flow, ScriptValue::Undefined)
                    });
                }
                Ok(done?)
            }
            Stmt::Labeled { label, body } => {
                if matches!(
                    **body,
                    Stmt::While { .. }
                        | Stmt::DoWhile { .. }
                        | Stmt::For { .. }
                        | Stmt::ForOf { .. }
                        | Stmt::ForIn { .. }
                        | Stmt::Labeled { .. }
                ) {
                    self.loop_labels = labels;
                    self.loop_labels.push(label.clone());
                }
                let (flow, value) =
                    self.exec_stmt(doc, body, fuel, call_depth, event_state, in_function)?;
                Ok(match flow {
                    ControlFlow::Break(Some(target)) if target == *label => {
                        (ControlFlow::None, value)
                    }
                    other => (other, value),
                })
            }
            Stmt::Break(label) => Ok((ControlFlow::Break(label.clone()), ScriptValue::Undefined)),
            Stmt::Continue(label) => {
                Ok((ControlFlow::Continue(label.clone()), ScriptValue::Undefined))
            }
            Stmt::ImportDecl {
                specifiers,
                source,
                module_type,
            } => {
                let ns_val = self.load_module_by_specifier(doc, source, module_type.as_deref())?;
                for spec in specifiers {
                    match spec {
                        ImportSpecifier::Namespace(local) => {
                            if let Some(scope) = self.scopes.last() {
                                scope.insert(local.clone().into(), ns_val.clone());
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
                                    scope.insert(local.clone().into(), val);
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
                                    scope.insert(local.clone().into(), val);
                                }
                            }
                        }
                    }
                }
                Ok(DONE)
            }
            Stmt::ExportDecl { stmt, names } => {
                let (cf, val) = if matches!(**stmt, Stmt::FnDecl(_)) {
                    (ControlFlow::None, ScriptValue::Undefined)
                } else {
                    self.exec_stmt(doc, stmt, fuel, call_depth, event_state, in_function)?
                };
                if matches!(cf, ControlFlow::None) {
                    let cur_scope = self.scopes.last().cloned();
                    for ExportSpecifier { local, exported } in names {
                        let value = self.lookup_var(local).unwrap_or(ScriptValue::Undefined);
                        self.set_active_module_export(exported, value)?;
                        if let Some(ref scope) = cur_scope {
                            self.set_active_module_live_export(exported, scope.clone(), local);
                        }
                    }
                }
                Ok((cf, val))
            }
            Stmt::ExportDefault(expr) => {
                let value = self.eval_expr(doc, expr, fuel, call_depth, event_state)?;
                self.set_active_module_export("default", value)?;
                Ok(DONE)
            }
            Stmt::ExportNamed {
                specifiers,
                source,
                module_type,
            } => {
                if let Some(src) = source {
                    let ns_val = self.load_module_by_specifier(doc, src, module_type.as_deref())?;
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
                Ok(DONE)
            }
            Stmt::ExportAll {
                source,
                alias,
                module_type,
            } => {
                let ns_val = self.load_module_by_specifier(doc, source, module_type.as_deref())?;
                if let Some(alias_name) = alias {
                    self.set_active_module_export(alias_name, ns_val)?;
                } else if let ScriptValue::ObjectRef(id) = ns_val {
                    let props = self
                        .plain_objects
                        .get(id)
                        .map(|props| props.to_vec())
                        .unwrap_or_default();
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
                Ok(DONE)
            }
        }
    }

    /// Turns an engine error scripts can catch into what they catch.
    fn catchable(
        &mut self,
        result: Result<Completion, LumenError>,
    ) -> Result<Completion, LumenError> {
        result.or_else(|err| match self.caught_error(&err) {
            Some(value) => Ok((ControlFlow::Throw(value), ScriptValue::Undefined)),
            None => Err(err),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn run_switch(
        &mut self,
        doc: &mut Document,
        discriminant: &Expr,
        cases: &[SwitchCase],
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
        in_function: bool,
    ) -> Result<Completion, EvalAbort> {
        let value = self.eval_expr(
            doc,
            discriminant,
            fuel,
            call_depth,
            event_state.as_deref_mut(),
        )?;
        let depth = self.scopes.len();
        self.scopes.push(Scope::default());
        let result = (|| {
            for case in cases {
                self.hoist_fn_decls(&case.body)?;
            }
            let tests: Vec<&Option<Expr>> = cases.iter().map(|case| &case.test).collect();
            let Some(start) = self.matching_case(
                doc,
                &value,
                &tests,
                fuel,
                call_depth,
                event_state.as_deref_mut(),
            )?
            else {
                return Ok(DONE);
            };
            let mut last = ScriptValue::Undefined;
            for stmt in cases[start..].iter().flat_map(|case| &case.body) {
                if matches!(stmt, Stmt::FnDecl(_)) {
                    continue;
                }
                let (flow, value) = self.exec_stmt(
                    doc,
                    stmt,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                    in_function,
                )?;
                last = value;
                match flow {
                    ControlFlow::None => {}
                    ControlFlow::Break(None) => break,
                    other => return Ok((other, last)),
                }
            }
            Ok((ControlFlow::None, last))
        })();
        self.scopes.truncate(depth);
        result
    }

    /// The case of a `switch` that `value` selects, by its position in `tests`; `None` in
    /// `tests` stands for `default`.
    pub(super) fn matching_case(
        &mut self,
        doc: &mut Document,
        value: &ScriptValue,
        tests: &[&Option<Expr>],
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<Option<usize>, EvalAbort> {
        for (index, test) in tests.iter().enumerate() {
            if let Some(test) = test {
                let candidate =
                    self.eval_expr(doc, test, fuel, call_depth, event_state.as_deref_mut())?;
                if strict_eq(value, &candidate) {
                    return Ok(Some(index));
                }
            }
        }
        Ok(tests.iter().position(|test| test.is_none()))
    }

    /// Runs `while`, `do...while` and `for`, given as `(init, test, update, body)`, with the
    /// labels before it, whether the body runs before the first test, and whether each
    /// iteration gets its own copy of the variables of the head.
    #[allow(clippy::too_many_arguments)]
    fn run_loop(
        &mut self,
        doc: &mut Document,
        (init, cond, update, body): (Option<&Stmt>, Option<&Expr>, Option<&Expr>, &Stmt),
        (labels, body_first, fresh_scope): (&[String], bool, bool),
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
        in_function: bool,
    ) -> Result<Completion, EvalAbort> {
        if let Some(init) = init {
            let (flow, _) = self.exec_stmt(
                doc,
                init,
                fuel,
                call_depth,
                event_state.as_deref_mut(),
                in_function,
            )?;
            if !matches!(flow, ControlFlow::None) {
                return Ok((flow, ScriptValue::Undefined));
            }
        }
        let mut last = ScriptValue::Undefined;
        let mut skip_test = body_first;
        loop {
            self.step_fuel(fuel)?;
            if let (Some(cond), false) = (cond, skip_test) {
                if !self
                    .eval_expr(doc, cond, fuel, call_depth, event_state.as_deref_mut())?
                    .is_truthy()
                {
                    break;
                }
            }
            skip_test = false;
            let (flow, value) = self.exec_stmt(
                doc,
                body,
                fuel,
                call_depth,
                event_state.as_deref_mut(),
                in_function,
            )?;
            last = value;
            match loop_flow(flow, labels) {
                LoopFlow::NextIteration => {}
                LoopFlow::Stop => break,
                LoopFlow::Exit(flow) => return Ok((flow, last)),
            }
            if fresh_scope {
                self.refresh_loop_scope();
            }
            if let Some(update) = update {
                self.eval_expr(doc, update, fuel, call_depth, event_state.as_deref_mut())?;
            }
        }
        Ok((ControlFlow::None, last))
    }

    /// Gives the next iteration of a `for` its own copy of the variables of the head, so
    /// functions made in this one keep the values they saw.
    pub(super) fn refresh_loop_scope(&mut self) {
        if let Some(scope) = self.scopes.last_mut() {
            let copy = Scope::default();
            scope.for_each_binding(|name, value| {
                copy.insert(name.to_string().into(), value.clone());
            });
            *scope = copy;
        }
    }

    /// Runs the body of `for...of` or `for...in`, given as `(pattern, binding, body, labels)`,
    /// once per value of `iterator`. Each iteration gets a scope of its own, where `let` and
    /// `const` bind the value; `var` binds it in the function and a bare head assigns it.
    #[allow(clippy::too_many_arguments)]
    fn run_each(
        &mut self,
        doc: &mut Document,
        (pattern, binding, body, labels): (&BindingPattern, LoopBinding, &Stmt, &[String]),
        mut iterator: ScriptIterator,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
        in_function: bool,
    ) -> Result<Completion, EvalAbort> {
        let depth = self.scopes.len();
        let mut last = ScriptValue::Undefined;
        while let Some(item) = self.iterator_step(
            doc,
            &mut iterator,
            fuel,
            call_depth,
            event_state.as_deref_mut(),
        )? {
            self.step_fuel(fuel)?;
            self.scopes.push(Scope::default());
            let result = self
                .bind_pattern_in_scope(
                    doc,
                    pattern,
                    item,
                    binding == LoopBinding::Var,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                    0,
                )
                .and_then(|()| {
                    Ok(self.exec_stmt(
                        doc,
                        body,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                        in_function,
                    )?)
                });
            self.scopes.truncate(depth);
            let after = match result {
                Ok((flow, value)) => {
                    last = value;
                    match loop_flow(flow, labels) {
                        LoopFlow::NextIteration => continue,
                        LoopFlow::Stop => Ok(ControlFlow::None),
                        LoopFlow::Exit(flow) => Ok(flow),
                    }
                }
                Err(abort) => Err(abort),
            };
            // The loop ends early: the iterator hears about it, and an error from the body
            // wins over one thrown while closing.
            let closed = self.close_iterator(doc, &iterator, fuel, call_depth, event_state);
            let after = after?;
            if !matches!(after, ControlFlow::Throw(_)) {
                closed?;
            }
            return Ok((after, last));
        }
        Ok((ControlFlow::None, last))
    }

    /// The keys `for...in` goes over: the enumerable ones of `object` and then those it
    /// inherits, unless shadowed.
    pub(super) fn enumerable_keys(&self, object: &ScriptValue) -> Vec<String> {
        let mut keys = self.own_enumerable_keys(object);
        // Web IDL operations are enumerable: `for (var name in observer)` finds `observe`.
        if let ScriptValue::Object(pairs) = object {
            let operations = host_object_tag(pairs).map_or(&[][..], setup::web_idl_operations);
            for &operation in operations {
                if !keys.iter().any(|key| key == operation) {
                    keys.push(operation.to_string());
                }
            }
        }
        // The next object of the prototype chain: an `Object.create` link, or the prototype
        // object of the constructor the object comes from (`M.prototype.bind = ...`).
        let link = |value: &ScriptValue| match value {
            ScriptValue::ObjectRef(id) if self.object_prototypes.contains_key(id) => {
                self.object_prototypes.get(id).cloned()
            }
            ScriptValue::ObjectRef(_) | ScriptValue::Object(_) => self
                .object_class(value)
                .filter(|&class| class != self.host_fns.object)
                .map(|class| self.fn_prototype_value(class)),
            _ => None,
        };
        let mut next = link(object);
        for _ in 0..64 {
            let Some(proto) = next else {
                break;
            };
            for key in self.own_enumerable_keys(&proto) {
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
            next = link(&proto);
        }
        keys
    }

    /// Makes a function of `node` that sees the current scopes.
    pub(super) fn make_closure(&mut self, node: &Arc<FnNode>) -> Result<usize, LumenError> {
        let mut captured = self.capture_scopes()?;
        let fn_id = self.functions.len();
        // A named function expression sees its own name inside its body, in a scope of its own
        // that parameters and local variables can shadow.
        if node.binds_name {
            self.alloc_heap(node.name.len().saturating_add(64))?;
            let scope = Scope::default();
            scope.insert(node.name.clone().into(), ScriptValue::Function(fn_id));
            captured.push(scope);
        }
        self.functions.push(CallableFn::User {
            node: Arc::clone(node),
            captured: captured.into(),
            super_class: self.active_super_class,
            origin: self.code_origin(node.offset as usize),
        });
        Ok(fn_id)
    }

    fn declare_function(&mut self, node: &Arc<FnNode>) -> Result<(), LumenError> {
        let fn_id = self.make_closure(node)?;
        if let Some(scope) = self.scopes.last() {
            scope.insert(node.name.clone().into(), ScriptValue::Function(fn_id));
        }
        Ok(())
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
                Stmt::FnDecl(node) => self.declare_function(node)?,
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
    ) -> Result<Completion, LumenError> {
        self.hoist_fn_decls(stmts)?;
        let mut last = ScriptValue::Undefined;
        for stmt in stmts {
            if matches!(stmt, Stmt::FnDecl(_)) {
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

/// Whether running `stmts` as a block binds a name in the block's own environment: a `let`,
/// `const`, `class` or function declaration directly in it (`var` belongs to the function).
pub(super) fn declares_in_block(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|stmt| match stmt {
        Stmt::VarDecl { is_var, .. } => !is_var,
        Stmt::VarDeclList(decls) => declares_in_block(decls),
        Stmt::FnDecl(_)
        | Stmt::ClassDecl { .. }
        | Stmt::ImportDecl { .. }
        | Stmt::ExportDecl { .. }
        | Stmt::ExportDefault(_)
        | Stmt::ExportNamed { .. } => true,
        Stmt::Labeled { body, .. } => declares_in_block(std::slice::from_ref(body)),
        _ => false,
    })
}
