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
        let mut fuel = self.begin_step_budget();
        let mut micro_budget =
            BudgetCounter::new(LimitKind::Microtasks, self.limits.max_microtasks);
        self.drain_microtasks_and_observers(doc, &mut fuel, &mut micro_budget, None)
    }

    pub(super) fn alloc_promise(&mut self, status: PromiseStatus) -> Result<usize, LumenError> {
        let muted = matches!(status, PromiseStatus::Rejected(_)) && self.is_rejection_muted();
        self.alloc_heap(48)?;
        let id = self.promises.len();
        self.promises.push(PromiseEntry {
            status,
            reactions: Vec::new(),
            handled: false,
            reported_unhandled: false,
            locked: false,
            muted,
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
        let muted = !ok && self.is_rejection_muted();
        let Some(entry) = self.promises.get_mut(promise_id) else {
            return Ok(());
        };
        if !matches!(entry.status, PromiseStatus::Pending) {
            return Ok(());
        }
        entry.muted = muted;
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
                if entry.reported_unhandled && !entry.handled {
                    self.late_handled.push(promise_id);
                }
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

    /// Runs the queued microtasks, `MutationObserver` callbacks and inserted scripts until none
    /// is left.
    pub(super) fn run_queued_microtasks(
        &mut self,
        doc: &mut Document,
        fuel: &mut BudgetCounter,
        micro_budget: &mut BudgetCounter,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<usize, LumenError> {
        self.run_queued_microtasks_inner(doc, fuel, micro_budget, event_state, true)
    }

    /// Runs queued microtasks and `MutationObserver` callbacks without executing newly inserted
    /// `<script>` elements, so nested synchronous `dispatchEvent` calls do not fire a script's
    /// `load` handler before the inserting caller returns.
    pub(super) fn run_queued_microtasks_without_scripts(
        &mut self,
        doc: &mut Document,
        fuel: &mut BudgetCounter,
        micro_budget: &mut BudgetCounter,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<usize, LumenError> {
        self.run_queued_microtasks_inner(doc, fuel, micro_budget, event_state, false)
    }

    fn run_queued_microtasks_inner(
        &mut self,
        doc: &mut Document,
        fuel: &mut BudgetCounter,
        micro_budget: &mut BudgetCounter,
        mut event_state: Option<&mut EventRuntimeState>,
        run_scripts: bool,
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
            if run_scripts && self.has_pending_scripts() {
                progressed = true;
                self.run_inserted_scripts(doc);
            }
            if !progressed {
                break;
            }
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
        if let Some(id) = reaction.coroutine {
            return self.resume_awaiting(
                doc,
                id,
                task.settled_ok,
                task.settled_value,
                fuel,
                event_state,
            );
        }
        if let Some(then) = reaction.then_method {
            let resolve = self.functions.len();
            self.functions
                .push(CallableFn::Host(HostBuiltin::PromiseResolve(
                    reaction.child_promise_id,
                )));
            let reject = self.functions.len();
            self.functions
                .push(CallableFn::Host(HostBuiltin::PromiseReject(
                    reaction.child_promise_id,
                )));
            let result = self.call_user_fn_with_this(
                doc,
                then,
                vec![
                    ScriptValue::Function(resolve),
                    ScriptValue::Function(reject),
                ],
                Some(task.settled_value),
                fuel,
                0,
                event_state,
            );
            return match result {
                Ok(_) => Ok(()),
                Err(abort) => self.reject_with_abort(reaction.child_promise_id, abort),
            };
        }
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
                Err(abort) => self.reject_with_abort(reaction.child_promise_id, abort)?,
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

        if reaction.is_callback {
            let result = self.call_user_fn(doc, fn_id, Vec::new(), fuel, 0, event_state);
            let script = self.function_script(fn_id);
            return self
                .report_callback_result(doc, "microtask", result, script, fuel, 0)
                .map_err(|abort| abort_to_lumen_error(self, abort));
        }
        let call_res =
            self.call_user_fn(doc, fn_id, vec![task.settled_value], fuel, 0, event_state);
        match call_res {
            Ok(next_val) => self.resolve_promise_with(reaction.child_promise_id, next_val)?,
            Err(abort) => self.reject_with_abort(reaction.child_promise_id, abort)?,
        }
        Ok(())
    }

    /// Rejects a promise with what a script threw; an error scripts cannot catch is passed on.
    pub(super) fn reject_with_abort(
        &mut self,
        promise_id: usize,
        abort: EvalAbort,
    ) -> Result<(), LumenError> {
        let reason = match abort {
            EvalAbort::JsThrow(value) => value,
            EvalAbort::Lumen(err) => match self.caught_error(&err) {
                Some(value) => value,
                None => return Err(err),
            },
        };
        self.settle_promise(promise_id, false, reason)
    }

    /// The `then` method of a value that is not a promise of this engine but works like one.
    fn then_method(&self, value: &ScriptValue) -> Option<usize> {
        let method = match value {
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("instance") => {
                host_usize_field(pairs, "__lumen_instance_id")
                    .map(|id| self.instance_property(id, "then"))
            }
            ScriptValue::ObjectRef(id) => {
                let mut current = Some(*id);
                let mut found = None;
                for _ in 0..64 {
                    let Some(id) = current else {
                        break;
                    };
                    found = self
                        .plain_objects
                        .get(id)
                        .and_then(|pairs| pairs.iter().find(|(key, _)| key == "then"))
                        .map(|(_, method)| method.clone())
                        .or_else(|| {
                            let class = self.object_class(&ScriptValue::ObjectRef(id))?;
                            self.fn_prototype_raw_property(class, "then")
                        });
                    current = match self.object_prototypes.get(&id) {
                        Some(ScriptValue::ObjectRef(parent)) if found.is_none() => Some(*parent),
                        _ => None,
                    };
                }
                found
            }
            _ => None,
        };
        match method {
            Some(ScriptValue::Function(id)) => Some(id),
            _ => None,
        }
    }

    /// Returns the arena promise that stands for `item` (`Promise.resolve(item)`).
    pub(super) fn promise_for_value(&mut self, item: ScriptValue) -> Result<usize, LumenError> {
        // An instance of a class that extends `Promise` settles with the promise behind it.
        if let Some(pid) = self.native_base(&item).as_ref().and_then(arena_promise_id) {
            return Ok(pid);
        }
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
        if self.then_method(&item).is_some() {
            let promise = self.alloc_promise(PromiseStatus::Pending)?;
            self.resolve_promise_with(promise, item)?;
            return Ok(promise);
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
                    let err = self.aggregate_error(Vec::new(), "All promises were rejected")?;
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
                    child_promise_id: child,
                    ..PromiseReaction::default()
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
            CombinatorMode::SettledFulfilled => ScriptValue::Object(
                vec![
                    ("status".into(), ScriptValue::String("fulfilled".into())),
                    ("value".into(), value),
                ]
                .into(),
            ),
            CombinatorMode::SettledRejected => ScriptValue::Object(
                vec![
                    ("status".into(), ScriptValue::String("rejected".into())),
                    ("reason".into(), value),
                ]
                .into(),
            ),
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
            let err = self.aggregate_error(values, "All promises were rejected")?;
            self.settle_promise(result, false, err)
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
        if self
            .promises
            .get(promise_id)
            .is_some_and(|entry| entry.locked)
        {
            return Ok(());
        }
        let value = match self.native_base(&value) {
            Some(base) if arena_promise_id(&base).is_some() => base,
            _ => value,
        };
        if let Some((ok, resolved)) = self.inspect_settled_promise(&value) {
            if let Some(entry) = arena_promise_id(&value).and_then(|id| self.promises.get_mut(id)) {
                entry.handled = true;
            }
            self.settle_promise(promise_id, ok, resolved)
        } else if let Some(inner_pid) = arena_promise_id(&value) {
            if inner_pid == promise_id {
                let err =
                    self.error_value("TypeError", "a promise cannot be resolved with itself")?;
                return self.settle_promise(promise_id, false, err);
            }
            self.follow_promise(promise_id, inner_pid)
        } else if let Some(then) = self.then_method(&value) {
            let inner = self.alloc_promise(PromiseStatus::Pending)?;
            self.follow_promise(promise_id, inner)?;
            self.enqueue_microtask(Microtask {
                reaction: PromiseReaction {
                    child_promise_id: inner,
                    then_method: Some(then),
                    ..PromiseReaction::default()
                },
                settled_ok: true,
                settled_value: value,
            })
        } else {
            self.settle_promise(promise_id, true, value)
        }
    }

    /// Makes a promise settle as `inner` does, whatever else is done to it.
    fn follow_promise(&mut self, promise_id: usize, inner: usize) -> Result<(), LumenError> {
        if let Some(entry) = self.promises.get_mut(promise_id) {
            entry.locked = true;
        }
        self.attach_promise_reaction(
            inner,
            PromiseReaction {
                child_promise_id: promise_id,
                ..PromiseReaction::default()
            },
        )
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
            Err(abort) => self.reject_with_abort(pid, abort)?,
        }
        Ok(make_arena_promise_object(pid))
    }
}

impl ScriptContext {
    /// `Promise.prototype.then` / `catch` / `finally` with `SpeciesConstructor(this, %Promise%)`.
    /// Fast-paths plain native promises with no own `constructor` override.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn promise_reaction_with_species(
        &mut self,
        doc: &mut Document,
        receiver: &ScriptValue,
        pid: usize,
        on_fulfilled: Option<usize>,
        on_rejected: Option<usize>,
        on_finally: Option<usize>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let is_plain_native = matches!(
            receiver,
            ScriptValue::Object(pairs)
                if host_object_tag(pairs) == Some("arena_promise")
                    && !pairs.iter().any(|(k, _)| k == "constructor")
        );
        let species_ctor = if is_plain_native {
            None
        } else {
            let ctor = self.read_script_property(
                doc,
                receiver,
                &ReceiverKey::Named("constructor"),
                fuel,
                call_depth,
                event_state.as_deref_mut(),
            )?;
            match ctor {
                ScriptValue::Undefined => None,
                ScriptValue::Function(id) if id == self.host_fns.promise => None,
                ScriptValue::Object(_) | ScriptValue::ObjectRef(_) | ScriptValue::Function(_) => {
                    let species = self.read_script_property(
                        doc,
                        &ctor,
                        &ReceiverKey::Named("@@species"),
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?;
                    match species {
                        ScriptValue::Undefined | ScriptValue::Null => None,
                        ScriptValue::Function(id) if id == self.host_fns.promise => None,
                        ScriptValue::Function(id) => Some(id),
                        _ => {
                            return Err(self.method_type_error(
                                "Promise SpeciesConstructor: Symbol.species is not a constructor"
                                    .to_string(),
                            ));
                        }
                    }
                }
                _ => {
                    return Err(self.method_type_error(
                        "Promise SpeciesConstructor: constructor is not an object".to_string(),
                    ));
                }
            }
        };

        let child_id = self.alloc_promise(PromiseStatus::Pending)?;
        let Some(species_fn) = species_ctor else {
            self.attach_promise_reaction(
                pid,
                PromiseReaction {
                    on_fulfilled,
                    on_rejected,
                    on_finally,
                    child_promise_id: child_id,
                    ..PromiseReaction::default()
                },
            )?;
            return Ok(make_arena_promise_object(child_id));
        };

        // `NewPromiseCapability(species_fn)`: construct with an executor that captures
        // `(resolve, reject)`, popping the transient capture slot even if construction throws.
        let slot = self.promise_capability_captures.len();
        self.promise_capability_captures
            .push((ScriptValue::Undefined, ScriptValue::Undefined));
        let exec_fn = self.functions.len();
        self.functions
            .push(CallableFn::Host(HostBuiltin::PromiseCapabilityCapture(
                slot,
            )));
        let constructed = self.construct_function(
            doc,
            species_fn,
            vec![ScriptValue::Function(exec_fn)],
            fuel,
            call_depth,
            event_state,
        );
        let captured = self
            .promise_capability_captures
            .pop()
            .unwrap_or((ScriptValue::Undefined, ScriptValue::Undefined));
        let result_obj = constructed?;
        let (ScriptValue::Function(cap_resolve), ScriptValue::Function(cap_reject)) = captured
        else {
            return Err(self.method_type_error(
                "Promise capability resolve or reject function is not callable".to_string(),
            ));
        };

        self.attach_promise_reaction(
            pid,
            PromiseReaction {
                on_fulfilled,
                on_rejected,
                on_finally,
                child_promise_id: child_id,
                ..PromiseReaction::default()
            },
        )?;
        let sink_id = self.alloc_promise(PromiseStatus::Pending)?;
        self.attach_promise_reaction(
            child_id,
            PromiseReaction {
                on_fulfilled: Some(cap_resolve),
                on_rejected: Some(cap_reject),
                child_promise_id: sink_id,
                ..PromiseReaction::default()
            },
        )?;
        Ok(result_obj)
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
