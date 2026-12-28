#![forbid(unsafe_code)]

//! Four-tier error model, message sanitization, and JSONL persistence for Lumen.

mod logger;
mod sanitize;

use std::error::Error;
use std::fmt;

use lumen_limits::LimitViolation;

pub use logger::{
    default_log_dir, install_panic_hook, is_sandbox_log_sink_enabled, record, report_error,
    set_log_dir_override, set_sandbox_log_sink_enabled, set_thread_log_dir_override,
    thread_log_dir_override, ErrorLogEntry, ErrorLogger, ScopedErrorCapture, ScopedThreadLogDir,
};
pub use sanitize::sanitize_message;

/// Four severity tiers required across the Lumen runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ErrorTier {
    /// Process crashes, unhandled panics, sandbox/IPC/GPU initialization failures.
    Critical,
    /// Core pipeline failures (corrupted IPC frames, security policy, critical limits).
    High,
    /// Subsystem degradation where execution continues safely.
    Medium,
    /// Minor feature failures, ignored unknown CSS properties, non-critical metadata issues.
    Low,
}

impl ErrorTier {
    /// Returns all four severity tiers from highest to lowest.
    pub const ALL: [Self; 4] = [Self::Critical, Self::High, Self::Medium, Self::Low];

    /// Returns the lowercase JSONL identifier for this severity tier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Critical => "critical",
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
        }
    }

    /// Returns the dedicated `.jsonl` file name for this tier.
    #[must_use]
    pub const fn file_name(self) -> &'static str {
        match self {
            Self::Critical => "critical.jsonl",
            Self::High => "high.jsonl",
            Self::Medium => "medium.jsonl",
            Self::Low => "low.jsonl",
        }
    }
}

impl fmt::Display for ErrorTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Logical engine subsystem that emitted an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Subsystem {
    Limits,
    Dom,
    Html,
    Css,
    Font,
    Layout,
    Display,
    RasterCpu,
    Ipc,
    Image,
    /// Shared decompressors (DEFLATE, Zlib, Brotli).
    Compress,
    Window,
    Net,
    Script,
    Engine,
    Cli,
}

impl Subsystem {
    /// Returns the canonical lowercase identifier for the subsystem.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Limits => "limits",
            Self::Dom => "dom",
            Self::Html => "html",
            Self::Css => "css",
            Self::Font => "font",
            Self::Layout => "layout",
            Self::Display => "display",
            Self::RasterCpu => "raster_cpu",
            Self::Ipc => "ipc",
            Self::Image => "image",
            Self::Compress => "compress",
            Self::Window => "window",
            Self::Net => "net",
            Self::Script => "script",
            Self::Engine => "engine",
            Self::Cli => "cli",
        }
    }
}

impl fmt::Display for Subsystem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structured, pre-sanitized error used across all Lumen crates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LumenError {
    pub tier: ErrorTier,
    pub subsystem: Subsystem,
    pub code: &'static str,
    pub message: String,
}

impl LumenError {
    /// Constructs a new error and sanitizes `raw_message` immediately.
    #[must_use]
    pub fn new(
        tier: ErrorTier,
        subsystem: Subsystem,
        code: &'static str,
        raw_message: impl AsRef<str>,
    ) -> Self {
        Self {
            tier,
            subsystem,
            code,
            message: sanitize_message(raw_message.as_ref()),
        }
    }

    /// Returns a copy whose message ends with `context` (for example the resource that
    /// failed), sanitized again. The message is shortened first so the context survives.
    #[must_use]
    pub fn with_context(&self, context: impl AsRef<str>) -> Self {
        let mut end = self.message.len().min(280);
        while !self.message.is_char_boundary(end) {
            end -= 1;
        }
        let message = format!("{} ({})", &self.message[..end], context.as_ref());
        Self::new(self.tier, self.subsystem, self.code, message)
    }

    /// Builds an error from a [`LimitViolation`] at the specified severity tier.
    #[must_use]
    pub fn from_limit(tier: ErrorTier, subsystem: Subsystem, violation: LimitViolation) -> Self {
        Self::new(
            tier,
            subsystem,
            violation.kind.as_str(),
            violation.to_string(),
        )
    }
}

impl fmt::Display for LumenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[{}][{}:{}] {}",
            self.tier, self.subsystem, self.code, self.message
        )
    }
}

impl Error for LumenError {}

impl From<LimitViolation> for LumenError {
    fn from(violation: LimitViolation) -> Self {
        Self::from_limit(ErrorTier::Medium, Subsystem::Limits, violation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_limits::{check_limit, LimitKind};

    #[test]
    fn error_tiers_map_to_expected_jsonl_files() {
        assert_eq!(ErrorTier::Critical.file_name(), "critical.jsonl");
        assert_eq!(ErrorTier::High.file_name(), "high.jsonl");
        assert_eq!(ErrorTier::Medium.file_name(), "medium.jsonl");
        assert_eq!(ErrorTier::Low.file_name(), "low.jsonl");
    }

    #[test]
    fn lumen_error_sanitizes_message_on_creation() {
        let err = LumenError::new(
            ErrorTier::High,
            Subsystem::Ipc,
            "AUTH_LEAK_GUARD",
            "Authorization: Bearer super_secret_token_123456 failed",
        );
        assert!(!err.message.contains("super_secret_token_123456"));
        assert!(err.message.contains("[REDACTED]"));
    }

    #[test]
    fn from_limit_violation_preserves_code_and_details() {
        let violation = check_limit(LimitKind::DomNodes, 10_001, 10_000).unwrap_err();
        let err: LumenError = violation.into();
        assert_eq!(err.tier, ErrorTier::Medium);
        assert_eq!(err.subsystem, Subsystem::Limits);
        assert_eq!(err.code, "DOM_NODES");
        assert!(err.message.contains("10001"));
    }
}
