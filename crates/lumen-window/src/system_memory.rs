#![forbid(unsafe_code)]

//! How much memory the device gives this process, so the browsing profile can size the
//! script heap to it (see `ResourceLimits::browsing_for_device`), and how much this process
//! has used at most, for memory budgets.
//!
//! Linux reads `/proc/meminfo` and the cgroup memory limit, whichever is smaller; Windows
//! asks the system through the audited call in `win32.rs`. The answer is read once per
//! process. When it cannot be read the profile falls back to its smallest heap, and the
//! failure is logged at low severity.

use std::sync::OnceLock;

use lumen_error::{record, ErrorTier, Subsystem};

/// Physical memory available to this process, in bytes, or `None` when it is unknown.
#[must_use]
pub fn physical_memory_bytes() -> Option<u64> {
    static MEMORY: OnceLock<Option<u64>> = OnceLock::new();
    *MEMORY.get_or_init(|| {
        let found = query();
        if found.is_none() {
            let _logged = record(
                ErrorTier::Low,
                Subsystem::Window,
                "SYSTEM_MEMORY_UNKNOWN",
                "could not read the device's memory size; using the smallest browsing heap",
            );
        }
        found
    })
}

/// The most physical memory this process has used so far (peak resident set / peak working
/// set), in bytes, or `None` when the system does not report it.
#[must_use]
pub fn peak_memory_bytes() -> Option<u64> {
    peak_query()
}

#[cfg(target_os = "windows")]
fn peak_query() -> Option<u64> {
    crate::win32::peak_working_set()
}

#[cfg(target_os = "linux")]
fn peak_query() -> Option<u64> {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .as_deref()
        .and_then(peak_resident_bytes)
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
fn peak_query() -> Option<u64> {
    None
}

/// `VmHWM` (peak resident set) of a `/proc/<pid>/status` listing, in bytes.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn peak_resident_bytes(status: &str) -> Option<u64> {
    let line = status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))?;
    let mut parts = line.split_whitespace();
    let amount: u64 = parts.next()?.parse().ok()?;
    match parts.next() {
        Some("kB") => amount.checked_mul(1024),
        _ => None,
    }
}

#[cfg(target_os = "windows")]
fn query() -> Option<u64> {
    crate::win32::total_physical_memory()
}

#[cfg(target_os = "linux")]
fn query() -> Option<u64> {
    let total = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .as_deref()
        .and_then(mem_total_bytes)?;
    let cgroup = [
        "/sys/fs/cgroup/memory.max",
        "/sys/fs/cgroup/memory/memory.limit_in_bytes",
    ]
    .iter()
    .filter_map(|path| std::fs::read_to_string(path).ok())
    .find_map(|text| cgroup_limit_bytes(&text));
    Some(cgroup.map_or(total, |limit| limit.min(total)))
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
fn query() -> Option<u64> {
    None
}

/// `MemTotal` of a `/proc/meminfo` listing, in bytes.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn mem_total_bytes(meminfo: &str) -> Option<u64> {
    let line = meminfo
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))?;
    let mut parts = line.split_whitespace();
    let amount: u64 = parts.next()?.parse().ok()?;
    let unit = match parts.next() {
        Some("kB") => 1024,
        None => 1,
        Some(_) => return None,
    };
    amount.checked_mul(unit).filter(|&bytes| bytes > 0)
}

/// The limit a cgroup memory file sets, in bytes; `None` when it sets none (`max`, or the
/// huge value cgroup v1 reports for "unlimited").
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn cgroup_limit_bytes(text: &str) -> Option<u64> {
    let limit: u64 = text.trim().parse().ok()?;
    (limit > 0 && limit < (1 << 62)).then_some(limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mem_total_is_read_in_bytes() {
        let meminfo = "MemTotal:       16314660 kB\nMemFree:         1234 kB\n";
        assert_eq!(mem_total_bytes(meminfo), Some(16_314_660 * 1024));
    }

    #[test]
    fn malformed_meminfo_is_rejected() {
        assert_eq!(mem_total_bytes(""), None);
        assert_eq!(mem_total_bytes("MemFree: 12 kB"), None);
        assert_eq!(mem_total_bytes("MemTotal: lots kB"), None);
        assert_eq!(mem_total_bytes("MemTotal: 12 MB"), None);
        assert_eq!(mem_total_bytes("MemTotal: 0 kB"), None);
        assert_eq!(mem_total_bytes("MemTotal: 99999999999999999999 kB"), None);
    }

    #[test]
    fn cgroup_limits_ignore_unlimited_values() {
        assert_eq!(cgroup_limit_bytes("2147483648\n"), Some(2_147_483_648));
        assert_eq!(cgroup_limit_bytes("max\n"), None);
        assert_eq!(cgroup_limit_bytes("9223372036854771712\n"), None);
        assert_eq!(cgroup_limit_bytes("0"), None);
        assert_eq!(cgroup_limit_bytes(""), None);
    }

    #[test]
    fn peak_resident_set_is_read_in_bytes() {
        let status = "Name:\tlumen\nVmPeak:\t  900 kB\nVmHWM:\t   2048 kB\nVmRSS:\t 1024 kB\n";
        assert_eq!(peak_resident_bytes(status), Some(2048 * 1024));
        assert_eq!(peak_resident_bytes("VmRSS: 1 kB"), None);
        assert_eq!(peak_resident_bytes("VmHWM: x kB"), None);
        assert_eq!(peak_resident_bytes("VmHWM: 5 MB"), None);
    }

    #[test]
    fn the_peak_memory_of_this_process_is_known_on_supported_systems() {
        let before = peak_memory_bytes();
        let block = vec![1u8; 32 * 1024 * 1024];
        std::hint::black_box(&block);
        let after = peak_memory_bytes();
        if cfg!(any(target_os = "windows", target_os = "linux")) {
            let (before, after) = (before.unwrap(), after.unwrap());
            assert!(after >= before);
            assert!(after >= 32 * 1024 * 1024, "{after}");
        }
    }

    #[test]
    fn the_device_memory_is_known_on_supported_systems() {
        let memory = physical_memory_bytes();
        if cfg!(any(target_os = "windows", target_os = "linux")) {
            assert!(
                memory.is_some_and(|bytes| bytes >= 64 * 1024 * 1024),
                "{memory:?}"
            );
        }
        assert_eq!(physical_memory_bytes(), memory);
    }
}
