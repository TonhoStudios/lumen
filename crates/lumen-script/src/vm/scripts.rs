//! Running classic scripts, `eval` and `new Function`.

use super::*;

impl ScriptContext {
    /// `Function(p1, ..., body)` (and `AsyncFunction`, `GeneratorFunction`,
    /// `AsyncGeneratorFunction`): compiles a function whose scope is the global one.
    pub(super) fn construct_function_from_source(
        &mut self,
        doc: &mut Document,
        args: &[ScriptValue],
        is_async: bool,
        is_generator: bool,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<ScriptValue, EvalAbort> {
        // Every argument goes through `ToString`, in order: template compilers pass code
        // builders whose own `toString` gives the source.
        let mut texts = Vec::with_capacity(args.len());
        for arg in args {
            texts.push(self.to_text(doc, arg.clone(), fuel, depth, None)?);
        }
        let body = texts.pop().unwrap_or_default();
        let prefix = match (is_async, is_generator) {
            (false, false) => "function",
            (true, false) => "async function",
            (false, true) => "function*",
            (true, true) => "async function*",
        };
        let source = format!("({prefix} anonymous({}\n) {{\n{body}\n}})", texts.join(","));
        self.run_in_global_scope(doc, &source, "Function constructor", fuel, depth)
    }

    /// Global (indirect) `eval(source)`: runs `source` as a script in the global scope and
    /// returns its completion value. A non-string argument is returned as is.
    pub(super) fn indirect_eval(
        &mut self,
        doc: &mut Document,
        source: Option<&ScriptValue>,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<ScriptValue, EvalAbort> {
        let Some(ScriptValue::String(source)) = source else {
            return Ok(source.cloned().unwrap_or(ScriptValue::Undefined));
        };
        let source = source.clone();
        self.run_in_global_scope(doc, &source, "eval code", fuel, depth)
    }

    /// Direct `eval(source)`: runs `source` in the caller's lexical scope (with a fresh block
    /// scope for `let`/`const` declarations) and returns its completion value.
    pub(super) fn direct_eval(
        &mut self,
        doc: &mut Document,
        source: Option<&ScriptValue>,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<ScriptValue, EvalAbort> {
        let Some(ScriptValue::String(source)) = source else {
            return Ok(source.cloned().unwrap_or(ScriptValue::Undefined));
        };
        let source = source.clone();
        let next_bytes = self.total_script_bytes.saturating_add(source.len());
        if let Err(violation) = check_limit(
            LimitKind::ScriptBytes,
            next_bytes,
            self.limits.max_script_bytes,
        ) {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            )));
        }
        self.total_script_bytes = next_bytes;
        let program = tokenize(&source, &self.limits)
            .and_then(|tokens| {
                crate::parser::parse_program_with_source(&tokens, &source, &self.limits)
            })
            .map_err(|mut err| {
                enrich_error_line_col(&mut err.message, &source);
                err.message = format!("{} (in eval code {})", err.message, self.describe_origin());
                EvalAbort::Lumen(err)
            })?;
        let name = format!("eval code #{}", self.script_names.len() + 1);
        self.inherit_script_source();
        let script = self.register_script(name, &source);
        let saved_script = std::mem::replace(&mut self.current_script, script);
        let saved_origins = std::mem::take(&mut self.active_origins);
        self.scopes.push(Scope::default());
        let result = (|| -> Result<ScriptValue, EvalAbort> {
            crate::ast::visit_var_names(&program.statements, |name| {
                self.declare_undefined_for_kind(&crate::JsStr::from(name), true)
            });
            self.hoist_fn_decls(&program.statements)?;
            let mut last = ScriptValue::Undefined;
            for stmt in &program.statements {
                if matches!(stmt, Stmt::FnDecl(_)) {
                    continue;
                }
                let (cf, val) = self.exec_stmt(doc, stmt, fuel, depth, None, false)?;
                last = val;
                match cf {
                    ControlFlow::None => {}
                    ControlFlow::Throw(err_val) => return Err(EvalAbort::JsThrow(err_val)),
                    _ => break,
                }
            }
            Ok(last)
        })();
        self.scopes.pop();
        self.current_script = saved_script;
        self.active_origins = saved_origins;
        result
    }

