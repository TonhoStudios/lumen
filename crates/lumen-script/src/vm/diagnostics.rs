//! Where running code comes from, for error messages, and call-depth and fuel checks.

use super::*;

impl ScriptContext {
    /// Where a function defined now at `offset` comes from: the script of the running
    /// function, or the script whose top level is running.
    pub(super) fn code_origin(&self, offset: usize) -> CodeOrigin {
        CodeOrigin {
            script: self
                .active_origins
                .last()
                .map_or(self.current_script, |origin| origin.script),
            offset,
        }
    }

    /// Gives a script about to run the number its functions are located by in messages. With
    /// `LUMEN_DUMP_SCRIPTS` set to a directory, its text is also saved there, so the byte
    /// offsets of an error can be looked up in the code that really ran.
    pub(super) fn register_script(&mut self, name: String, source: &str) -> u32 {
        let number = self.script_names.len();
        if let Some(directory) = std::env::var_os("LUMEN_DUMP_SCRIPTS") {
            let label: String = name
                .chars()
                .rev()
                .take(80)
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            let path = std::path::Path::new(&directory).join(format!("{number:04}-{label}.js"));
            let saved =
                std::fs::create_dir_all(&directory).and_then(|()| std::fs::write(path, source));
            if let Err(err) = saved {
                let _logged = record(
                    ErrorTier::Low,
                    Subsystem::Script,
                    "SCRIPT_DUMP_FAILED",
                    format!("could not save script #{}: {err}", number + 1),
                );
            }
        }
        self.script_names.push(name);
        let source = self
            .next_script_source
            .take()
            .unwrap_or_else(|| self.own_script_source());
        self.script_sources.push(source);
        if let Some(profiler) = self.profiler.as_mut() {
            profiler.set_script_names(&self.script_names);
        }
        u32::try_from(number).unwrap_or(u32::MAX)
    }

    /// The replacement for a script named by its URL when `LUMEN_SCRIPT_OVERRIDES` names a
    /// directory that holds a file with the URL's last path segment. Lets a developer add
    /// logging to a page's own code while looking for an error.
    pub(super) fn script_override(name: &str) -> Option<String> {
        let directory = std::env::var_os("LUMEN_SCRIPT_OVERRIDES").filter(|v| !v.is_empty())?;
        let path = name.split(['?', '#']).next().unwrap_or_default();
        let file = path.rsplit('/').next().filter(|file| {
            !file.is_empty()
                && !file.starts_with('.')
                && file
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        })?;
        std::fs::read_to_string(std::path::Path::new(&directory).join(file)).ok()
    }

    pub(super) fn script_name(&self, script: u32) -> &str {
        if script == prelude::PRELUDE_SCRIPT {
            return "the built-in library";
        }
        self.script_names
            .get(script as usize)
            .map_or("its script", String::as_str)
    }

    /// Where the running code is: in the function whose body starts at a byte offset of a
    /// named script (with up to two callers), or at the top level of a script.
    pub(crate) fn describe_origin(&self) -> String {
        let mut frames = self.active_origins.iter().rev();
        let Some(innermost) = frames.next() else {
            return format!(
                "at the top level of {}",
                self.script_name(self.current_script)
            );
        };
        let mut out = format!(
            "in the function whose body starts at byte {} of {}",
            innermost.offset,
            self.script_name(innermost.script)
        );
        for caller in frames.take(2) {
            if caller.script == innermost.script {
                out.push_str(&format!(
                    ", called from the function at byte {}",
                    caller.offset
                ));
            } else {
                out.push_str(&format!(
                    ", called from the function at byte {} of {}",
                    caller.offset,
                    self.script_name(caller.script)
                ));
            }
        }
        out
    }

    /// Reading a property of `null` or `undefined` throws a catchable `TypeError`, as in
    /// browsers, instead of quietly giving `undefined`. The message names the expression that
    /// was nullish and where the running function starts, in which script.
    pub(super) fn reject_nullish_read(
        &self,
        obj: &ScriptValue,
        object: &Expr,
        property: &str,
    ) -> Result<(), EvalAbort> {
        if nullish_kind(obj).is_none() {
            return Ok(());
        }
        self.reject_nullish_source(obj, &describe_expr(object, 4), property)
    }

    /// [`reject_nullish_read`](Self::reject_nullish_read) for an object the source wrote as
    /// `object`.
    pub(super) fn reject_nullish_source(
        &self,
        obj: &ScriptValue,
        object: &str,
        property: &str,
    ) -> Result<(), EvalAbort> {
        let Some(kind) = nullish_kind(obj) else {
            return Ok(());
        };
        Err(self.method_type_error(format!(
            "cannot read properties of {kind} (reading '{}' of {object})",
            truncate_chars(property, 64),
        )))
    }

    /// Sets how many bytes of native stack script calls may use. Call it before running
    /// scripts on a thread whose stack is larger than the default budget allows for (leave a
    /// margin for the embedder's own frames); calls stop with a call depth error before that.
    pub fn set_stack_budget(&mut self, bytes: usize) {
        self.stack_budget = bytes;
    }

    /// Restores the default stack budget, for a thread of ordinary size.
    pub fn reset_stack_budget(&mut self) {
        self.stack_budget = stack_guard::DEFAULT_STACK_BUDGET;
    }

    /// Checks a call at depth `next_depth` against the call depth limit and the stack budget.
    pub(super) fn check_call_depth(&mut self, next_depth: usize) -> Result<(), EvalAbort> {
        let message = match check_limit(
            LimitKind::ScriptCallDepth,
            next_depth,
            self.limits.max_script_call_depth,
        ) {
            Err(violation) => violation.to_string(),
            Ok(()) => {
                let used = self.stack_guard.used(next_depth);
                if used <= self.stack_budget {
                    return Ok(());
                }
                format!(
                    "resource limit SCRIPT_CALL_DEPTH exceeded: {next_depth} nested calls use \
                     {} KiB of native stack, more than the {} KiB this thread allows",
                    used / 1024,
                    self.stack_budget / 1024
                )
            }
        };
        Err(EvalAbort::Lumen(record(
            ErrorTier::Medium,
            Subsystem::Script,
            LimitKind::ScriptCallDepth.as_str(),
            format!("{message} {}", self.describe_origin()),
        )))
    }

    pub(crate) fn push_console_log(&mut self, line: String) -> Result<(), LumenError> {
        self.alloc_heap(line.len().saturating_add(16))?;
        self.console_logs.push(line);
        Ok(())
    }

    /// Names the next script `eval_script` runs, for error messages ("external script #2").
    pub fn set_next_script_name(&mut self, name: impl Into<String>) {
        self.next_script_name = Some(name.into());
    }

    /// Initializes the per-execution step budget, with the task's time limit when the
    /// profile has one.
    pub(super) fn begin_step_budget(&self) -> BudgetCounter {
        BudgetCounter::new(LimitKind::ScriptSteps, self.limits.max_script_steps)
            .with_deadline(LimitKind::ScriptTime, self.limits.max_script_task_ms)
    }

    pub(super) fn step_fuel(&mut self, fuel: &mut BudgetCounter) -> Result<(), LumenError> {
        if let Some(profiler) = self.profiler.as_mut() {
            profiler.step(&self.active_origins);
        }
        if let Err(violation) = fuel.step() {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                format!("{violation} {}", self.describe_origin()),
            ));
        }
        Ok(())
    }
}
