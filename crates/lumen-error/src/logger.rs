#![forbid(unsafe_code)]

//! Four-tier JSONL error log persistence and panic hook support.

use std::cell::RefCell;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::panic::{self, PanicHookInfo};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, Once};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{sanitize_message, ErrorTier, LumenError, Subsystem};

static GLOBAL_LOG_DIR_OVERRIDE: Mutex<Option<PathBuf>> = Mutex::new(None);
static LOG_WRITE_LOCK: Mutex<()> = Mutex::new(());
static SANDBOX_LOG_SINK_ENABLED: AtomicBool = AtomicBool::new(true);
static PANIC_HOOK_ONCE: Once = Once::new();
static TEMP_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

/// Controls whether diagnostics passed to [`report_error`] / [`record`] are written directly to disk.
///
/// Sandboxed content workers disable this sink and forward sanitized errors over IPC to the host.
pub fn set_sandbox_log_sink_enabled(enabled: bool) {
    SANDBOX_LOG_SINK_ENABLED.store(enabled, Ordering::SeqCst);
}

/// Returns whether direct error log file persistence is enabled for the current process.
#[must_use]
pub fn is_sandbox_log_sink_enabled() -> bool {
    SANDBOX_LOG_SINK_ENABLED.load(Ordering::SeqCst)
}

const MAX_CAPTURED_ERRORS: usize = 2048;
static GLOBAL_ERROR_CAPTURE: Mutex<Option<Vec<LumenError>>> = Mutex::new(None);

thread_local! {
    static THREAD_LOG_DIR_OVERRIDE: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

/// Captures `medium` and higher [`LumenError`]s passed to [`report_error`] across all threads
/// in the process (including render worker threads) until [`Self::finish`] (or drop).
pub struct ScopedErrorCapture {
    prev: Option<Vec<LumenError>>,
    finished: bool,
}

impl ScopedErrorCapture {
    /// Starts capturing `medium`+ errors across the process.
    #[must_use]
    pub fn start() -> Self {
        let prev = GLOBAL_ERROR_CAPTURE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replace(Vec::new());
        Self {
            prev,
            finished: false,
        }
    }

    /// Stops capturing and returns the collected `medium`+ errors.
    #[must_use]
    pub fn finish(mut self) -> Vec<LumenError> {
        self.finished = true;
        let prev = self.prev.take();
        let mut guard = GLOBAL_ERROR_CAPTURE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *guard, prev).unwrap_or_default()
    }
}

impl Drop for ScopedErrorCapture {
    fn drop(&mut self) {
        if !self.finished {
            let prev = self.prev.take();
            let mut guard = GLOBAL_ERROR_CAPTURE
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *guard = prev;
        }
    }
}

/// A single structured log record written to `<tier>.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorLogEntry {
    pub timestamp_ms: u128,
    pub tier: ErrorTier,
    pub subsystem: Subsystem,
    pub code: String,
    pub message: String,
}

impl ErrorLogEntry {
    /// Serializes this entry as a single compact JSON object line (without trailing newline).
    #[must_use]
    pub fn to_json_line(&self) -> String {
        let sanitized_msg = sanitize_message(&self.message);
        format!(
            "{{\"timestamp_ms\":{},\"tier\":\"{}\",\"subsystem\":\"{}\",\"code\":\"{}\",\"message\":\"{}\"}}",
            self.timestamp_ms,
            self.tier.as_str(),
            self.subsystem.as_str(),
            escape_json(&self.code),
            escape_json(&sanitized_msg)
        )
    }
}

/// Persists four-tier error logs into `<dir>/{critical,high,medium,low}.jsonl`.
#[derive(Debug, Clone)]
pub struct ErrorLogger {
    dir: PathBuf,
}

impl ErrorLogger {
    /// Creates a logger pointing to an explicit directory.
    #[must_use]
    pub fn with_dir(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// Creates a logger pointing to the currently resolved error log directory.
    #[must_use]
    pub fn current() -> Self {
        Self::with_dir(resolve_active_log_dir())
    }

    /// Returns the target directory used by this logger.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Persists a [`LumenError`] into the JSONL file corresponding to its [`ErrorTier`].
    pub fn write_error(&self, err: &LumenError) -> std::io::Result<()> {
        let entry = ErrorLogEntry {
            timestamp_ms: current_timestamp_ms(),
            tier: err.tier,
            subsystem: err.subsystem,
            code: err.code.to_string(),
            message: err.message.clone(),
        };
        let mut line = entry.to_json_line();
        line.push('\n');

        let _guard = LOG_WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let file_path = self.dir.join(err.tier.file_name());
        let open = || {
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(&file_path)
        };
        // The directory usually exists: make it only when opening finds it missing, instead
        // of asking the file system on every record.
        let mut file = match open() {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir_all(&self.dir)?;
                open()?
            }
            other => other?,
        };
        file.write_all(line.as_bytes())?;
        Ok(())
    }
}

/// RAII guard redirecting thread-local error logs to an isolated temporary directory
/// and cleaning it up automatically when dropped.
pub struct ScopedThreadLogDir {
    path: PathBuf,
    prev: Option<PathBuf>,
}

