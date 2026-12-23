//! Document readiness for the initial script batch.

use super::{
    abort_to_lumen_error, make_document_object, make_window_object, BudgetCounter, Document,
    LimitKind, LumenError, ScriptContext, ScriptValue,
};

#[derive(Debug, Clone, Default)]
pub(super) struct Readiness {
    pub(super) started: bool,
    pub(super) complete: bool,
    listeners: Vec<(bool, String, usize)>,
    pub(crate) change_handler: Option<usize>,
}

impl Readiness {
    /// Every function this state keeps for later: listeners and the change handler.
    pub(super) fn function_ids(&self) -> impl Iterator<Item = usize> + '_ {
        self.listeners
            .iter()
            .map(|(_, _, id)| *id)
            .chain(self.change_handler)
    }
}

impl ScriptContext {
    pub(crate) fn change_handler(&self) -> ScriptValue {
        self.readiness
            .change_handler
            .map_or(ScriptValue::Null, ScriptValue::Function)
    }

    pub(crate) fn set_change_handler(&mut self, value: ScriptValue) {
        self.readiness.change_handler = match value {
            ScriptValue::Function(id) => Some(id),
            _ => None,
        };
    }

    pub(crate) fn ready_state(&self) -> &'static str {
        if self.readiness.complete {
            "complete"
        } else if self.readiness.started {
            "interactive"
        } else {
            "loading"
        }
    }

    pub(crate) fn document_listener(
        &mut self,
        doc: &Document,
        window: bool,
        remove: bool,
        args: &[ScriptValue],
    ) -> Result<(), LumenError> {
        let Some(listener) = args.get(1) else {
            return Ok(());
        };
        let name = args[0].to_js_string().to_ascii_lowercase();
        if name.is_empty() {
            return Ok(());
        }
        if !matches!(
            name.as_str(),
            "domcontentloaded" | "readystatechange" | "load"
        ) {
            if remove {
                self.unregister_listener(doc.root(), &name, listener, window);
            } else if let Some(id) = self.listener_callback(doc, listener)? {
                let once = match args.get(2) {
                    Some(options @ (ScriptValue::Object(_) | ScriptValue::ObjectRef(_))) => {
                        self.get_member_value(doc, options, "once")?.is_truthy()
                    }
                    _ => false,
                };
                self.register_listener_with(doc.root(), name, id, once, window);
            }
            return Ok(());
        }
        let Some(id) = self.listener_callback(doc, listener)? else {
            return Ok(());
        };
        let key = (window, name, id);
        if remove {
            self.readiness.listeners.retain(|e| e != &key);
        } else if !self.readiness.listeners.contains(&key) {
            self.alloc_heap(48 + key.1.len())?;
            self.readiness.listeners.push(key);
        }
        Ok(())
    }

    /// Delivers readiness notifications once, before running scheduled tasks.
    pub fn finish_document(&mut self, doc: &mut Document) -> Vec<LumenError> {
        // A document that has never run a script has no script callbacks to dispatch.
        // Defer parsing the built-in library until a real script task runs on its stack.
        if !self.prelude_loaded
            && self.readiness.listeners.is_empty()
            && self.readiness.change_handler.is_none()
            && !matches!(self.global_var("onload"), Some(ScriptValue::Function(_)))
            && !self.body_handles_load(doc)
        {
            self.readiness.started = true;
            self.readiness.complete = true;
            return self.take_inserted_script_errors();
        }
        self.enter_script_task(doc);
        let errors = self.finish_document_task(doc);
        self.leave_script_task();
        errors
    }

    fn finish_document_task(&mut self, doc: &mut Document) -> Vec<LumenError> {
        if self.readiness.started {
            return Vec::new();
        }
        self.readiness.started = true;
        let mut errors = Vec::new();
        let mut fuel = self.begin_step_budget();
        let mut micro = BudgetCounter::new(LimitKind::Microtasks, self.limits.max_microtasks);
        for (name, window, complete) in [
            ("readystatechange", false, false),
            ("DOMContentLoaded", false, false),
            ("DOMContentLoaded", true, false),
            ("readystatechange", false, true),
            ("load", true, true),
        ] {
            self.readiness.complete = complete;
            let mut handlers: Vec<_> = self
                .readiness
                .listeners
                .iter()
                .filter(|(w, n, _)| *w == window && n.eq_ignore_ascii_case(name))
                .map(|(_, _, id)| (*id, false))
                .collect();
            if name == "load" {
                if let Some(id) = self.window_handler(doc, "load", &mut fuel, 0) {
                    handlers.push((id, true));
                }
            } else if name == "readystatechange" {
                if let Some(id) = self.readiness.change_handler {
                    handlers.push((id, true));
                }
            }
            for (id, attribute) in handlers {
                if !attribute
                    && !self
                        .readiness
                        .listeners
                        .iter()
                        .any(|(w, n, f)| *w == window && *f == id && n.eq_ignore_ascii_case(name))
                {
                    continue;
                }
                let receiver = if window {
                    make_window_object()
                } else {
                    make_document_object()
                };
                let event = ScriptValue::Object(
                    vec![
                        ("type".into(), ScriptValue::String(name.into())),
                        ("target".into(), make_document_object()),
                        ("currentTarget".into(), receiver.clone()),
                        (
                            "bubbles".into(),
                            ScriptValue::Bool(name == "DOMContentLoaded"),
                        ),
                        ("cancelable".into(), ScriptValue::Bool(false)),
                    ]
                    .into(),
                );
                let called = self.call_user_fn_with_this(
                    doc,
                    id,
                    vec![event],
                    Some(receiver),
                    &mut fuel,
                    0,
                    None,
                );
                let script = self.function_script(id);
                let result = match called {
                    Ok(_) => Ok(()),
                    Err(abort) => self.report_uncaught(doc, abort, script, &mut fuel, 0),
                }
                .map_err(|abort| abort_to_lumen_error(self, abort))
                .and_then(|()| {
                    self.drain_microtasks_and_observers(doc, &mut fuel, &mut micro, None)
                });
                if let Err(error) = result {
                    let stop = error.code != "SCRIPT_UNCAUGHT_THROW";
                    errors.push(error);
                    if stop {
                        self.readiness.complete = true;
                        return errors;
                    }
                }
            }
        }
        errors.extend(self.take_inserted_script_errors());
        errors
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_limits::ResourceLimits;

    #[test]
    fn scriptless_document_defers_prelude_and_finishes_once() {
        let _logs = lumen_error::ScopedThreadLogDir::new_temp("scriptless_ready");
        let limits = ResourceLimits::strict_for_tests();
        let mut ctx = ScriptContext::new(limits);
        let mut doc = Document::new(limits);
        assert!(ctx.finish_document(&mut doc).is_empty());
        assert!(!ctx.prelude_loaded);
        assert_eq!(
            ctx.eval_script(
                &mut doc,
                "var calls=0; window.onload=function(){calls++}; document.readyState"
            )
            .unwrap(),
            ScriptValue::String("complete".into())
        );
        assert!(ctx.prelude_loaded);
        assert!(ctx.finish_document(&mut doc).is_empty());
        assert_eq!(
            ctx.eval_script(&mut doc, "calls").unwrap(),
            ScriptValue::Number(0.0)
        );
    }
}
