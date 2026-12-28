//! Event listeners, script events, `AbortSignal` and event dispatch.

use super::*;

impl ScriptContext {
    /// Returns whether any DOM event listeners are currently registered in this context.
    #[must_use]
    pub fn has_listeners(&self) -> bool {
        !self.listeners.is_empty()
    }

    pub(crate) fn alloc_abort_signal(&mut self) -> Result<usize, LumenError> {
        self.alloc_heap(48)?;
        let id = self.abort_signals.len();
        self.abort_signals.push(AbortSignalState {
            aborted: false,
            reason: ScriptValue::Undefined,
            listeners: Vec::new(),
        });
        Ok(id)
    }

    pub(crate) fn abort_signal_state(&self, sig_id: usize) -> Option<&AbortSignalState> {
        self.abort_signals.get(sig_id)
    }

    pub(crate) fn add_abort_listener(
        &mut self,
        sig_id: usize,
        fn_id: usize,
    ) -> Result<(), LumenError> {
        self.alloc_heap(16)?;
        if let Some(sig) = self.abort_signals.get_mut(sig_id) {
            sig.listeners.push(fn_id);
        }
        Ok(())
    }

    pub(crate) fn alloc_script_event(
        &mut self,
        event_type: String,
        bubbles: bool,
        cancelable: bool,
        detail: Option<ScriptValue>,
    ) -> Result<usize, LumenError> {
        if let Some(ref d) = detail {
            self.charge_large_string(d)?;
        }
        self.alloc_heap(
            event_type
                .len()
                .saturating_add(detail.as_ref().map_or(0, estimate_value_bytes))
                .saturating_add(48),
        )?;
        let id = self.script_events.len();
        self.script_events.push(ScriptEventState {
            event_type,
            bubbles,
            cancelable,
            detail,
            target: None,
            target_object: None,
            current_target: None,
            default_prevented: false,
            propagation_stopped: false,
            immediately_stopped: false,
            expandos: Vec::new(),
        });
        Ok(id)
    }

    /// Stores a property a script assigned to an event object.
    pub(crate) fn set_script_event_expando(
        &mut self,
        ev_id: usize,
        prop: &str,
        value: ScriptValue,
    ) -> Result<(), LumenError> {
        let Some(ev) = self.script_events.get_mut(ev_id) else {
            return Ok(());
        };
        if let Some((_, slot)) = ev.expandos.iter_mut().find(|(name, _)| name == prop) {
            *slot = value;
            return Ok(());
        }
        let bytes = prop.len().saturating_add(estimate_value_bytes(&value));
        let large_check = value.clone();
        ev.expandos.push((prop.to_string(), value));
        self.charge_large_string(&large_check)?;
        self.alloc_heap(bytes)
    }

    pub(crate) fn script_event_state(&self, ev_id: usize) -> Option<&ScriptEventState> {
        self.script_events.get(ev_id)
    }

    /// `initEvent` / `initCustomEvent`: sets up an event made by `document.createEvent`.
    /// Like browsers, it does nothing to an event that is being dispatched.
    pub(crate) fn init_script_event(
        &mut self,
        ev_id: usize,
        event_type: String,
        bubbles: bool,
        cancelable: bool,
        detail: Option<ScriptValue>,
    ) -> Result<(), LumenError> {
        let Some(ev) = self.script_events.get(ev_id) else {
            return Ok(());
        };
        if ev.current_target.is_some() {
            return Ok(());
        }
        if let Some(ref d) = detail {
            self.charge_large_string(d)?;
        }
        self.alloc_heap(
            event_type
                .len()
                .saturating_add(detail.as_ref().map_or(0, estimate_value_bytes)),
        )?;
        if let Some(ev) = self.script_events.get_mut(ev_id) {
            ev.event_type = event_type;
            ev.bubbles = bubbles;
            ev.cancelable = cancelable;
            ev.default_prevented = false;
            ev.propagation_stopped = false;
            if detail.is_some() {
                ev.detail = detail;
            }
        }
        Ok(())
    }

    pub(crate) fn prevent_script_event_default(&mut self, ev_id: usize) {
        if let Some(ev) = self.script_events.get_mut(ev_id) {
            if ev.cancelable {
                ev.default_prevented = true;
            }
        }
    }

    pub(crate) fn stop_script_event_propagation(&mut self, ev_id: usize, immediately: bool) {
        if let Some(ev) = self.script_events.get_mut(ev_id) {
            ev.propagation_stopped = true;
            ev.immediately_stopped |= immediately;
        }
    }

