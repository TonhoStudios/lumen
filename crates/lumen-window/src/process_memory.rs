#![forbid(unsafe_code)]

//! A memory limit that the operating system holds a child process to: the content process,
//! which runs untrusted pages, must not take more memory than its budget, whatever its own
//! code does.
//!
//! - **Windows:** the child goes into a job object that caps its committed memory. An
//!   allocation past the cap fails inside the child, which ends it, and the job tells the host
//!   why. Closing the limit (or the host ending) kills the child. The host holds the job's
//!   handles; the child never sees them and cannot lift its limit.
//! - **Linux:** the host reads the child's resident memory from `/proc/<pid>/status` each
//!   time it checks the limit (the sandbox supervisor checks every few milliseconds while it
//!   waits for the child), and the supervisor kills a child that went over it.
//!
//! Other systems cannot hold a child to a limit, so applying one fails closed.

use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};

use lumen_error::{record, ErrorTier, LumenError, Subsystem};
/// How long the host waits for the system to report that a child exited (Windows).
#[cfg(target_os = "windows")]
const EXIT_REPORT_WAIT_MS: u32 = 5_000;

/// A memory limit the operating system holds one child process to.
pub struct ChildMemoryLimit {
    limit_bytes: u64,
    /// Set once the child is seen going over the limit; it stays set.
    reached: AtomicBool,
    #[cfg(target_os = "windows")]
    job: crate::win32::MemoryJob,
    #[cfg(target_os = "linux")]
    status_path: std::path::PathBuf,
}

impl ChildMemoryLimit {
    /// Holds `child` to `limit_bytes` of memory. Fails, with a critical log record, when the
    /// system cannot: the caller must then not give the child any content.
    pub fn apply(child: &Child, limit_bytes: u64) -> Result<Self, LumenError> {
        Self::apply_on_system(child, limit_bytes)
    }

    #[cfg(target_os = "windows")]
    fn apply_on_system(child: &Child, limit_bytes: u64) -> Result<Self, LumenError> {
        use std::os::windows::io::AsRawHandle;
        let job = crate::win32::MemoryJob::limit(
            child.as_raw_handle(),
            usize::try_from(limit_bytes).unwrap_or(usize::MAX),
        )?;
        Ok(Self {
            limit_bytes,
            reached: AtomicBool::new(false),
            job,
        })
    }

    #[cfg(target_os = "linux")]
    fn apply_on_system(child: &Child, limit_bytes: u64) -> Result<Self, LumenError> {
        let status_path = std::path::PathBuf::from(format!("/proc/{}/status", child.id()));
        let readable = std::fs::read_to_string(&status_path)
            .ok()
            .as_deref()
            .and_then(|status| status_kib_field(status, "VmRSS:"))
            .is_some();
        if !readable {
            return Err(unsupported(
                "the memory of the child process cannot be read",
            ));
        }
        Ok(Self {
            limit_bytes,
            reached: AtomicBool::new(false),
            status_path,
        })
    }

    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    fn apply_on_system(_child: &Child, _limit_bytes: u64) -> Result<Self, LumenError> {
        Err(unsupported("this system has no supported way to limit it"))
    }

    /// The limit, in bytes.
    #[must_use]
    pub const fn limit_bytes(&self) -> u64 {
        self.limit_bytes
    }

    /// Whether the child has gone over its limit. Once it has, this stays `true`.
    pub fn limit_reached(&self) -> bool {
        if self.reached.load(Ordering::Relaxed) {
            return true;
        }
        let now = self.went_over();
        if now {
            self.reached.store(true, Ordering::Relaxed);
        }
        now
    }

    /// For a child that has exited: whether it went over its limit, waiting (on Windows) for
    /// the system's report of the exit so that a limit reported late still counts.
    pub fn limit_reached_at_exit(&self) -> bool {
        if self.reached.load(Ordering::Relaxed) {
            return true;
        }
        let now = self.went_over_at_exit();
        if now {
            self.reached.store(true, Ordering::Relaxed);
        }
        now
    }

    #[cfg(target_os = "windows")]
    fn went_over_at_exit(&self) -> bool {
        self.job.limit_hit_before_exit(EXIT_REPORT_WAIT_MS)
    }

    #[cfg(not(target_os = "windows"))]
    fn went_over_at_exit(&self) -> bool {
        self.went_over()
    }

    #[cfg(target_os = "windows")]
    fn went_over(&self) -> bool {
        self.job.limit_hit()
    }

    #[cfg(target_os = "linux")]
    fn went_over(&self) -> bool {
        // A child that has already exited has no status left to read.
        self.read_status_kib("VmRSS:")
            .and_then(|kib| kib.checked_mul(1024))
            .is_some_and(|bytes| bytes > self.limit_bytes)
    }

    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    fn went_over(&self) -> bool {
        false
    }

    /// The most memory the child has used so far, in bytes: committed memory on Windows,
    /// resident memory on Linux. `None` once the system no longer reports it.
    #[must_use]
    pub fn peak_bytes(&self) -> Option<u64> {
        self.peak_on_system()
    }

    #[cfg(target_os = "windows")]
    fn peak_on_system(&self) -> Option<u64> {
        self.job.peak_bytes()
    }

    #[cfg(target_os = "linux")]
    fn peak_on_system(&self) -> Option<u64> {
        self.read_status_kib("VmHWM:")
            .and_then(|kib| kib.checked_mul(1024))
    }

    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    fn peak_on_system(&self) -> Option<u64> {
        None
    }

