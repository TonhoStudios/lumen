//! Warnings about declarations the cascade cannot use.
//!
//! One rule matches thousands of elements and styles are computed again for every frame, so
//! each distinct warning is recorded once per cascade instead of once per element.

use std::cell::RefCell;
use std::collections::HashSet;

use lumen_error::{ErrorTier, Subsystem};

/// Distinct warnings remembered at most; past it, repeats are recorded again.
const MAX_REMEMBERED: usize = 4_096;

thread_local! {
    static RECORDED: RefCell<HashSet<(&'static str, String)>> = RefCell::new(HashSet::new());
}

/// Starts a new cascade: every warning may be recorded once more.
pub(super) fn reset() {
    RECORDED.with(|recorded| recorded.borrow_mut().clear());
}

/// Records that a declaration was ignored, unless this cascade already recorded the same.
pub(super) fn unsupported(code: &'static str, message: impl Into<String>) {
    let message = message.into();
    let first = RECORDED.with(|recorded| {
        let mut recorded = recorded.borrow_mut();
        if recorded.len() >= MAX_REMEMBERED {
            recorded.clear();
        }
        recorded.insert((code, message.clone()))
    });
    if first {
        let _ = lumen_error::record(ErrorTier::Low, Subsystem::Css, code, message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_error::ScopedThreadLogDir;

    #[test]
    fn each_warning_is_recorded_once_per_cascade() {
        let scope = ScopedThreadLogDir::new_temp("css-warnings");
        reset();
        for _ in 0..50 {
            unsupported("CSS_TEST_UNSUPPORTED", "first");
            unsupported("CSS_TEST_UNSUPPORTED", "second");
        }
        reset();
        unsupported("CSS_TEST_UNSUPPORTED", "first");
        let log = std::fs::read_to_string(scope.path().join("low.jsonl")).unwrap();
        assert_eq!(log.matches("\"first\"").count(), 2, "{log}");
        assert_eq!(log.matches("\"second\"").count(), 1, "{log}");
    }
}