impl ScopedThreadLogDir {
    /// Creates a unique isolated temporary directory for the current thread's error logs.
    #[must_use]
    pub fn new_temp(prefix: &str) -> Self {
        let seq = TEMP_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = env::temp_dir().join(format!("lumen_{prefix}_{pid}_{seq}"));
        let _ = fs::create_dir_all(&path);
        let prev = set_thread_log_dir_override(Some(path.clone()));
        Self { path, prev }
    }

    /// Returns the path of the temporary log directory.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ScopedThreadLogDir {
    fn drop(&mut self) {
        let prev = self.prev.take();
        set_thread_log_dir_override(prev);
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Overrides the process-wide error log directory (useful for harnesses or CLI flags).
pub fn set_log_dir_override(dir: Option<PathBuf>) {
    let mut guard = GLOBAL_LOG_DIR_OVERRIDE
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    *guard = dir;
}

/// Returns the thread-local error log directory override, so work moved to another thread
/// can keep writing to the same place.
#[must_use]
pub fn thread_log_dir_override() -> Option<PathBuf> {
    THREAD_LOG_DIR_OVERRIDE.with(|cell| cell.borrow().clone())
}

/// Overrides the thread-local error log directory, returning the previous override.
pub fn set_thread_log_dir_override(dir: Option<PathBuf>) -> Option<PathBuf> {
    THREAD_LOG_DIR_OVERRIDE.with(|cell| cell.replace(dir))
}

/// Returns the default OS-appropriate error log directory:
/// `<app_config_dir>/logs/errors`.
#[must_use]
pub fn default_log_dir() -> PathBuf {
    if let Some(env_dir) = env::var_os("LUMEN_LOG_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(env_dir);
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            return PathBuf::from(appdata)
                .join("Lumen")
                .join("logs")
                .join("errors");
        }
        if let Some(profile) = env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return PathBuf::from(profile)
                .join("AppData")
                .join("Roaming")
                .join("Lumen")
                .join("logs")
                .join("errors");
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        if let Some(xdg) = env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(xdg).join("lumen").join("logs").join("errors");
        }
        if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home)
                .join(".config")
                .join("lumen")
                .join("logs")
                .join("errors");
        }
    }

    env::temp_dir().join("lumen").join("logs").join("errors")
}

fn resolve_active_log_dir() -> PathBuf {
    if let Some(thread_dir) = THREAD_LOG_DIR_OVERRIDE.with(|cell| cell.borrow().clone()) {
        return thread_dir;
    }
    if let Some(global_dir) = GLOBAL_LOG_DIR_OVERRIDE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    {
        return global_dir;
    }
    default_log_dir()
}

/// Persists an existing [`LumenError`] through the active logger without panicking on I/O errors.
pub fn report_error(err: &LumenError) {
    if matches!(
        err.tier,
        ErrorTier::Critical | ErrorTier::High | ErrorTier::Medium
    ) {
        if let Ok(mut guard) = GLOBAL_ERROR_CAPTURE.lock() {
            if let Some(buf) = guard.as_mut() {
                if buf.len() < MAX_CAPTURED_ERRORS {
                    buf.push(err.clone());
                }
            }
        }
    }
    if !is_sandbox_log_sink_enabled() {
        return;
    }
    let _ = ErrorLogger::current().write_error(err);
}

/// Constructs a sanitized [`LumenError`], persists it to `<tier>.jsonl`, and returns it.
#[must_use]
pub fn record(
    tier: ErrorTier,
    subsystem: Subsystem,
    code: &'static str,
    raw_message: impl AsRef<str>,
) -> LumenError {
    let err = LumenError::new(tier, subsystem, code, raw_message);
    report_error(&err);
    err
}

/// Installs a global panic hook that persists unhandled panics to `critical.jsonl`.
pub fn install_panic_hook() {
    PANIC_HOOK_ONCE.call_once(|| {
        let prev = panic::take_hook();
        panic::set_hook(Box::new(move |info: &PanicHookInfo<'_>| {
            let location = info
                .location()
                .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()))
                .unwrap_or_else(|| "unknown".to_string());
            let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = info.payload().downcast_ref::<String>() {
                s.clone()
            } else {
                "non-string panic payload".to_string()
            };
            let _ = record(
                ErrorTier::Critical,
                Subsystem::Engine,
                "UNHANDLED_PANIC",
                format!("unhandled panic at {location}: {payload}"),
            );
            prev(info);
        }));
    });
}

fn current_timestamp_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}

