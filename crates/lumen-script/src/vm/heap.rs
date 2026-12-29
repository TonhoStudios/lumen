//! Accounting of script heap memory.

use super::*;

/// Strings at or above this byte length are charged once per shared `Arc<str>` allocation rather
/// than once per reference stored in objects, instances, arrays, or scopes.
pub(crate) const LARGE_STRING_THRESHOLD: usize = 4096;

impl ScriptContext {
    pub(crate) fn charge_array_bytes(&mut self, items: &[ScriptValue]) -> Result<(), LumenError> {
        for item in items {
            self.charge_large_string(item)?;
        }
        self.alloc_heap(array_heap_bytes(items))
    }

    /// Charges the backing text of any shared large string in `val` the first time it is stored.
    pub(crate) fn charge_large_string(&mut self, val: &ScriptValue) -> Result<(), LumenError> {
        match val {
            ScriptValue::String(s) if s.len() >= LARGE_STRING_THRESHOLD => {
                let id = s.identity();
                if !self.large_strings.contains_key(&id) {
                    if self.large_strings.len() >= 16 && self.large_strings.len().is_power_of_two()
                    {
                        self.prune_large_strings();
                    }
                    let len = s.len();
                    self.alloc_heap(len)?;
                    self.large_strings.insert(id, (s.downgrade(), len));
                }
            }
            ScriptValue::Object(pairs) => {
                for (_, field) in pairs {
                    if let ScriptValue::String(s) = field {
                        if s.len() >= LARGE_STRING_THRESHOLD {
                            let id = s.identity();
                            if !self.large_strings.contains_key(&id) {
                                let len = s.len();
                                self.alloc_heap(len)?;
                                self.large_strings.insert(id, (s.downgrade(), len));
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Releases a replaced large string immediately when `old` is its last strong reference,
    /// dropping the tracked `Weak<str>` so Rust frees the `Arc<str>` backing buffer at once.
    pub(crate) fn release_replaced_large_string(&mut self, old: &ScriptValue) {
        if let ScriptValue::String(s) = old {
            if s.len() >= LARGE_STRING_THRESHOLD && s.strong_count() == 1 {
                if let Some((_, len)) = self.large_strings.remove(&s.identity()) {
                    self.release_heap(len);
                }
            }
        }
    }

    /// Releases heap charges for large strings whose `Arc<str>` references have all been dropped.
    pub(crate) fn prune_large_strings(&mut self) -> usize {
        let mut freed = 0usize;
        self.large_strings.retain(|_, (weak, len)| {
            if weak.strong_count() == 0 {
                freed = freed.saturating_add(*len);
                false
            } else {
                true
            }
        });
        if freed > 0 {
            self.release_heap(freed);
        }
        freed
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
        let mut next = self.heap_bytes_used.saturating_add(bytes);

        if check_limit(
            LimitKind::ScriptHeapBytes,
            next,
            self.limits.max_script_heap_bytes,
        )
        .is_err()
            && self.prune_large_strings() > 0
        {
            next = self.heap_bytes_used.saturating_add(bytes);
        }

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

pub(crate) fn estimate_value_bytes(val: &ScriptValue) -> usize {
    match val {
        ScriptValue::String(s) if s.len() >= LARGE_STRING_THRESHOLD => 24,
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
