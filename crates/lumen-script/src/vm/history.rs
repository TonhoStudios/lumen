//! `location` and `history`.

use super::*;

impl ScriptContext {
    /// Updates the active document URL exposed via `location` and aligns `origin` and the active
    /// history entry when `href` is a valid absolute URL.
    pub fn set_location_href(&mut self, href: &str) {
        if let Ok(parsed) = parse_absolute_url(href, self.limits.max_url_bytes) {
            self.location_href = parsed.href;
            if parsed.origin != "null" {
                self.origin = parsed.origin;
            }
            if let Some(entry) = self.history_entries.get_mut(self.history_index) {
                entry.0 = self.location_href.clone();
            }
        }
    }

    /// Returns the active document URL (`location.href`).
    #[must_use]
    pub fn location_href(&self) -> &str {
        &self.location_href
    }

    /// Returns the current session history stack length (`history.length`).
    #[must_use]
    pub fn history_length(&self) -> usize {
        self.history_entries.len()
    }

    /// Returns the current session history entry state (`history.state`).
    #[must_use]
    pub fn history_state(&self) -> &ScriptValue {
        self.history_entries
            .get(self.history_index)
            .map_or(&ScriptValue::Null, |(_, state)| state)
    }

    pub(crate) fn snapshot_history_state(
        &mut self,
        value: &ScriptValue,
    ) -> Result<ScriptValue, LumenError> {
        let mut budget = BudgetCounter::new(
            LimitKind::ScriptHeapBytes,
            self.limits
                .max_script_heap_bytes
                .saturating_sub(self.heap_bytes_used()),
        );
        let snapshot = crate::object::snapshot_history_value(self, value, 0, &mut budget)?;
        self.alloc_heap(budget.used())?;
        Ok(snapshot)
    }

    pub(crate) fn push_history_state(
        &mut self,
        state: ScriptValue,
        next_url: String,
    ) -> Result<(), LumenError> {
        let keep_len = self
            .history_index
            .saturating_add(1)
            .min(self.history_entries.len());
        self.history_entries.truncate(keep_len);

        if let Err(violation) = check_limit(
            LimitKind::HistoryEntries,
            self.history_entries.len().saturating_add(1),
            self.limits.max_history_entries,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }
        self.charge_large_string(&state)?;
        self.alloc_heap(
            next_url
                .len()
                .saturating_add(estimate_value_bytes(&state))
                .saturating_add(24),
        )?;
        self.location_href = next_url.clone();
        self.history_entries.push((next_url, state));
        self.history_index = self.history_entries.len().saturating_sub(1);
        Ok(())
    }

    pub(crate) fn replace_history_state(
        &mut self,
        state: ScriptValue,
        next_url: String,
    ) -> Result<(), LumenError> {
        self.charge_large_string(&state)?;
        self.alloc_heap(
            next_url
                .len()
                .saturating_add(estimate_value_bytes(&state))
                .saturating_add(24),
        )?;
        self.location_href = next_url.clone();
        if let Some(slot) = self.history_entries.get_mut(self.history_index) {
            *slot = (next_url, state);
        }
        Ok(())
    }

    pub(crate) fn go_history(&mut self, delta: isize) {
        if self.history_entries.is_empty() {
            return;
        }
        let max_idx = self.history_entries.len().saturating_sub(1) as isize;
        let next_idx = (self.history_index as isize)
            .saturating_add(delta)
            .clamp(0, max_idx) as usize;
        self.history_index = next_idx;
        self.location_href = self.history_entries[next_idx].0.clone();
    }
}