    pub(crate) fn register_listener(&mut self, node_id: NodeId, event_type: String, fn_id: usize) {
        self.register_listener_with(node_id, event_type, fn_id, false, false);
    }

    /// Adds a listener unless the same one is already registered (DOM Standard).
    pub(crate) fn register_listener_with(
        &mut self,
        node_id: NodeId,
        event_type: String,
        fn_id: usize,
        once: bool,
        window: bool,
    ) {
        if self.listeners.iter().any(|l| {
            l.node_id == node_id
                && l.event_type == event_type
                && l.fn_id == fn_id
                && l.window == window
        }) {
            return;
        }
        self.listeners.push(RegisteredListener {
            node_id,
            event_type,
            fn_id,
            once,
            window,
        });
    }

    /// The function to call for an event listener argument: a function, or an object's
    /// `handleEvent` method bound to that object. `None` for `null` and other values, which
    /// the DOM Standard ignores.
    pub(crate) fn listener_callback(
        &mut self,
        doc: &Document,
        listener: &ScriptValue,
    ) -> Result<Option<usize>, LumenError> {
        match listener {
            ScriptValue::Function(id) => Ok(Some(*id)),
            ScriptValue::Object(_) | ScriptValue::ObjectRef(_) => {
                if let Some(existing) = self
                    .listeners
                    .iter()
                    .map(|l| l.fn_id)
                    .find(|&id| self.is_listener_binding(id, listener))
                {
                    return Ok(Some(existing));
                }
                let ScriptValue::Function(target) =
                    self.get_member_value(doc, listener, "handleEvent")?
                else {
                    return Ok(None);
                };
                self.alloc_heap(64)?;
                let id = self.functions.len();
                self.functions.push(CallableFn::Bound {
                    target,
                    this_arg: listener.clone(),
                    bound_args: Vec::new(),
                });
                Ok(Some(id))
            }
            _ => Ok(None),
        }
    }

    /// Whether `fn_id` is the binding made for the listener object `listener`.
    pub(super) fn is_listener_binding(&self, fn_id: usize, listener: &ScriptValue) -> bool {
        let ScriptValue::ObjectRef(object) = listener else {
            return false;
        };
        matches!(
            self.functions.get(fn_id),
            Some(CallableFn::Bound {
                this_arg: ScriptValue::ObjectRef(bound),
                bound_args,
                ..
            }) if bound == object && bound_args.is_empty()
        )
    }

    /// Removes the listener `listener` (a function or listener object) for `event_type`.
    pub(crate) fn unregister_listener(
        &mut self,
        node_id: NodeId,
        event_type: &str,
        listener: &ScriptValue,
        window: bool,
    ) {
        let matches = |ctx: &Self, l: &RegisteredListener| {
            l.node_id == node_id
                && l.window == window
                && l.event_type == event_type
                && match listener {
                    ScriptValue::Function(id) => l.fn_id == *id,
                    other => ctx.is_listener_binding(l.fn_id, other),
                }
        };
        if let Some(index) = self.listeners.iter().position(|l| matches(self, l)) {
            self.listeners.remove(index);
        }
    }

    /// The listeners of `event_type` on `node_id`, in registration order; `once` listeners
    /// are removed before they run. With `window_only`, those of `document` are left out.
    pub(super) fn take_listeners(
        &mut self,
        node_id: NodeId,
        event_type: &str,
        window_only: bool,
    ) -> Vec<usize> {
        let wanted = |l: &RegisteredListener| {
            l.node_id == node_id && l.event_type == event_type && (l.window || !window_only)
        };
        let fns = self
            .listeners
            .iter()
            .filter(|l| wanted(l))
            .map(|l| l.fn_id)
            .collect();
        self.listeners.retain(|l| !(l.once && wanted(l)));
        fns
    }

    /// Dispatches `event` from `event.target` bubbling up through ancestor elements, invoking any
    /// registered matching listeners and returning `Ok(true)` if `preventDefault()` was called.
    pub fn dispatch_event(
        &mut self,
        doc: &mut Document,
        event: &ScriptEvent,
    ) -> Result<bool, LumenError> {
        self.enter_script_task(doc);
        let result = self.dispatch_event_task(doc, event);
        self.leave_script_task();
        result
    }

