//! `crypto.getRandomValues`, `crypto.randomUUID` and the `BigInt` approximation.
//!
//! Random values come from the standard library's per-process random hash keys (seeded by the
//! operating system), mixed with a counter, so no external dependency is needed. `Math.random`
//! keeps its own deterministic generator.
//!
//! Lumen has no arbitrary-precision integers: `BigInt(x)` returns `x` as an integral Number,
//! which is exact up to 2^53 and logged once as an unsupported feature.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Once, OnceLock};

use lumen_error::{record, report_error, ErrorTier, LumenError, Subsystem};

use super::{EvalAbort, ScriptValue};

/// Hidden named property of a typed array: its element width in bits (0 for floats).
pub(super) const TYPED_ARRAY_BITS_KEY: &str = "__lumen_ta_bits";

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
    let Some(ScriptValue::Array(arr)) = target else {
        return Err(type_mismatch(
            "crypto.getRandomValues: the argument is not an integer typed array",
        ));
    };
    let bits = match arr.named_property(TYPED_ARRAY_BITS_KEY) {
        Some(ScriptValue::Number(n)) if n > 0.0 => n as u32,
        _ => {
            return Err(type_mismatch(
                "crypto.getRandomValues: the argument is not an integer typed array",
            ))
        }
    };
    let byte_len = arr.len().saturating_mul((bits / 8) as usize);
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
    {
        let mut items = arr.items();
        for item in items.iter_mut() {
            let value = match bits {
                64 => (random_u64() >> 11) as f64,
                b => (random_u64() & ((1u64 << b) - 1)) as f64,
            };
            *item = ScriptValue::Number(value);
        }
    }
    Ok(ScriptValue::Array(arr.clone()))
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

/// `BigInt(x)`, approximated by an integral Number.
pub(super) fn approximate_bigint(arg: Option<&ScriptValue>) -> Result<ScriptValue, EvalAbort> {
    static REPORTED: Once = Once::new();
    REPORTED.call_once(|| {
        report_error(&LumenError::new(
            ErrorTier::Low,
            Subsystem::Script,
            "SCRIPT_UNSUPPORTED_FEATURE",
            "BigInt is approximated by Number; values above 2^53 lose precision",
        ));
    });
    let n = match arg {
        Some(ScriptValue::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                0.0
            } else {
                t.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        Some(v) => v.to_number(),
        None => f64::NAN,
    };
    if !n.is_finite() || n.fract() != 0.0 {
        return Err(EvalAbort::Lumen(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_RANGE_ERROR",
            "BigInt: the value is not an integer",
        )));
    }
    Ok(ScriptValue::Number(n))
}
