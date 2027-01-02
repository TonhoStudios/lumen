//! Process-wide render diagnostics, including errors from worker threads.
use crate::{ErrorTier, LumenError, Subsystem};
use std::collections::BTreeMap;
use std::sync::Mutex;

const MAX_CAPTURED_ERRORS: usize = 2048;
static ACTIVE: Mutex<Option<Capture>> = Mutex::new(None);

#[derive(Default)]
struct Capture {
    warnings: Vec<LumenError>,
    guarded: BTreeMap<&'static str, u32>,
}

pub(super) fn observe(err: &LumenError) {
    // Only these six codes can enter the count table. Do not retain the
    // messages of low-tier probes or let them crowd out real warnings.
    if err.tier == ErrorTier::Low
        && !(err.subsystem == Subsystem::Script
            && matches!(
                err.code,
                "SCRIPT_TYPE_IN_TRY"
                    | "SCRIPT_REFERENCE_IN_TRY"
                    | "SCRIPT_RANGE_IN_TRY"
                    | "SCRIPT_SYNTAX_IN_TRY"
                    | "JSON_SYNTAX_IN_TRY"
                    | "INVALID_URL_IN_TRY"
            ))
    {
        return;
    }
    let mut guard = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(capture) = guard.as_mut() {
        if err.tier == ErrorTier::Low {
            let count = capture.guarded.entry(err.code).or_default();
            *count = count.saturating_add(1);
        } else if capture.warnings.len() < MAX_CAPTURED_ERRORS {
            capture.warnings.push(err.clone());
        }
    }
}

/// Captures medium and higher errors across the process until finished or dropped.
pub struct ScopedErrorCapture {
    prev: Option<Capture>,
    finished: bool,
}

impl ScopedErrorCapture {
    /// Starts a capture, suspending any enclosing capture.
    #[must_use]
    pub fn start() -> Self {
        let prev = ACTIVE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replace(Capture::default());
        Self {
            prev,
            finished: false,
        }
    }

    fn restore(&mut self) -> Capture {
        self.finished = true;
        let mut guard = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *guard, self.prev.take()).unwrap_or_default()
    }

    /// Stops capturing and returns the collected medium and higher errors.
    #[must_use]
    pub fn finish(mut self) -> Vec<LumenError> {
        self.restore().warnings
    }

    /// Also returns counts of low-tier script diagnostics inside try blocks.
    /// These include feature probes and do not establish why a render was blank.
    #[must_use]
    pub fn finish_with_guarded_counts(mut self) -> (Vec<LumenError>, BTreeMap<&'static str, u32>) {
        let capture = self.restore();
        (capture.warnings, capture.guarded)
    }
}

impl Drop for ScopedErrorCapture {
    fn drop(&mut self) {
        if !self.finished {
            self.restore();
        }
    }
}
