//! The part of the web platform written in JavaScript (`src/prelude/`).
//!
//! The files are compiled into the crate, parsed once per process, and run in each context
//! before its first script. They use only what any page script could use, and a page may
//! replace what they define. What they cost is not charged to the page's limits.

use super::*;
use crate::ast::Program;
use std::sync::atomic::Ordering;
use std::sync::OnceLock;

const SOURCES: [(&str, &str); 8] = [
    ("language.js", include_str!("../prelude/language.js")),
    ("web.js", include_str!("../prelude/web.js")),
    ("dom.js", include_str!("../prelude/dom.js")),
    ("transfer.js", include_str!("../prelude/transfer.js")),
    (
        "intersection.js",
        include_str!("../prelude/intersection.js"),
    ),
    ("traversal.js", include_str!("../prelude/traversal.js")),
    ("documents.js", include_str!("../prelude/documents.js")),
    ("conformance.js", include_str!("../prelude/conformance.js")),
];

/// The script number of prelude functions; page scripts are numbered from zero.
pub(super) const PRELUDE_SCRIPT: u32 = u32::MAX;

type Parsed = Vec<(&'static str, Result<Program, String>)>;

fn programs() -> &'static Parsed {
    static PROGRAMS: OnceLock<Parsed> = OnceLock::new();
    PROGRAMS.get_or_init(|| {
        let limits = ResourceLimits::default();
        SOURCES
            .iter()
            .map(|(name, source)| {
                let program = tokenize(source, &limits)
                    .and_then(|tokens| parse_program(&tokens, &limits))
                    .map_err(|mut err| {
                        enrich_error_line_col(&mut err.message, source);
                        err.message
                    });
                (*name, program)
            })
            .collect()
    })
}

impl ScriptContext {
    /// Runs the prelude if this context has not run it yet.
    pub(super) fn load_prelude(&mut self, doc: &mut Document) {
        if std::mem::replace(&mut self.prelude_loaded, true) {
            return;
        }
        let limits = std::mem::take(&mut self.limits);
        let heap = self.heap_bytes_used;
        // The same code holds the same amount in every context, so one measurement does.
        static HELD: OnceLock<usize> = OnceLock::new();
        let before = HELD.get().is_none().then(|| self.reachable_bytes(doc));
        let script = std::mem::replace(&mut self.current_script, PRELUDE_SCRIPT);
        if let Err(err) = self
            .share_global_objects()
            .and_then(|()| self.offer_library())
        {
            let _logged = record(ErrorTier::High, Subsystem::Script, err.code, err.message);
        }
        for (name, program) in programs() {
            let outcome = match program {
                Ok(program) => self.run_prelude_program(doc, program),
                Err(message) => Err(message.clone()),
            };
            if let Err(message) = outcome {
                let _logged = record(
                    ErrorTier::High,
                    Subsystem::Script,
                    "SCRIPT_PRELUDE_FAILED",
                    format!("built-in {name} stopped: {message}"),
                );
            }
        }
        self.keep_library();
        self.note_built_in_globals();
        self.current_script = script;
        self.prelude_bytes = *HELD.get_or_init(|| {
            self.reachable_bytes(doc)
                .saturating_sub(before.unwrap_or_default())
        });
        self.heap_released.swap(0, Ordering::Relaxed);
        self.heap_bytes_used = heap;
        self.limits = limits;
    }

    /// Gives built-in objects without a kind of their own (`navigator`, `Intl`, `crypto`,
    /// `CSS`) an identity, so what scripts add to them stays.
    fn share_global_objects(&mut self) -> Result<(), LumenError> {
        let Some(global) = self.scopes.first().cloned() else {
            return Ok(());
        };
        for name in ["navigator", "Intl", "crypto", "CSS"] {
            let Some(ScriptValue::Object(pairs)) = global.get(name) else {
                continue;
            };
            if host_object_tag(&pairs).is_none() {
                let shared = self.alloc_plain_object(pairs.into_vec())?;
                global.insert(name.to_owned().into(), shared);
            }
        }
        Ok(())
    }

    fn run_prelude_program(&mut self, doc: &mut Document, program: &Program) -> Result<(), String> {
        let mut fuel = BudgetCounter::new(LimitKind::ScriptSteps, self.limits.max_script_steps);
        let mut outcome = Ok(());
        for stmt in &program.statements {
            match self.exec_stmt(doc, stmt, &mut fuel, 0, None, false) {
                Ok((ControlFlow::Throw(value), _)) => {
                    outcome = Err(uncaught_throw_error(self, &value).message);
                    break;
                }
                Err(err) => {
                    outcome = Err(err.message);
                    break;
                }
                Ok(_) => {}
            }
        }
        outcome
    }
}

#[cfg(test)]
mod tests {
    use crate::{ScriptContext, ScriptValue};
    use lumen_dom::Document;
    use lumen_error::ScopedThreadLogDir;
    use lumen_limits::ResourceLimits;

    #[test]
    fn every_prelude_file_runs_to_its_end() {
        let logs = ScopedThreadLogDir::new_temp("prelude");
        let limits = ResourceLimits::default();
        let mut doc = Document::new(limits);
        let mut ctx = ScriptContext::new(limits);
        ctx.eval_script(&mut doc, "1").unwrap();
        let high = std::fs::read_to_string(logs.path().join("high.jsonl")).unwrap_or_default();
        assert_eq!(high, "");
    }

    #[test]
    fn prelude_functions_look_native_and_cost_the_page_nothing() {
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let mut ctx = ScriptContext::new(limits);
        let value = ctx
            .eval_script(&mut doc, "Document.prototype.getElementsByName.toString()")
            .unwrap();
        assert_eq!(
            value,
            ScriptValue::String("function getElementsByName() { [native code] }".into())
        );
        assert!(ctx.heap_bytes_used < 4096, "{}", ctx.heap_bytes_used);
    }
}