    pub(super) fn dispatch_event_task(
        &mut self,
        doc: &mut Document,
        event: &ScriptEvent,
    ) -> Result<bool, LumenError> {
        let event_type = event.kind.as_str().to_string();
        let event_id = self.next_event_id;
        self.next_event_id = self.next_event_id.saturating_add(1);

        let mut state = EventRuntimeState {
            id: event_id,
            default_prevented: false,
            propagation_stopped: false,
        };
        let mut fuel = self.begin_step_budget();
        let mut micro_budget =
            BudgetCounter::new(LimitKind::Microtasks, self.limits.max_microtasks);

        let mut path = Vec::new();
        let mut cursor = Some(event.target);
        let max_ancestors = doc.node_count();
        for _ in 0..=max_ancestors {
            let Some(cid) = cursor else {
                break;
            };
            path.push(cid);
            if event.kind == super::ScriptEventKind::Toggle {
                // It does not bubble.
                break;
            }
            // Events from the page (clicks, input, ...) are composed: they leave a shadow
            // tree through its root to the host.
            cursor = doc
                .node(cid)
                .and_then(|n| n.parent)
                .or_else(|| doc.shadow_host(cid));
        }

        for current_target in path {
            if state.propagation_stopped {
                break;
            }
            let calls = self.listener_calls(doc, current_target, &event_type, false, &mut fuel, 0);

            for call in calls {
                let evt_obj = make_event_object(
                    event_id,
                    &event_type,
                    event.target,
                    current_target,
                    event.key.as_deref(),
                    event.value.as_deref(),
                );
                let result = self.call_user_fn_with_this(
                    doc,
                    call.fn_id,
                    vec![evt_obj],
                    call.this.clone(),
                    &mut fuel,
                    0,
                    Some(&mut state),
                );
                state.default_prevented |= call.cancels(&result);
                self.report_listener_result(doc, &event_type, result, call.fn_id, &mut fuel, 0)
                    .map_err(|abort| abort_to_lumen_error(self, abort))?;
            }
        }

        let _ = self.drain_microtasks_and_observers(
            doc,
            &mut fuel,
            &mut micro_budget,
            Some(&mut state),
        )?;
        Ok(state.default_prevented)
    }

