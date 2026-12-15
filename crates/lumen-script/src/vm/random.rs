//! `crypto.getRandomValues` and `crypto.randomUUID`.
//!
//! Random values come from the standard library's per-process random hash keys (seeded by the
//! operating system), mixed with a counter, so no external dependency is needed. `Math.random`
//! keeps its own deterministic generator.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

use lumen_error::{record, ErrorTier, Subsystem};

use super::{EvalAbort, ScriptValue};

/// The most bytes one `getRandomValues` call fills, as in browsers.
const MAX_RANDOM_BYTES: usize = 65_536;

/// Returns 64 random bits.
fn random_u64() -> u64 {
    static KEYS: OnceLock<RandomState> = OnceLock::new();
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut hasher = KEYS.get_or_init(RandomState::new).build_hasher();
    hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    hasher.finish()
}

fn type_mismatch(message: &'static str) -> EvalAbort {
    EvalAbort::Lumen(record(
        ErrorTier::Medium,
        Subsystem::Script,
        "SCRIPT_TYPE_ERROR",
        message,
    ))
}

/// `crypto.getRandomValues(typedArray)`: fills the integer typed array in place and returns it.
pub(super) fn get_random_values(target: Option<&ScriptValue>) -> Result<ScriptValue, EvalAbort> {
    let Some(ScriptValue::Binary(target)) = target.filter(|value| {
        matches!(value, ScriptValue::Binary(target)
            if target.element_kind().is_some_and(|kind| !kind.is_float()))
    }) else {
        return Err(type_mismatch(
            "crypto.getRandomValues: the argument is not an integer typed array",
        ));
    };
    let byte_len = target.byte_len();
    if byte_len > MAX_RANDOM_BYTES {
        return Err(EvalAbort::Lumen(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_QUOTA_EXCEEDED",
            format!(
                "crypto.getRandomValues: {byte_len} bytes requested, at most {MAX_RANDOM_BYTES}"
            ),
        )));
    }
    let bytes: Vec<u8> = std::iter::repeat_with(random_u64)
        .take(byte_len.div_ceil(8))
        .flat_map(u64::to_le_bytes)
        .take(byte_len)
        .collect();
    target.write_bytes(0, &bytes);
    Ok(ScriptValue::Binary(target.clone()))
}

/// `crypto.randomUUID()`: a version 4 UUID.
pub(super) fn random_uuid() -> String {
    let hi = random_u64();
    let lo = random_u64();
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&hi.to_be_bytes());
    bytes[8..].copy_from_slice(&lo.to_be_bytes());
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}
