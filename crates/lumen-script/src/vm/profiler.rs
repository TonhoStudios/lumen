//! A sampling profiler of script code, for finding where a slow page spends its steps.
//!
//! With `LUMEN_JS_PROFILE` set to a file path, every [`SAMPLE_EVERY`]th step charges the
//! running function and the function that called it. When the script context is dropped the
//! most charged functions are written to the file, with the script names their byte offsets
//! refer to (see `LUMEN_DUMP_SCRIPTS` to save those scripts). Off unless the variable is set.

use std::collections::HashMap;
use std::fmt::Write as _;

use lumen_error::{record, ErrorTier, Subsystem};

use super::errors::CodeOrigin;

/// Steps between two samples.
const SAMPLE_EVERY: u32 = 1_000;
/// Rows written for each ranking.
const REPORT_ROWS: usize = 60;
/// Distinct (function, caller) pairs kept, so a profile cannot grow without bound.
const MAX_PAIRS: usize = 100_000;

#[derive(Debug)]
pub(super) struct Profiler {
    path: String,
    countdown: u32,
    samples: u64,
    /// Samples of each running function and its caller (`None` at a script's top level).
    pairs: HashMap<(Option<CodeOrigin>, Option<CodeOrigin>), u64>,
    script_names: Vec<String>,
}

impl Profiler {
    /// A profiler writing to the file `LUMEN_JS_PROFILE` names, when it names one.
    pub(super) fn from_env() -> Option<Box<Self>> {
        let path = std::env::var("LUMEN_JS_PROFILE")
            .ok()
            .filter(|p| !p.is_empty())?;
        Some(Box::new(Self::writing_to(path)))
    }

    fn writing_to(path: String) -> Self {
        Self {
            path,
            countdown: SAMPLE_EVERY,
            samples: 0,
            pairs: HashMap::new(),
            script_names: Vec::new(),
        }
    }

    /// Counts one step of the code running in `stack` (innermost last).
    pub(super) fn step(&mut self, stack: &[CodeOrigin]) {
        self.countdown -= 1;
        if self.countdown > 0 {
            return;
        }
        self.countdown = SAMPLE_EVERY;
        self.samples += 1;
        let mut frames = stack.iter().rev().copied();
        let key = (frames.next(), frames.next());
        if self.pairs.len() < MAX_PAIRS || self.pairs.contains_key(&key) {
            *self.pairs.entry(key).or_default() += 1;
        }
    }

    /// Keeps the names of the scripts the samples refer to, for the report.
    pub(super) fn set_script_names(&mut self, names: &[String]) {
        self.script_names = names.to_vec();
    }

    fn describe(&self, origin: Option<CodeOrigin>) -> String {
        origin.map_or_else(
            || "(top level)".to_owned(),
            |origin| {
                let script = self
                    .script_names
                    .get(origin.script as usize)
                    .map_or("the built-in library", String::as_str);
                // The number of the file `LUMEN_DUMP_SCRIPTS` saves the script as.
                format!("{:04} {} @{}", origin.script, script, origin.offset)
            },
        )
    }

    fn report(&self) -> String {
        let total = self.samples.max(1) as f64;
        let mut functions: HashMap<Option<CodeOrigin>, u64> = HashMap::new();
        for ((function, _), count) in &self.pairs {
            *functions.entry(*function).or_default() += count;
        }
        let mut out = format!(
            "{} samples, one every {SAMPLE_EVERY} steps\n\nfunctions:\n",
            self.samples
        );
        let mut ranked: Vec<_> = functions.into_iter().collect();
        ranked.sort_by_key(|&(_, count)| std::cmp::Reverse(count));
        for (function, count) in ranked.into_iter().take(REPORT_ROWS) {
            let share = count as f64 * 100.0 / total;
            let _ = writeln!(out, "{share:6.2}% {count:>9}  {}", self.describe(function));
        }
        out.push_str("\nfunction <- caller:\n");
        let mut pairs: Vec<_> = self.pairs.iter().collect();
        pairs.sort_by(|a, b| b.1.cmp(a.1));
        for ((function, caller), count) in pairs.into_iter().take(REPORT_ROWS) {
            let share = *count as f64 * 100.0 / total;
            let _ = writeln!(
                out,
                "{share:6.2}% {count:>9}  {}  <-  {}",
                self.describe(*function),
                self.describe(*caller)
            );
        }
        out
    }
}

/// A copy of a context profiles nothing: only the original writes the report.
impl Clone for Profiler {
    fn clone(&self) -> Self {
        Self::writing_to(String::new())
    }
}

impl Drop for Profiler {
    fn drop(&mut self) {
        if self.samples == 0 || self.path.is_empty() {
            return;
        }
        if let Err(err) = std::fs::write(&self.path, self.report()) {
            let _logged = record(
                ErrorTier::Low,
                Subsystem::Script,
                "SCRIPT_PROFILE_WRITE_FAILED",
                format!("could not write the script profile: {err}"),
            );
        }
    }
}
