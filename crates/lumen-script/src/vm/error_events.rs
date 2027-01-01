//! Exceptions no script caught and promises rejected without a handler, as the page sees them:
//! the `error` event and `window.onerror`, `unhandledrejection` and `rejectionhandled`.
//!
//! The page may cancel the event, which says it dealt with the error; otherwise the error is
//! logged as before. While an `error` event is being delivered, further exceptions are only
//! logged, so a handler that throws does not call itself forever.

use super::*;

/// How many times one checkpoint tells the page about rejections. Handlers that reject more
/// promises hear about those in the next one.
const REJECTION_ROUNDS: usize = 8;

/// Where the code of a script came from, for `error` events.
#[derive(Debug, Clone, Default)]
pub(super) struct ScriptSource {
    /// Its address, or that of the document for inline scripts.
    pub(super) url: Arc<str>,
    /// Another origin's script: the page may not read what its errors say (HTML Standard,
    /// "muted errors").
    muted: bool,
}

/// The part of the built-in library the engine calls: functions the prelude leaves in an
/// object that pages never see.
pub(super) const LIBRARY_GLOBAL: &str = "__lib_host";

impl ScriptContext {
    /// Gives the prelude the object it leaves its functions for the engine in, with
    /// [`Self::library_request`] as `request`.
    pub(super) fn offer_library(&mut self) -> Result<(), LumenError> {
        let request = self.functions.len();
        self.functions
            .push(CallableFn::Host(HostBuiltin::GlobalFn("hostRequest")));
        let library =
            self.alloc_plain_object(vec![("request".to_owned(), ScriptValue::Function(request))])?;
        if let Some(global) = self.scopes.first() {
            global.insert(LIBRARY_GLOBAL.to_owned().into(), library);
        }
        Ok(())
    }

    /// Takes that object away from the global scope before a page's script runs.
    pub(super) fn keep_library(&mut self) {
        self.library = self
            .scopes
            .first()
            .and_then(|global| global.remove(LIBRARY_GLOBAL));
    }

    fn library_function(&self, name: &str) -> Option<usize> {
        let Some(ScriptValue::ObjectRef(id)) = self.library else {
            return None;
        };
        match self.plain_objects.get(id)?.find_entry(name) {
            Some((_, ScriptValue::Function(function))) => Some(*function),
            _ => None,
        }
    }

    /// Whether `test` is the built-in `Function.prototype[Symbol.hasInstance]`, which does
    /// what `instanceof` does without a custom one.
    pub(super) fn is_ordinary_has_instance(&self, test: &StaticMember) -> bool {
        matches!(test, StaticMember::Value(ScriptValue::Function(id))
            if self.library_function("hasInstance") == Some(*id))
    }