    #[cfg(target_os = "linux")]
    fn read_status_kib(&self, field: &str) -> Option<u64> {
        std::fs::read_to_string(&self.status_path)
            .ok()
            .as_deref()
            .and_then(|status| status_kib_field(status, field))
    }
}

impl std::fmt::Debug for ChildMemoryLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChildMemoryLimit")
            .field("limit_bytes", &self.limit_bytes)
            .field("reached", &self.reached.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

#[cfg_attr(target_os = "windows", allow(dead_code))]
fn unsupported(reason: &str) -> LumenError {
    record(
        ErrorTier::Critical,
        Subsystem::Window,
        "PROCESS_MEMORY_LIMIT_FAILED",
        format!("could not limit the memory of the content process: {reason}"),
    )
}

/// A `kB` field (such as `VmRSS:`) of a `/proc/<pid>/status` listing, in KiB.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn status_kib_field(status: &str, field: &str) -> Option<u64> {
    let line = status.lines().find_map(|line| line.strip_prefix(field))?;
    let mut parts = line.split_whitespace();
    let amount = parts.next()?.parse().ok()?;
    (parts.next() == Some("kB")).then_some(amount)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read as _;
    use std::time::Duration;

    /// Set in a child copy of this test binary: how many MiB `memory_hog` allocates.
    const HOG_ENV: &str = "LUMEN_TEST_MEMORY_HOG_MIB";

    /// Not a test of its own: a child copy of this binary runs it to use memory on request.
    /// It waits for one byte on standard input, so the limit is in place first, then touches
    /// the given number of MiB one at a time and prints `done` if it got them all.
    #[test]
    fn memory_hog() {
        let Some(mib) = std::env::var_os(HOG_ENV) else {
            return;
        };
        let mib: usize = mib.to_str().and_then(|v| v.parse().ok()).unwrap_or(0);
        let mut go = [0u8; 1];
        let _ = std::io::stdin().read_exact(&mut go);
        let mut kept: Vec<Vec<u8>> = Vec::new();
        for step in 0..mib {
            // Every page is written, so it is committed and resident.
            kept.push(vec![u8::try_from(step % 251).unwrap_or(1) | 1; 1024 * 1024]);
            std::thread::sleep(Duration::from_millis(1));
        }
        println!("done {}", kept.len());
        // Stay alive (and holding the memory) until the parent closes standard input.
        let _ = std::io::stdin().read(&mut go);
    }

    /// Starts a child copy of this binary that allocates `mib` MiB once allowed to, under a
    /// limit of `limit_mib` MiB, and watches it for up to ten seconds. Returns whether the
    /// limit was reached, whether the child finished its allocations, its peak memory while
    /// it was still running, and the limit.
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    fn run_hog(mib: usize, limit_mib: u64) -> (bool, bool, Option<u64>, ChildMemoryLimit) {
        use std::io::Write as _;
        use std::process::{Command, Stdio};
        use std::time::Instant;

        let exe = std::env::current_exe().expect("test binary path");
        let mut child = Command::new(exe)
            .args([
                "--exact",
                "process_memory::tests::memory_hog",
                "--nocapture",
            ])
            .env(HOG_ENV, mib.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("start the memory hog");
        let limit = ChildMemoryLimit::apply(&child, limit_mib * 1024 * 1024).expect("limit");
        let mut stdin = child.stdin.take().expect("stdin");
        stdin.write_all(b"g").expect("let the hog start");
        let mut stdout = child.stdout.take().expect("stdout");
        let reader = std::thread::spawn(move || {
            let mut text = String::new();
            let mut byte = [0u8; 1];
            while !text.contains("done") && stdout.read(&mut byte).is_ok_and(|n| n == 1) {
                text.push(char::from(byte[0]));
            }
            text.contains("done")
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut reached = false;
        while Instant::now() < deadline && !reader.is_finished() {
            if limit.limit_reached() {
                reached = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        reached |= limit.limit_reached();
        let peak = limit.peak_bytes();
        let _ = child.kill();
        drop(stdin);
        let _ = child.wait();
        let finished = reader.join().unwrap_or(false);
        (reached, finished, peak, limit)
    }

    #[test]
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    fn a_child_that_goes_over_its_limit_is_caught() {
        let (reached, finished, _peak, limit) = run_hog(400, 96);
        assert!(reached, "the limit was not reported");
        assert!(!finished, "the child got all of its memory past the limit");
        assert_eq!(limit.limit_bytes(), 96 * 1024 * 1024);
    }

    #[test]
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    fn a_child_within_its_limit_runs_untouched() {
        let (reached, finished, peak, limit) = run_hog(16, 256);
        assert!(finished, "the child could not allocate within its limit");
        assert!(!reached, "the limit was reported for a child below it");
        let peak = peak.expect("the peak memory of a running child is known");
        assert!(
            peak >= 16 * 1024 * 1024,
            "peak {peak} below what the child used"
        );
        assert!(peak <= limit.limit_bytes(), "peak {peak} above the limit");
    }

    #[test]
    fn status_fields_are_read_in_kib() {
        let status = "Name:\tlumen\nVmHWM:\t  2048 kB\nVmRSS:\t  1024 kB\n";
        assert_eq!(status_kib_field(status, "VmRSS:"), Some(1024));
        assert_eq!(status_kib_field(status, "VmHWM:"), Some(2048));
        assert_eq!(status_kib_field(status, "VmSwap:"), None);
        assert_eq!(status_kib_field("VmRSS:\t12 MB\n", "VmRSS:"), None);
        assert_eq!(status_kib_field("VmRSS:\tlots kB\n", "VmRSS:"), None);
    }
}