fn escape_json(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    static SINK_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn writes_four_separate_jsonl_tier_files_in_isolated_temp_dir() {
        let _sync = SINK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let scope = ScopedThreadLogDir::new_temp("four_tiers");

        let _ = record(
            ErrorTier::Critical,
            Subsystem::Ipc,
            "IPC_INIT_FAIL",
            "critical failure with Bearer tok_secret_abc",
        );
        let _ = record(
            ErrorTier::High,
            Subsystem::Ipc,
            "BAD_FRAME",
            "high failure frame exceeds budget",
        );
        let _ = record(
            ErrorTier::Medium,
            Subsystem::Html,
            "DOM_TRUNCATED",
            "medium failure node limit reached",
        );
        let _ = record(
            ErrorTier::Low,
            Subsystem::Css,
            "UNKNOWN_PROPERTY",
            "low failure unknown css prop",
        );

        for tier in ErrorTier::ALL {
            let file = scope.path().join(tier.file_name());
            assert!(file.exists(), "missing file for tier {tier}");
            let content = fs::read_to_string(&file).expect("read log file");
            assert!(content.contains(tier.as_str()));
            assert!(content.ends_with('\n'));
            assert!(content.starts_with('{'));
            assert!(content.trim_end().ends_with('}'));
        }

        let critical_content =
            fs::read_to_string(scope.path().join("critical.jsonl")).expect("read critical log");
        assert!(!critical_content.contains("tok_secret_abc"));
        assert!(critical_content.contains("[REDACTED]"));
    }

    #[test]
    fn logger_makes_its_directory_when_it_is_missing() {
        let _sync = SINK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let scope = ScopedThreadLogDir::new_temp("missing_dir");
        let dir = scope.path().join("nested").join("errors");
        let logger = ErrorLogger::with_dir(&dir);
        let err = LumenError::new(ErrorTier::Low, Subsystem::Cli, "TEST", "first");
        logger.write_error(&err).unwrap();
        // Removed while the process runs: the next record makes it again.
        fs::remove_dir_all(&dir).unwrap();
        logger.write_error(&err).unwrap();
        let log = fs::read_to_string(dir.join("low.jsonl")).unwrap();
        assert_eq!(log.lines().count(), 1);
    }

    #[test]
    fn scoped_thread_log_dir_cleans_up_on_drop() {
        let _sync = SINK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let captured_path = {
            let scope = ScopedThreadLogDir::new_temp("cleanup");
            let p = scope.path().to_path_buf();
            let _ = record(ErrorTier::Low, Subsystem::Cli, "TEST", "temp check");
            assert!(p.join("low.jsonl").exists());
            p
        };
        assert!(!captured_path.exists());
    }

    #[test]
    fn sandbox_log_sink_disable_suppresses_disk_writes_and_reenables_cleanly() {
        let _sync = SINK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let scope = ScopedThreadLogDir::new_temp("sandbox_sink");

        set_sandbox_log_sink_enabled(false);
        assert!(!is_sandbox_log_sink_enabled());
        let suppressed = record(
            ErrorTier::High,
            Subsystem::Engine,
            "SANDBOX_FS_BLOCKED",
            "blocked access with Bearer secret_val_999",
        );
        assert_eq!(suppressed.code, "SANDBOX_FS_BLOCKED");
        assert!(!suppressed.message.contains("secret_val_999"));
        assert!(suppressed.message.contains("[REDACTED]"));
        assert!(!scope.path().join("high.jsonl").exists());

        set_sandbox_log_sink_enabled(true);
        assert!(is_sandbox_log_sink_enabled());
        let _ = record(
            ErrorTier::High,
            Subsystem::Engine,
            "SINK_RESTORED",
            "host log persistence restored",
        );
        let content = fs::read_to_string(scope.path().join("high.jsonl")).expect("read high log");
        assert!(content.contains("SINK_RESTORED"));
        assert!(!content.contains("SANDBOX_FS_BLOCKED"));
    }

    #[test]
    fn json_escaping_handles_quotes_and_backslashes() {
        let entry = ErrorLogEntry {
            timestamp_ms: 42,
            tier: ErrorTier::Medium,
            subsystem: Subsystem::Font,
            code: "TTF_ERR".to_string(),
            message: r#"bad "table" in C:\fonts\bad.ttf"#.to_string(),
        };
        let line = entry.to_json_line();
        assert!(line.contains(r#"\"table\""#));
        assert!(line.contains(r#"C:\\fonts\\bad.ttf"#));
    }

    #[test]
    fn scoped_error_capture_collects_medium_and_higher_across_threads() {
        let _sync = SINK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _log_scope = ScopedThreadLogDir::new_temp("scoped_error_capture");
        let capture = ScopedErrorCapture::start();
        let _ = record(ErrorTier::Low, Subsystem::Css, "LOW_IGNORED", "low detail");
        let _ = record(
            ErrorTier::Medium,
            Subsystem::Script,
            "CONSOLE_ERROR",
            "main thread error",
        );
        std::thread::spawn(|| {
            let _ = record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_UNHANDLED_REJECTION",
                "worker thread rejection",
            );
        })
        .join()
        .expect("worker join");
        let captured = capture.finish();
        assert!(
            !captured.iter().any(|e| e.code == "LOW_IGNORED"),
            "low tier errors must not be captured: {captured:?}"
        );
        assert!(
            captured.iter().any(|e| e.code == "CONSOLE_ERROR"),
            "{captured:?}"
        );
        assert!(
            captured
                .iter()
                .any(|e| e.code == "SCRIPT_UNHANDLED_REJECTION"),
            "{captured:?}"
        );
    }
}
