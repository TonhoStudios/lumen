//! Promises, their reactions and the microtask queue.

use super::*;

impl ScriptContext {
    /// Returns the number of currently queued promise microtasks.
    #[must_use]
    pub fn pending_microtask_count(&self) -> usize {
        self.microtasks.len()
    }

    /// Drains all currently queued promise microtasks and `MutationObserver` notifications
    /// deterministically within `max_microtasks` and `max_script_steps`.
    pub fn drain_microtasks(&mut self, doc: &mut Document) -> Result<usize, LumenError> {
        self.enter_script_task(doc);
        let result = self.drain_microtasks_task(doc);
        self.leave_script_task();
        result
    }

    pub(super) fn drain_microtasks_task(
        &mut self,
        doc: &mut Document,
    ) -> Result<usize, LumenError> {
        let mut fuel = BudgetCounter::new(LimitKind::ScriptSteps, self.limits.max_script_steps);
        let mut micro_budget =
            BudgetCounter::new(LimitKind::Microtasks, self.limits.max_microtasks);
        self.drain_microtasks_and_observers(doc, &mut fuel, &mut micro_budget, None)
    }

    pub(super) fn alloc_promise(&mut self, status: PromiseStatus) -> Result<usize, LumenError> {
        self.alloc_heap(48)?;
        let id = self.promises.len();
        self.promises.push(PromiseEntry {
            status,
            reactions: Vec::new(),
            handled: false,
            reported_unhandled: false,
        });
        Ok(id)
    }

    pub(super) fn enqueue_microtask(&mut self, task: Microtask) -> Result<(), LumenError> {
        if let Err(violation) = check_limit(
            LimitKind::Microtasks,
            self.microtasks.len().saturating_add(1),
            self.limits.max_microtasks,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }
        self.alloc_heap(48)?;
        self.microtasks.push_back(task);
        Ok(())
    }

    pub(super) fn settle_promise(
        &mut self,
        promise_id: usize,
        ok: bool,
        value: ScriptValue,
    ) -> Result<(), LumenError> {
        let Some(entry) = self.promises.get_mut(promise_id) else {
            return Ok(());
        };
        if !matches!(entry.status, PromiseStatus::Pending) {
            return Ok(());
        }
        entry.status = if ok {
            PromiseStatus::Fulfilled(value.clone())
        } else {
            PromiseStatus::Rejected(value.clone())
        };
        let reactions = std::mem::take(&mut entry.reactions);
        for reaction in reactions {
            self.enqueue_microtask(Microtask {
                reaction,
                settled_ok: ok,
                settled_value: value.clone(),
            })?;
        }
        Ok(())
    }

    pub(super) fn attach_promise_reaction(
        &mut self,
        promise_id: usize,
        reaction: PromiseReaction,
    ) -> Result<(), LumenError> {
        let settled = match self.promises.get_mut(promise_id) {
            Some(entry) => {
                entry.handled = true;
                match &entry.status {
                    PromiseStatus::Pending => {
                        entry.reactions.push(reaction.clone());
                        None
                    }
                    PromiseStatus::Fulfilled(v) => Some((true, v.clone())),
                    PromiseStatus::Rejected(r) => Some((false, r.clone())),
                }
            }
            None => None,
        };
        if let Some((ok, value)) = settled {
            self.enqueue_microtask(Microtask {
                reaction,
                settled_ok: ok,
                settled_value: value,
            })?;
        }
        Ok(())
    }

