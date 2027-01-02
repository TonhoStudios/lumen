//! Timers, animation frames and the virtual clock.

use super::*;

impl ScriptContext {
    /// Returns the number of currently queued `setInterval` / `setTimeout` / `requestAnimationFrame` callbacks.
    #[must_use]
    pub fn pending_timer_count(&self) -> usize {
        self.timers.len()
    }

    /// Returns the deterministic virtual clock in milliseconds for timer scheduling.
    #[must_use]
    pub const fn virtual_time_ms(&self) -> u64 {
        self.virtual_time_ms
    }

    /// Advances virtual timer time by `delta_ms` and executes ready `setInterval` / `setTimeout` /
    /// `requestAnimationFrame` callbacks in due order within fuel and pending-timer limits.
    pub fn tick_timers(&mut self, doc: &mut Document, delta_ms: u64) -> Result<usize, LumenError> {
        self.enter_script_task(doc);
        let result = self.tick_timers_task(doc, delta_ms);
        self.leave_script_task();
        result
    }

    pub(super) fn tick_timers_task(
        &mut self,
        doc: &mut Document,
        delta_ms: u64,
    ) -> Result<usize, LumenError> {
        self.poll_fetches()?;
        self.virtual_time_ms = self.virtual_time_ms.saturating_add(delta_ms);
        let mut fuel = self.begin_step_budget();
        let mut micro_budget =
            BudgetCounter::new(LimitKind::Microtasks, self.limits.max_microtasks);
        let mut fired = 0usize;
        // Tasks the clamp of nested timers does not slow (message port and XMLHttpRequest
        // deliveries, `nesting` 0) that are queued while this tick runs wait for the next
        // one, as each is a separate task in browsers with rendering between them: a port
        // that posts to itself from its own handler cannot hold the frame forever.
        let horizon = self.next_timer_id;

        loop {
            // Nothing of the previous callback is held here: a safe point to collect.
            self.collect_between_callbacks(doc);
            let next_idx = self
                .timers
                .iter()
                .enumerate()
                .filter(|(_, t)| {
                    t.due_ms <= self.virtual_time_ms && (t.id < horizon || t.nesting > 0)
                })
                .min_by_key(|(_, t)| (t.due_ms, t.id))
                .map(|(i, _)| i);
            let Some(idx) = next_idx else {
                break;
            };
            if fired >= self.limits.max_pending_timers {
                let violation = LimitViolation {
                    kind: LimitKind::PendingTimers,
                    limit: self.limits.max_pending_timers,
                    attempted: fired.saturating_add(1),
                };
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    violation.kind.as_str(),
                    violation.to_string(),
                ));
            }
            let timer = self.timers.remove(idx);
            // Queue first so the callback can cancel itself. Coalesce missed ticks.
            if let Some(ms) = timer.interval_ms {
                let delay = if timer.nesting > 5 { ms.max(4) } else { ms };
                if let Some(next) = self.virtual_time_ms.checked_add(delay) {
                    self.timers.push(ScheduledTimer {
                        nesting: timer.nesting.saturating_add(1),
                        due_ms: next,
                        ..timer.clone()
                    });
                }
            }
            let call_args = if timer.is_raf {
                vec![ScriptValue::Number(self.virtual_time_ms as f64)]
            } else {
                timer.args
            };
            let previous = std::mem::replace(&mut self.timer_nesting, timer.nesting);
            let script = self.function_script(timer.fn_id);
            let started = (!self.reported_slow_timer).then(std::time::Instant::now);
            let outcome =
                match self.call_user_fn(doc, timer.fn_id, call_args, &mut fuel, 0, None) {
                    Ok(_) => Ok(()),
                    Err(abort) => self.report_uncaught(doc, abort, script, &mut fuel, 0),
                }
                .map_err(|abort| abort_to_lumen_error(self, abort))
                .and_then(|()| {
                    self.drain_microtasks_and_observers(doc, &mut fuel, &mut micro_budget, None)
                });
            self.timer_nesting = previous;
            if let Some(started) = started {
                self.report_slow_timer(timer.fn_id, started.elapsed());
            }
            outcome?;
            fired += 1;
        }

        let _ = self.drain_microtasks_and_observers(doc, &mut fuel, &mut micro_budget, None)?;
        if std::mem::take(&mut self.intersection_pending) {
            let (x, y) = self.intersection_scroll;
            self.call_library(
                doc,
                "sampleIntersections",
                vec![
                    ScriptValue::Number(f64::from(x)),
                    ScriptValue::Number(f64::from(y)),
                    ScriptValue::Number(self.virtual_time_ms as f64),
                ],
                &mut fuel,
                0,
            )
            .map_err(|abort| abort_to_lumen_error(self, abort))?;
        }
        Ok(fired)
    }

    /// Report the first stall per context. Only numeric locations from the script
    /// dump are recorded, never source text, URLs or callback arguments.
    fn report_slow_timer(&mut self, id: usize, elapsed: std::time::Duration) {
        if elapsed.as_millis() < 1000 || self.reported_slow_timer {
            return;
        }
        self.reported_slow_timer = true;
        let location = match self.function_origin(id) {
            Some(origin) => {
                format!(" in script #{:04} at byte {}", origin.script, origin.offset)
            }
            _ => String::new(),
        };
        let _ = record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_SLOW_TIMER",
            format!(
                "timer callback{location} and its microtasks took {} ms",
                elapsed.as_millis()
            ),
        );
    }

    /// The `timeRemaining` function of `requestIdleCallback` deadlines.
    pub(super) fn idle_time_remaining_fn(&mut self) -> ScriptValue {
        if let Some(id) = self.idle_time_remaining {
            return ScriptValue::Function(id);
        }
        let id = self.functions.len();
        self.functions
            .push(CallableFn::Host(HostBuiltin::GlobalFn("idleTimeRemaining")));
        self.idle_time_remaining = Some(id);
        ScriptValue::Function(id)
    }

    pub(super) fn schedule_timer(
        &mut self,
        args: &[ScriptValue],
        repeat: bool,
    ) -> Result<ScriptValue, LumenError> {
        let Some(ScriptValue::Function(fn_id)) = args.first() else {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                if repeat {
                    "setInterval callback must be a function"
                } else {
                    "setTimeout callback must be a function"
                },
            ));
        };
        if let Err(violation) = check_limit(
            LimitKind::PendingTimers,
            self.timers.len().saturating_add(1),
            self.limits.max_pending_timers,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }
        let delay_raw = args.get(1).map_or(0.0, ScriptValue::to_number);
        let delay_ms = if delay_raw.is_finite() && delay_raw > 0.0 {
            (delay_raw as u64).min(86_400_000)
        } else {
            0
        };
        // A chain of zero-delay tasks must yield to the browser clock.
        let delay_ms = if self.timer_nesting > 5 {
            delay_ms.max(4)
        } else if repeat {
            delay_ms.max(1)
        } else {
            delay_ms
        };
        let extra = args.get(2..).unwrap_or(&[]);
        if !extra.is_empty() {
            self.charge_array_bytes(extra)?;
        }
        let id = self.next_timer_id;
        self.next_timer_id = self.next_timer_id.saturating_add(1);
        self.timers.push(ScheduledTimer {
            id,
            fn_id: *fn_id,
            due_ms: self.virtual_time_ms.saturating_add(delay_ms),
            is_raf: false,
            nesting: self.timer_nesting.saturating_add(1),
            interval_ms: repeat.then_some(delay_ms),
            args: extra.to_vec(),
        });
        Ok(ScriptValue::Number(id as f64))
    }

    pub(super) fn builtin_raf(&mut self, args: &[ScriptValue]) -> Result<ScriptValue, LumenError> {
        let Some(ScriptValue::Function(fn_id)) = args.first() else {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                "requestAnimationFrame callback must be a function",
            ));
        };
        if let Err(violation) = check_limit(
            LimitKind::PendingTimers,
            self.timers.len().saturating_add(1),
            self.limits.max_pending_timers,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }
        let id = self.next_timer_id;
        self.next_timer_id = self.next_timer_id.saturating_add(1);
        self.timers.push(ScheduledTimer {
            id,
            fn_id: *fn_id,
            due_ms: self.virtual_time_ms.saturating_add(16),
            is_raf: true,
            nesting: 0,
            interval_ms: None,
            args: Vec::new(),
        });
        Ok(ScriptValue::Number(id as f64))
    }

    pub(super) fn builtin_clear_timer(&mut self, args: &[ScriptValue]) -> ScriptValue {
        let target = args.first().map_or(-1.0, ScriptValue::to_number);
        if target.is_finite() && target >= 1.0 {
            let target_id = target as usize;
            self.timers.retain(|t| t.id != target_id);
        }
        ScriptValue::Undefined
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn slow_timer_is_logged_once_without_source_or_arguments() {
        let logs = lumen_error::ScopedThreadLogDir::new_temp("slow_timer");
        let limits = ResourceLimits::strict_for_tests();
        let mut ctx = ScriptContext::new(limits);
        let mut doc = Document::new(limits);
        ctx.eval_script(
            &mut doc,
            "setTimeout(function privateName(){}.bind(null), 5, 'privateArg')",
        )
        .unwrap();
        let id = ctx.timers[0].fn_id;
        ctx.report_slow_timer(id, Duration::from_millis(999));
        assert!(!ctx.reported_slow_timer);
        ctx.report_slow_timer(id, Duration::from_secs(1));
        ctx.report_slow_timer(id, Duration::from_secs(2));
        let log = std::fs::read_to_string(logs.path().join("medium.jsonl")).unwrap();
        assert_eq!(log.matches("SCRIPT_SLOW_TIMER").count(), 1);
        assert!(log.contains("at byte") && log.contains("1000 ms"));
        assert!(!log.contains("private"));
    }
}