    pub(super) fn trigger_abort(
        &mut self,
        doc: &mut Document,
        sig_id: usize,
        reason: Option<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(), EvalAbort> {
        let listeners = {
            let Some(sig) = self.abort_signals.get_mut(sig_id) else {
                return Ok(());
            };
            if sig.aborted {
                return Ok(());
            }
            sig.aborted = true;
            sig.reason = match reason {
                Some(r) if !matches!(r, ScriptValue::Undefined) => r,
                _ => ScriptValue::String("AbortError: The operation was aborted".into()),
            };
            sig.listeners.clone()
        };

        let signal_obj = make_abort_signal_object(sig_id);
        for fn_id in listeners {
            self.step_fuel(fuel)?;
            let ev_obj = ScriptValue::Object(
                vec![
                    ("type".to_string(), ScriptValue::String("abort".into())),
                    ("target".to_string(), signal_obj.clone()),
                    ("currentTarget".to_string(), signal_obj.clone()),
                ]
                .into(),
            );
            let _ = self.call_user_fn(
                doc,
                fn_id,
                vec![ev_obj],
                fuel,
                call_depth,
                event_state.as_deref_mut(),
            )?;
        }
        Ok(())
    }

    /// Dispatches an event whose target is the window: only its own listeners and handler run.
    pub(super) fn dispatch_at_window(
        &mut self,
        doc: &mut Document,
        args: &[ScriptValue],
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        self.window_dispatch = true;
        let result =
            self.dispatch_script_event(doc, doc.root(), args, fuel, call_depth, event_state);
        self.window_dispatch = false;
        result
    }

    /// `dispatchEvent` of the host object `pairs`, which is `window` or `document`.
    pub(super) fn dispatch_at_root(
        &mut self,
        doc: &mut Document,
        pairs: &[(String, ScriptValue)],
        args: &[ScriptValue],
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        if host_object_tag(pairs) == Some("window") {
            return self.dispatch_at_window(doc, args, fuel, call_depth, event_state);
        }
        let root = doc.root();
        self.dispatch_script_event(doc, root, args, fuel, call_depth, event_state)
    }

    pub(super) fn dispatch_script_event(
        &mut self,
        doc: &mut Document,
        target: NodeId,
        args: &[ScriptValue],
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let at_window = std::mem::take(&mut self.window_dispatch);
        let given = args.first().cloned().unwrap_or(ScriptValue::Undefined);
        let event = self.native_base(&given).unwrap_or_else(|| given.clone());
        let ev_pairs = match &event {
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("script_event") => pairs,
            other => {
                let given = match other {
                    ScriptValue::Undefined => "nothing".to_string(),
                    ScriptValue::Object(pairs) => host_object_tag(pairs).map_or_else(
                        || "a plain object".to_string(),
                        |tag| format!("a {tag} host object"),
                    ),
                    ScriptValue::ObjectRef(_) => "a script object".to_string(),
                    value => format!("a value of type {}", value.type_of()),
                };
                return Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    format!(
                        "dispatchEvent argument must be an Event object, got {given} {}",
                        self.describe_origin()
                    ),
                )));
            }
        };
        let Some(ev_id) = host_usize_field(ev_pairs, "__lumen_event_id") else {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                "invalid Event handle",
            )));
        };

        let (event_type, bubbles) = {
            let Some(ev) = self.script_events.get_mut(ev_id) else {
                return Ok(ScriptValue::Bool(true));
            };
            ev.target = (!at_window).then_some(target);
            ev.target_object = at_window.then(make_window_object);
            ev.current_target = None;
            ev.propagation_stopped = false;
            ev.immediately_stopped = false;
            (ev.event_type.to_ascii_lowercase(), ev.bubbles)
        };

        let click = if at_window {
            None
        } else {
            self.start_script_click(doc, target, &given, &event_type, bubbles)
        };

        let mut path = Vec::new();
        if bubbles {
            let mut cursor = Some(target);
            let max_ancestors = doc.node_count();
            for _ in 0..=max_ancestors {
                let Some(cid) = cursor else {
                    break;
                };
                path.push(cid);
                cursor = doc.node(cid).and_then(|n| n.parent);
            }
        } else {
            path.push(target);
        }

        for current_target in path {
            if self
                .script_events
                .get(ev_id)
                .is_some_and(|e| e.propagation_stopped)
            {
                break;
            }
            if let Some(ev) = self.script_events.get_mut(ev_id) {
                ev.current_target = (!at_window).then_some(current_target);
            }
            let calls = self.listener_calls(
                doc,
                current_target,
                &event_type,
                at_window,
                fuel,
                call_depth,
            );

            for call in calls {
                self.step_fuel(fuel)?;
                if self.script_event_halted(ev_id) {
                    break;
                }
                // `window.onerror(message, url, line, column, error)` cancels with `true`.
                let error_args = if call.is_window_error {
                    self.window_error_args(doc, &given)?
                } else {
                    None
                };
                let takes_message = error_args.is_some();
                let result = self.call_user_fn_with_this(
                    doc,
                    call.fn_id,
                    error_args.unwrap_or_else(|| vec![given.clone()]),
                    call.this.clone(),
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                );
                let cancels = if takes_message {
                    matches!(result, Ok(ScriptValue::Bool(true)))
                } else {
                    call.cancels(&result)
                };
                if cancels {
                    self.prevent_script_event_default(ev_id);
                }
                self.report_listener_result(
                    doc,
                    &event_type,
                    result,
                    call.fn_id,
                    fuel,
                    call_depth,
                )?;
            }
        }

        if let Some(ev) = self.script_events.get_mut(ev_id) {
            ev.current_target = None;
        }
        if let Some(click) = click {
            let prevented = self
                .script_events
                .get(ev_id)
                .is_some_and(|event| event.default_prevented);
            let result = self
                .finish_click(doc, click, target, prevented, fuel, call_depth)
                .map(|()| ScriptValue::Undefined);
            self.report_callback_result(doc, "click", result, None, fuel, call_depth)?;
        }
        let mut micro_budget =
            BudgetCounter::new(LimitKind::Microtasks, self.limits.max_microtasks);
        // A promise the running script rejected may still get its handler.
        if call_depth == 0 && self.active_origins.is_empty() && !self.reporting_exception {
            self.drain_microtasks_and_observers(doc, fuel, &mut micro_budget, event_state)?;
        } else {
            self.run_queued_microtasks_without_scripts(doc, fuel, &mut micro_budget, event_state)?;
        }

        let default_prevented = self
            .script_events
            .get(ev_id)
            .is_some_and(|e| e.default_prevented);
        Ok(ScriptValue::Bool(!default_prevented))
    }
}