    pub(super) fn drain_microtasks_and_observers(
        &mut self,
        doc: &mut Document,
        fuel: &mut BudgetCounter,
        micro_budget: &mut BudgetCounter,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<usize, LumenError> {
        let mut count = 0usize;
        loop {
            let mut progressed = false;
            while let Some(task) = self.microtasks.pop_front() {
                progressed = true;
                if let Err(violation) = micro_budget.step() {
                    return Err(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        violation.kind.as_str(),
                        violation.to_string(),
                    ));
                }
                self.step_fuel(fuel)?;
                self.run_microtask(doc, task, fuel, event_state.as_deref_mut())?;
                count = count.saturating_add(1);
            }
            let has_mutations = self
                .mutation_observers
                .iter()
                .any(|obs| !obs.records.is_empty());
            if has_mutations {
                progressed = true;
                self.flush_mutation_observers(doc, fuel, event_state.as_deref_mut())?;
            }
            if self.has_pending_scripts() {
                progressed = true;
                self.run_inserted_scripts(doc);
            }
            if !progressed {
                break;
            }
        }
        let mut unhandled = Vec::new();
        for entry in &mut self.promises {
            if !entry.handled && !entry.reported_unhandled {
                if let PromiseStatus::Rejected(reason) = &entry.status {
                    entry.reported_unhandled = true;
                    unhandled.push(reason.clone());
                }
            }
        }
        for reason in unhandled {
            let text = crate::dom_api::console_text(self, &reason);
            let _logged = record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_UNHANDLED_REJECTION",
                format!("unhandled promise rejection: {text}"),
            );
        }
        Ok(count)
    }

    pub(super) fn run_microtask(
        &mut self,
        doc: &mut Document,
        task: Microtask,
        fuel: &mut BudgetCounter,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(), LumenError> {
        let reaction = task.reaction;
        if let Some(fin_id) = reaction.on_finally {
            let fin_res = self.call_user_fn(doc, fin_id, Vec::new(), fuel, 0, event_state);
            match fin_res {
                Ok(_) => {
                    self.settle_promise(
                        reaction.child_promise_id,
                        task.settled_ok,
                        task.settled_value,
                    )?;
                }
                Err(EvalAbort::JsThrow(err_val)) => {
                    self.settle_promise(reaction.child_promise_id, false, err_val)?;
                }
                Err(EvalAbort::Lumen(err)) => match catchable_error_value(&err) {
                    Some(value) => self.settle_promise(reaction.child_promise_id, false, value)?,
                    None => return Err(err),
                },
            }
            return Ok(());
        }

        let handler = if task.settled_ok {
            reaction.on_fulfilled
        } else {
            reaction.on_rejected
        };

        let Some(fn_id) = handler else {
            self.settle_promise(
                reaction.child_promise_id,
                task.settled_ok,
                task.settled_value,
            )?;
            return Ok(());
        };

        let call_res =
            self.call_user_fn(doc, fn_id, vec![task.settled_value], fuel, 0, event_state);
        match call_res {
            Ok(next_val) => self.resolve_promise_with(reaction.child_promise_id, next_val)?,
            Err(EvalAbort::JsThrow(err_val)) => {
                self.settle_promise(reaction.child_promise_id, false, err_val)?;
            }
            // A TypeError and the like in a callback rejects the derived promise.
            Err(EvalAbort::Lumen(err)) => match catchable_error_value(&err) {
                Some(value) => self.settle_promise(reaction.child_promise_id, false, value)?,
                None => return Err(err),
            },
        }
        Ok(())
    }

    /// Returns the arena promise that stands for `item` (`Promise.resolve(item)`).
    pub(super) fn promise_for_value(&mut self, item: ScriptValue) -> Result<usize, LumenError> {
        if let Some(pid) = arena_promise_id(&item) {
            return Ok(pid);
        }
        if let Some((ok, value)) = self.inspect_settled_promise(&item) {
            let status = if ok {
                PromiseStatus::Fulfilled(value)
            } else {
                PromiseStatus::Rejected(value)
            };
            return self.alloc_promise(status);
        }
        self.alloc_promise(PromiseStatus::Fulfilled(item))
    }

    /// `Promise.all`, `allSettled`, `race` and `any`: the combined promise settles from the
    /// settle callbacks attached to every item.
    pub(super) fn promise_combinator(
        &mut self,
        kind: &str,
        items: Vec<ScriptValue>,
    ) -> Result<usize, LumenError> {
        let result = self.alloc_promise(PromiseStatus::Pending)?;
        let count = items.len();
        let state = self.combinators.len();
        self.combinators.push(PromiseCombinator {
            result,
            remaining: count,
            values: vec![ScriptValue::Undefined; count],
        });
        if count == 0 {
            match kind {
                "all" | "allSettled" => {
                    self.settle_promise(
                        result,
                        true,
                        ScriptValue::Array(JsArray::from(Vec::new())),
                    )?;
                }
                "any" => {
                    let err = aggregate_error(Vec::new());
                    self.settle_promise(result, false, err)?;
                }
                _ => {}
            }
            return Ok(result);
        }
        for (index, item) in items.into_iter().enumerate() {
            let (fulfilled, rejected) = match kind {
                "all" => (CombinatorMode::AllFulfilled, CombinatorMode::RejectResult),
                "allSettled" => (
                    CombinatorMode::SettledFulfilled,
                    CombinatorMode::SettledRejected,
                ),
                "race" => (CombinatorMode::ResolveResult, CombinatorMode::RejectResult),
                _ => (CombinatorMode::ResolveResult, CombinatorMode::AnyRejected),
            };
            let on_fulfilled = self.functions.len();
            self.functions
                .push(CallableFn::Host(HostBuiltin::CombinatorSlot(
                    state, index, fulfilled,
                )));
            let on_rejected = self.functions.len();
            self.functions
                .push(CallableFn::Host(HostBuiltin::CombinatorSlot(
                    state, index, rejected,
                )));
            let item_promise = self.promise_for_value(item)?;
            let child = self.alloc_promise(PromiseStatus::Pending)?;
            self.attach_promise_reaction(
                item_promise,
                PromiseReaction {
                    on_fulfilled: Some(on_fulfilled),
                    on_rejected: Some(on_rejected),
                    on_finally: None,
                    child_promise_id: child,
                },
            )?;
        }
        Ok(result)
    }

    /// Runs one combinator settle callback (see [`CombinatorMode`]).
    pub(super) fn combinator_slot(
        &mut self,
        state: usize,
        index: usize,
        mode: CombinatorMode,
        value: ScriptValue,
    ) -> Result<(), LumenError> {
        let Some(entry) = self.combinators.get(state) else {
            return Ok(());
        };
        let result = entry.result;
        let stored = match mode {
            CombinatorMode::RejectResult => return self.settle_promise(result, false, value),
            CombinatorMode::ResolveResult => return self.resolve_promise_with(result, value),
            CombinatorMode::AllFulfilled | CombinatorMode::AnyRejected => value,
            CombinatorMode::SettledFulfilled => ScriptValue::Object(vec![
                ("status".into(), ScriptValue::String("fulfilled".into())),
                ("value".into(), value),
            ]),
            CombinatorMode::SettledRejected => ScriptValue::Object(vec![
                ("status".into(), ScriptValue::String("rejected".into())),
                ("reason".into(), value),
            ]),
        };
        let Some(entry) = self.combinators.get_mut(state) else {
            return Ok(());
        };
        if entry.remaining == 0 {
            return Ok(());
        }
        if let Some(slot) = entry.values.get_mut(index) {
            *slot = stored;
        }
        entry.remaining -= 1;
        if entry.remaining > 0 {
            return Ok(());
        }
        let values = std::mem::take(&mut entry.values);
        if mode == CombinatorMode::AnyRejected {
            self.settle_promise(result, false, aggregate_error(values))
        } else {
            self.alloc_heap(values.len().saturating_mul(16))?;
            self.settle_promise(result, true, ScriptValue::Array(JsArray::from(values)))
        }
    }

    /// Resolves a promise with `value`, adopting the state of `value` when it is a promise.
    pub(super) fn resolve_promise_with(
        &mut self,
        promise_id: usize,
        value: ScriptValue,
    ) -> Result<(), LumenError> {
        if let Some((ok, resolved)) = self.inspect_settled_promise(&value) {
            self.settle_promise(promise_id, ok, resolved)
        } else if let Some(inner_pid) = arena_promise_id(&value) {
            if inner_pid == promise_id {
                let err = ScriptValue::Object(vec![
                    ("name".into(), ScriptValue::String("TypeError".into())),
                    (
                        "message".into(),
                        ScriptValue::String("a promise cannot be resolved with itself".into()),
                    ),
                ]);
                return self.settle_promise(promise_id, false, err);
            }
            self.attach_promise_reaction(
                inner_pid,
                PromiseReaction {
                    on_fulfilled: None,
                    on_rejected: None,
                    on_finally: None,
                    child_promise_id: promise_id,
                },
            )
        } else {
            self.settle_promise(promise_id, true, value)
        }
    }

    pub(super) fn inspect_settled_promise(&self, val: &ScriptValue) -> Option<(bool, ScriptValue)> {
        let ScriptValue::Object(pairs) = val else {
            return None;
        };
        match host_object_tag(pairs) {
            Some("promise") => {
                if let Some((_, err)) = pairs.iter().find(|(k, _)| k == "__lumen_error") {
                    Some((false, err.clone()))
                } else {
                    pairs
                        .iter()
                        .find(|(k, _)| k == "__lumen_value")
                        .map(|(_, v)| (true, v.clone()))
                }
            }
            Some("arena_promise") => {
                let pid = arena_promise_id(val)?;
                match self.promises.get(pid).map(|p| &p.status) {
                    Some(PromiseStatus::Fulfilled(v)) => Some((true, v.clone())),
                    Some(PromiseStatus::Rejected(r)) => Some((false, r.clone())),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    pub(super) fn invoke_inline_promise_cb(
        &mut self,
        doc: &mut Document,
        fn_id: usize,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        match self.call_user_fn(doc, fn_id, args, fuel, call_depth, event_state) {
            Ok(res) => Ok(match res {
                ScriptValue::Object(ref p)
                    if matches!(host_object_tag(p), Some("promise" | "arena_promise")) =>
                {
                    res
                }
                other => make_settled_promise(other),
            }),
            Err(EvalAbort::JsThrow(tv)) => Ok(make_rejected_promise(tv.to_js_string())),
            Err(EvalAbort::Lumen(e)) => Err(EvalAbort::Lumen(e)),
        }
    }

    pub(super) fn builtin_promise(
        &mut self,
        doc: &mut Document,
        args: &[ScriptValue],
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let Some(ScriptValue::Function(exec_id)) = args.first() else {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                "Promise executor must be a function",
            )));
        };
        let pid = self.alloc_promise(PromiseStatus::Pending)?;
        let res_fn = self.functions.len();
        self.functions
            .push(CallableFn::Host(HostBuiltin::PromiseResolve(pid)));
        let rej_fn = self.functions.len();
        self.functions
            .push(CallableFn::Host(HostBuiltin::PromiseReject(pid)));
        match self.call_user_fn(
            doc,
            *exec_id,
            vec![ScriptValue::Function(res_fn), ScriptValue::Function(rej_fn)],
            fuel,
            call_depth,
            event_state,
        ) {
            Ok(_) => {}
            Err(EvalAbort::JsThrow(err_val)) => {
                self.settle_promise(pid, false, err_val)?;
            }
            Err(EvalAbort::Lumen(e)) => match catchable_error_value(&e) {
                Some(value) => self.settle_promise(pid, false, value)?,
                None => return Err(EvalAbort::Lumen(e)),
            },
        }
        Ok(make_arena_promise_object(pid))
    }
}

pub(super) fn arena_promise_id(val: &ScriptValue) -> Option<usize> {
    let ScriptValue::Object(pairs) = val else {
        return None;
    };
    if host_object_tag(pairs) != Some("arena_promise") {
        return None;
    }
    pairs
        .iter()
        .find(|(k, _)| k == "__lumen_promise_id")
        .and_then(|(_, v)| match v {
            ScriptValue::Number(n) if *n >= 0.0 && n.is_finite() => Some(*n as usize),
            _ => None,
        })
}

/// `Promise` static methods read as values.
pub(super) const PROMISE_STATICS: &[&str] = &[
    "resolve",
    "reject",
    "all",
    "allSettled",
    "race",
    "any",
    "withResolvers",
    "try",
];