    /// Calls a function of the built-in library. `undefined` when the library failed to load.
    pub(super) fn call_library(
        &mut self,
        doc: &mut Document,
        name: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<ScriptValue, EvalAbort> {
        match self.library_function(name) {
            Some(function) => self.call_user_fn(doc, function, args, fuel, depth, None),
            None => Ok(ScriptValue::Undefined),
        }
    }

    /// Whether `value` is an instance of the library's own `name`, whatever the page did to
    /// the global of that name.
    pub(super) fn is_library_instance(&self, value: &ScriptValue, name: &str) -> bool {
        let (Some(class), Some(wanted)) = (self.object_class(value), self.library_function(name))
        else {
            return false;
        };
        self.class_chain_contains(class, wanted)
    }

    /// Says where the next script that runs came from: an address relative to the document.
    /// Without it, the script is taken for the document's own.
    pub fn set_next_script_source(&mut self, src: &str) {
        let resolved = resolve_url(src, None, &self.location_href, self.limits.max_url_bytes);
        self.next_script_source = Some(match resolved {
            Ok(url) => ScriptSource {
                // A script is fetched without CORS even when its element asks for it, so
                // `crossorigin` does not unmute its errors.
                muted: url.href.starts_with("http") && url.origin != self.origin,
                url: url.href.as_str().into(),
            },
            Err(_) => ScriptSource {
                url: "".into(),
                muted: true,
            },
        });
    }

    /// Makes code compiled from text (`eval`) belong to the script that runs it.
    pub(super) fn inherit_script_source(&mut self) {
        if self.next_script_source.is_none() {
            self.next_script_source = self
                .active_origins
                .last()
                .and_then(|origin| self.script_sources.get(origin.script as usize))
                .cloned();
        }
    }

    pub(super) fn own_script_source(&self) -> ScriptSource {
        ScriptSource {
            url: self.location_href.as_str().into(),
            muted: false,
        }
    }

    fn is_muted(&self, script: Option<u32>) -> bool {
        script
            .and_then(|script| self.script_sources.get(script as usize))
            .is_some_and(|source| source.muted)
    }

    /// The script a function was written in.
    pub(super) fn function_script(&self, function: usize) -> Option<u32> {
        self.function_origin(function).map(|origin| origin.script)
    }

    pub(super) fn function_origin(&self, function: usize) -> Option<CodeOrigin> {
        let mut id = function;
        for _ in 0..16 {
            match self.functions.get(id)? {
                CallableFn::User { origin, .. } => return Some(*origin),
                CallableFn::Bound { target, .. } => id = *target,
                CallableFn::Class(def) => id = def.constructor?,
                CallableFn::Host(_) => return None,
            }
        }
        None
    }

    /// Tells the page about an exception that left `script`. `Ok` when the page cancelled the
    /// event; otherwise the exception is given back, for the caller to log.
    pub(super) fn report_uncaught(
        &mut self,
        doc: &mut Document,
        abort: EvalAbort,
        script: Option<u32>,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<(), EvalAbort> {
        if self.reporting_exception || !self.window_listens(doc, "error") {
            return Err(abort);
        }
        let value = match &abort {
            EvalAbort::JsThrow(value) => value.clone(),
            // Running out of a budget is not an exception of the script.
            EvalAbort::Lumen(err) => match self.caught_error(err) {
                Some(value) => value,
                None => return Err(abort),
            },
        };
        let text = format_js_exception(self, &value);
        if !self.fire_error_event(doc, &value, &text, script, fuel, depth) {
            return Err(abort);
        }
        let _logged = record(
            ErrorTier::Low,
            Subsystem::Script,
            "SCRIPT_ERROR_HANDLED",
            format!("the page handled an uncaught exception: {text}"),
        );
        Ok(())
    }

    /// Fires `error` at the window; `true` when the page cancelled it.
    fn fire_error_event(
        &mut self,
        doc: &mut Document,
        value: &ScriptValue,
        text: &str,
        script: Option<u32>,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> bool {
        let args = if self.is_muted(script) {
            let nowhere = ScriptValue::Number(0.0);
            vec![
                ScriptValue::String("Script error.".into()),
                ScriptValue::String("".into()),
                nowhere.clone(),
                nowhere,
                ScriptValue::Null,
            ]
        } else {
            let url = script
                .and_then(|script| self.script_sources.get(script as usize))
                .map_or_else(
                    || self.location_href.clone(),
                    |source| source.url.to_string(),
                );
            let (line, column) = line_and_column(text).unwrap_or((0, 0));
            vec![
                ScriptValue::String(format!("Uncaught {text}").into()),
                ScriptValue::String(url.into()),
                ScriptValue::Number(f64::from(line)),
                ScriptValue::Number(f64::from(column)),
                value.clone(),
            ]
        };
        self.reporting_exception = true;
        let prevented = self.fire_window_event(doc, "errorEvent", args, fuel, depth);
        self.reporting_exception = false;
        prevented
    }

    /// Whether the window hears about `event`.
    fn window_listens(&self, doc: &Document, event: &str) -> bool {
        let root = doc.root();
        if self
            .listeners
            .iter()
            .any(|l| l.node_id == root && l.window && l.event_type == event)
        {
            return true;
        }
        let name = format!("on{event}");
        matches!(self.global_var(&name), Some(ScriptValue::Function(_)))
            || (event == "error" && self.body_handles(doc, &name))
    }

    /// Makes an event with the library function `make` and dispatches it at the window. `true`
    /// when the page cancelled it.
    fn fire_window_event(
        &mut self,
        doc: &mut Document,
        make: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> bool {
        let fired = self
            .call_library(doc, make, args, fuel, depth)
            .and_then(|event| {
                if matches!(event, ScriptValue::Undefined) {
                    return Ok(ScriptValue::Bool(true));
                }
                self.dispatch_at_window(doc, &[event], fuel, depth, None)
            });
        match fired {
            Ok(allowed) => allowed == ScriptValue::Bool(false),
            Err(abort) => {
                lumen_error::report_error(&abort_to_lumen_error(self, abort));
                false
            }
        }
    }

    /// The arguments of `window.onerror` for `event`, which differ from those of other handlers
    /// when it is an `ErrorEvent`.
    pub(super) fn window_error_args(
        &self,
        doc: &Document,
        event: &ScriptValue,
    ) -> Result<Option<Vec<ScriptValue>>, LumenError> {
        if !self.is_library_instance(event, "ErrorEvent") {
            return Ok(None);
        }
        ["message", "filename", "lineno", "colno", "error"]
            .iter()
            .map(|name| self.get_member_value(doc, event, name))
            .collect::<Result<Vec<_>, _>>()
            .map(Some)
    }

    /// Notes that `promise_id` was rejected by the code running now, or by the function that
    /// just failed.
    pub(super) fn is_rejection_muted(&mut self) -> bool {
        let failed = self.failed_script.take();
        let script = self
            .active_origins
            .last()
            .map(|origin| origin.script)
            .or(failed)
            .or(Some(self.current_script));
        self.is_muted(script)
    }

    /// Tells the page about the promises left rejected without a handler, and about those that
    /// got one late. Logs the ones it does not cancel. Returns whether any script ran.
    fn notify_rejections(&mut self, doc: &mut Document, fuel: &mut BudgetCounter) -> bool {
        let mut rejected = Vec::new();
        for (id, entry) in self.promises.iter_mut().enumerate() {
            if !entry.handled && !entry.reported_unhandled {
                if let PromiseStatus::Rejected(reason) = &entry.status {
                    entry.reported_unhandled = true;
                    rejected.push((id, reason.clone(), entry.muted));
                }
            }
        }
        let mut ran = false;
        for id in std::mem::take(&mut self.late_handled) {
            let Some(PromiseStatus::Rejected(reason)) =
                self.promises.get(id).map(|entry| entry.status.clone())
            else {
                continue;
            };
            if self.window_listens(doc, "rejectionhandled") {
                ran = true;
                self.fire_rejection_event(doc, "rejectionhandled", id, reason, fuel);
            }
        }
        for (id, reason, muted) in rejected {
            // A handler of an earlier one may have dealt with it.
            if self.promises.get(id).is_some_and(|entry| entry.handled) {
                continue;
            }
            let text = crate::dom_api::console_text(self, &reason);
            if !muted && self.window_listens(doc, "unhandledrejection") {
                ran = true;
                if self.fire_rejection_event(doc, "unhandledrejection", id, reason, fuel) {
                    let _logged = record(
                        ErrorTier::Low,
                        Subsystem::Script,
                        "SCRIPT_REJECTION_HANDLED",
                        format!("the page handled an unhandled promise rejection: {text}"),
                    );
                    continue;
                }
            }
            let _logged = record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_UNHANDLED_REJECTION",
                format!("unhandled promise rejection: {text}"),
            );
        }
        ran
    }

    fn fire_rejection_event(
        &mut self,
        doc: &mut Document,
        name: &str,
        promise: usize,
        reason: ScriptValue,
        fuel: &mut BudgetCounter,
    ) -> bool {
        let args = vec![
            ScriptValue::String(name.to_owned().into()),
            make_arena_promise_object(promise),
            reason,
        ];
        self.fire_window_event(doc, "rejectionEvent", args, fuel, 0)
    }

    /// Runs the queued microtasks at the end of a task, then tells the page about promises
    /// rejected without a handler.
    pub(super) fn drain_microtasks_and_observers(
        &mut self,
        doc: &mut Document,
        fuel: &mut BudgetCounter,
        micro_budget: &mut BudgetCounter,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<usize, LumenError> {
        let mut count = 0usize;
        for _ in 0..REJECTION_ROUNDS {
            count = count.saturating_add(self.run_queued_microtasks(
                doc,
                fuel,
                micro_budget,
                event_state.as_deref_mut(),
            )?);
            // The handlers of one promise do not tell about the next; this loop does.
            if std::mem::replace(&mut self.telling_rejections, true) {
                return Ok(count);
            }
            let ran = self.notify_rejections(doc, fuel);
            self.telling_rejections = false;
            if !ran {
                return Ok(count);
            }
        }
        self.run_queued_microtasks(doc, fuel, micro_budget, event_state)
            .map(|ran| count.saturating_add(ran))
    }
}

/// The `(line L:C)` of a syntax error's message.
fn line_and_column(message: &str) -> Option<(u32, u32)> {
    let (_, rest) = message.split_once("(line ")?;
    let (place, _) = rest.split_once(')')?;
    let (line, column) = place.split_once(':')?;
    Some((line.parse().ok()?, column.parse().ok()?))
}
