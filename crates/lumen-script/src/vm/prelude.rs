//! The part of the web platform written in JavaScript (`src/prelude/`).
//!
//! The files are compiled into the crate, parsed once per process, and run in each context
//! before its first script. They use only what any page script could use, and a page may
//! replace what they define. What they cost is not charged to the page's limits.

use super::*;
use crate::ast::Program;
use std::sync::atomic::Ordering;
use std::sync::OnceLock;

const SOURCES: [(&str, &str); 3] = [
    ("language.js", include_str!("../prelude/language.js")),
    ("web.js", include_str!("../prelude/web.js")),
    ("dom.js", include_str!("../prelude/dom.js")),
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
        let script = std::mem::replace(&mut self.current_script, PRELUDE_SCRIPT);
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
        self.current_script = script;
        self.heap_released.swap(0, Ordering::Relaxed);
        self.heap_bytes_used = heap;
        self.limits = limits;
    }

    fn run_prelude_program(&mut self, doc: &mut Document, program: &Program) -> Result<(), String> {
        let mut fuel = BudgetCounter::new(LimitKind::ScriptSteps, self.limits.max_script_steps);
        for stmt in &program.statements {
            match self.exec_stmt(doc, stmt, &mut fuel, 0, None, false) {
                Ok((ControlFlow::Throw(value), _)) => {
                    return Err(uncaught_throw_error(self, &value).message);
                }
                Err(err) => return Err(err.message),
                Ok(_) => {}
            }
        }
        Ok(())
    }
}
