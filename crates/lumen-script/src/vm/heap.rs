//! Accounting of script heap memory.

use super::*;

impl ScriptContext {
    pub(crate) fn charge_array_bytes(&mut self, items: &[ScriptValue]) -> Result<(), LumenError> {
        self.alloc_heap(array_heap_bytes(items))
    }

    /// Checks that a temporary value of `bytes` fits in the remaining script heap without
    /// charging it. Temporary results (string concatenation, string methods, literals) are
    /// charged only when a script stores them, so a loop that discards them does not use up
    /// the budget, while a single value can still never exceed it.
    pub(crate) fn ensure_heap_room(&self, bytes: usize) -> Result<(), LumenError> {
        let next = self.heap_bytes_used().saturating_add(bytes);
        check_limit(
            LimitKind::ScriptHeapBytes,
            next,
            self.limits.max_script_heap_bytes,
        )
        .map_err(|violation| {
            record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                format!("{violation} {}", self.describe_origin()),
            )
        })
    }

    /// Returns `bytes` previously charged with [`Self::alloc_heap`] whose storage was replaced.
    pub(crate) fn release_heap(&mut self, bytes: usize) {
        self.heap_bytes_used = self.heap_bytes_used.saturating_sub(bytes);
    }

    pub(crate) fn alloc_heap(&mut self, bytes: usize) -> Result<(), LumenError> {
        let released = self
            .heap_released
            .swap(0, std::sync::atomic::Ordering::Relaxed);
        self.release_heap(released);
        let next = self.heap_bytes_used.saturating_add(bytes);

        if let Err(violation) = check_limit(
            LimitKind::ScriptHeapBytes,
            next,
            self.limits.max_script_heap_bytes,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                format!("{violation} {}", self.describe_origin()),
            ));
        }
        self.heap_bytes_used = next;
        Ok(())
    }
}

pub(super) fn estimate_value_bytes(val: &ScriptValue) -> usize {
    match val {
        ScriptValue::String(s) => s.len().saturating_add(24),
        ScriptValue::BigInt(value) => value.byte_len().saturating_add(24),
        // Storing an array stores a reference; its elements were charged when it was built.
        ScriptValue::Array(_) => 16,
        ScriptValue::Object(pairs) => 24usize.saturating_add(pairs.len().saturating_mul(24)),
        _ => 16,
    }
}

/// Heap charged for an array holding `items`.
pub(super) fn array_heap_bytes(items: &[ScriptValue]) -> usize {
    items
        .iter()
        .map(estimate_value_bytes)
        .fold(16usize, usize::saturating_add)
}