    pub(super) fn run_in_global_scope(
        &mut self,
        doc: &mut Document,
        source: &str,
        what: &str,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<ScriptValue, EvalAbort> {
        let next_bytes = self.total_script_bytes.saturating_add(source.len());
        if let Err(violation) = check_limit(
            LimitKind::ScriptBytes,
            next_bytes,
            self.limits.max_script_bytes,
        ) {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            )));
        }
        self.total_script_bytes = next_bytes;
        let program = tokenize(source, &self.limits)
            .and_then(|tokens| {
                crate::parser::parse_program_with_source(&tokens, source, &self.limits)
            })
            .map_err(|mut err| {
                enrich_error_line_col(&mut err.message, source);
                err.message = format!("{} (in {what} {})", err.message, self.describe_origin());
                EvalAbort::Lumen(err)
            })?;
        let name = format!("{what} #{}", self.script_names.len() + 1);
        self.inherit_script_source();
        let script = self.register_script(name, source);
        // Only the global scope is visible to the code, as for indirect eval.
        let global_only = self.scopes.first().cloned().into_iter().collect();
        let saved_scopes = std::mem::replace(&mut self.scopes, global_only);
        self.parked_scopes.push(saved_scopes);
        let saved_script = std::mem::replace(&mut self.current_script, script);
        let saved_origins = std::mem::take(&mut self.active_origins);
        let result = (|| -> Result<ScriptValue, EvalAbort> {
            crate::ast::visit_var_names(&program.statements, |name| {
                self.declare_undefined_for_kind(&crate::JsStr::from(name), true)
            });
            self.hoist_fn_decls(&program.statements)?;
            let mut last = ScriptValue::Undefined;
            for stmt in &program.statements {
                if matches!(stmt, Stmt::FnDecl(_)) {
                    continue;
                }
                let (cf, val) = self.exec_stmt(doc, stmt, fuel, depth, None, false)?;
                last = val;
                match cf {
                    ControlFlow::None => {}
                    ControlFlow::Throw(err_val) => return Err(EvalAbort::JsThrow(err_val)),
                    _ => break,
                }
            }
            Ok(last)
        })();
        self.scopes = self.parked_scopes.pop().unwrap_or_default();
        self.current_script = saved_script;
        self.active_origins = saved_origins;
        result
    }

    /// Parses and evaluates `source` against `doc`, consuming fuel against `max_script_steps` and
    /// tracking cumulative script bytes and heap allocations.
    pub fn eval_script(
        &mut self,
        doc: &mut Document,
        source: &str,
    ) -> Result<ScriptValue, LumenError> {
        let mut res = self.eval_script_inner(doc, source);
        if let Err(ref mut err) = res {
            // A syntax error already says its line.
            if !err.message.contains("(line ") {
                enrich_error_line_col(&mut err.message, source);
            }
        }
        res
    }

    pub(super) fn eval_script_inner(
        &mut self,
        doc: &mut Document,
        source: &str,
    ) -> Result<ScriptValue, LumenError> {
        self.enter_script_task(doc);
        let result = self.eval_script_task(doc, source);
        self.leave_script_task();
        result
    }

    pub(super) fn eval_script_task(
        &mut self,
        doc: &mut Document,
        source: &str,
    ) -> Result<ScriptValue, LumenError> {
        let name = self
            .next_script_name
            .take()
            .unwrap_or_else(|| format!("script #{}", self.script_names.len() + 1));
        let previous = self.current_script;
        let replacement = Self::script_override(&name);
        let source = replacement.as_deref().unwrap_or(source);
        self.current_script = self.register_script(name, source);
        let result = self.eval_script_source(doc, source);
        self.current_script = previous;
        result
    }

    /// Sets the `<script>` element `document.currentScript` returns; `None` once it has run.
    pub fn set_current_script_element(&mut self, element: Option<NodeId>) {
        self.current_script_element = element;
    }

    pub(crate) fn current_script_element(&self) -> Option<NodeId> {
        self.current_script_element
    }

    pub(super) fn eval_script_source(
        &mut self,
        doc: &mut Document,
        source: &str,
    ) -> Result<ScriptValue, LumenError> {
        let next_bytes = self.total_script_bytes.saturating_add(source.len());
        if let Err(violation) = check_limit(
            LimitKind::ScriptBytes,
            next_bytes,
            self.limits.max_script_bytes,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }
        self.total_script_bytes = next_bytes;

        let mut fuel = self.begin_step_budget();
        let mut micro_budget =
            BudgetCounter::new(LimitKind::Microtasks, self.limits.max_microtasks);
        let script = self.current_script;
        let (value, thrown) = match self.run_script_body(doc, source, &mut fuel) {
            Ok(value) => (value, None),
            Err(abort) => (
                ScriptValue::Undefined,
                self.report_uncaught(doc, abort, Some(script), &mut fuel, 0)
                    .err(),
            ),
        };
        // Per HTML Living Standard, document.currentScript is null once the script body has
        // finished executing (during microtasks, observers, inserted scripts and load events).
        let saved_current_script = self.current_script_element.take();
        if let Some(abort) = thrown {
            let error = abort_to_lumen_error(self, abort);
            // What the script queued before it stopped still runs, but not once it ran out of
            // a budget.
            if error.code == "SCRIPT_UNCAUGHT_THROW" || catchable_error_name(&error).is_some() {
                let drain =
                    self.drain_microtasks_and_observers(doc, &mut fuel, &mut micro_budget, None);
                self.current_script_element = saved_current_script;
                drain?;
            } else {
                self.current_script_element = saved_current_script;
            }
            return Err(error);
        }
        let drain = self.drain_microtasks_and_observers(doc, &mut fuel, &mut micro_budget, None);
        self.current_script_element = saved_current_script;
        let _ = drain?;
        Ok(value)
    }

    fn run_script_body(
        &mut self,
        doc: &mut Document,
        source: &str,
        fuel: &mut BudgetCounter,
    ) -> Result<ScriptValue, EvalAbort> {
        let program = tokenize(source, &self.limits)
            .and_then(|tokens| {
                crate::parser::parse_program_with_source(&tokens, source, &self.limits)
            })
            .map_err(|mut err| {
                enrich_error_line_col(&mut err.message, source);
                err
            })?;
        crate::ast::visit_var_names(&program.statements, |name| {
            self.declare_undefined_for_kind(&crate::JsStr::from(name), true)
        });
        self.hoist_fn_decls(&program.statements)?;
        let mut last = ScriptValue::Undefined;
        for stmt in &program.statements {
            if matches!(stmt, Stmt::FnDecl(_)) {
                continue;
            }
            let (cf, val) = self.exec_stmt(doc, stmt, fuel, 0, None, false)?;
            last = val;
            match cf {
                ControlFlow::None => {}
                ControlFlow::Throw(err_val) => return Err(EvalAbort::JsThrow(err_val)),
                ControlFlow::Return(_) | ControlFlow::Break(_) | ControlFlow::Continue(_) => break,
            }
        }
        Ok(last)
    }
}
