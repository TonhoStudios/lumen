//! `MessageChannel`: two linked ports whose `postMessage` delivers to the other port.
//!
//! A message is delivered as a task (a zero-delay timer), after the current script and its
//! microtasks, to the receiving port's `onmessage` handler and its `message` listeners, with
//! `event.data` set to the value posted (shared, not cloned). React's scheduler posts to a
//! channel to run its work, so without delivery React applications never render.

use lumen_dom::Document;
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, BudgetCounter, LimitKind};

use super::{EvalAbort, ScheduledTimer, ScriptContext, ScriptValue};

const PEER_KEY: &str = "__lumen_port_peer";
const LISTENERS_KEY: &str = "__lumen_port_listeners";

impl ScriptContext {
    /// `new MessageChannel()`.
    pub(super) fn construct_message_channel(&mut self) -> Result<ScriptValue, LumenError> {
        let port1 = self.alloc_port()?;
        let port2 = self.alloc_port()?;
        if let (ScriptValue::ObjectRef(id1), ScriptValue::ObjectRef(id2)) = (&port1, &port2) {
            self.set_plain_property(*id1, PEER_KEY, port2.clone())?;
            self.set_plain_property(*id2, PEER_KEY, port1.clone())?;
        }
        self.alloc_plain_object(vec![
            ("port1".to_string(), port1),
            ("port2".to_string(), port2),
        ])
    }

    fn alloc_port(&mut self) -> Result<ScriptValue, LumenError> {
        let post = self.host_fns.port_post_message;
        let add = self.host_fns.port_add_listener;
        let remove = self.host_fns.port_remove_listener;
        let noop = self.host_fns.port_noop;
        let listeners = ScriptValue::Array(Vec::new().into());
        self.alloc_plain_object(vec![
            ("onmessage".to_string(), ScriptValue::Null),
            ("onmessageerror".to_string(), ScriptValue::Null),
            ("postMessage".to_string(), ScriptValue::Function(post)),
            ("addEventListener".to_string(), ScriptValue::Function(add)),
            (
                "removeEventListener".to_string(),
                ScriptValue::Function(remove),
            ),
            ("start".to_string(), ScriptValue::Function(noop)),
            ("close".to_string(), ScriptValue::Function(noop)),
            (LISTENERS_KEY.to_string(), listeners),
        ])
    }

    fn port_field(&self, port: &ScriptValue, key: &str) -> Option<ScriptValue> {
        let ScriptValue::ObjectRef(id) = port else {
            return None;
        };
        self.plain_objects
            .get(*id)?
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
    }

    /// `port.postMessage(data)`: queues delivery of `data` to the other port.
    pub(super) fn port_post_message(
        &mut self,
        port: Option<ScriptValue>,
        data: ScriptValue,
    ) -> Result<ScriptValue, LumenError> {
        let Some(peer) = port.and_then(|port| self.port_field(&port, PEER_KEY)) else {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                "postMessage called on something that is not a MessagePort",
            ));
        };
        check_limit(
            LimitKind::PendingTimers,
            self.timers.len().saturating_add(1),
            self.limits.max_pending_timers,
        )
        .map_err(|violation| {
            record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                format!("MessagePort.postMessage: {violation}"),
            )
        })?;
        let deliver = self.host_fns.port_deliver;
        let id = self.next_timer_id;
        self.next_timer_id = self.next_timer_id.saturating_add(1);
        self.timers.push(ScheduledTimer {
            id,
            fn_id: deliver,
            due_ms: self.virtual_time_ms,
            is_raf: false,
            nesting: 0,
            interval_ms: None,
            args: vec![peer, data],
        });
        Ok(ScriptValue::Undefined)
    }

    /// `port.addEventListener("message", fn)` and `removeEventListener`.
    pub(super) fn port_listener(
        &mut self,
        port: Option<ScriptValue>,
        args: &[ScriptValue],
        remove: bool,
    ) -> ScriptValue {
        let is_message = args
            .first()
            .is_some_and(|kind| kind.to_js_string() == "message");
        let (Some(ScriptValue::Array(list)), Some(ScriptValue::Function(listener))) = (
            port.and_then(|port| self.port_field(&port, LISTENERS_KEY)),
            args.get(1),
        ) else {
            return ScriptValue::Undefined;
        };
        if !is_message {
            return ScriptValue::Undefined;
        }
        let mut items = list.items();
        let present = items
            .iter()
            .position(|item| matches!(item, ScriptValue::Function(id) if id == listener));
        match (remove, present) {
            (true, Some(index)) => {
                items.remove(index);
            }
            (false, None) => items.push(ScriptValue::Function(*listener)),
            _ => {}
        }
        ScriptValue::Undefined
    }

    /// The task `postMessage` queued: runs `onmessage`, then the `message` listeners.
    pub(super) fn port_deliver(
        &mut self,
        doc: &mut Document,
        args: &[ScriptValue],
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<ScriptValue, EvalAbort> {
        let port = args.first().cloned().unwrap_or(ScriptValue::Undefined);
        let data = args.get(1).cloned().unwrap_or(ScriptValue::Undefined);
        let event = self.alloc_plain_object(vec![
            ("type".to_string(), ScriptValue::String("message".into())),
            ("data".to_string(), data),
            ("target".to_string(), port.clone()),
            ("currentTarget".to_string(), port.clone()),
            (
                "origin".to_string(),
                ScriptValue::String(String::new().into()),
            ),
            ("ports".to_string(), ScriptValue::Array(Vec::new().into())),
        ])?;
        let mut handlers = Vec::new();
        if let Some(ScriptValue::Function(id)) = self.port_field(&port, "onmessage") {
            handlers.push(id);
        }
        if let Some(ScriptValue::Array(list)) = self.port_field(&port, LISTENERS_KEY) {
            handlers.extend(list.snapshot().into_iter().filter_map(|item| match item {
                ScriptValue::Function(id) => Some(id),
                _ => None,
            }));
        }
        for handler in handlers {
            self.call_user_fn_with_this(
                doc,
                handler,
                vec![event.clone()],
                Some(port.clone()),
                fuel,
                depth,
                None,
            )?;
        }
        Ok(ScriptValue::Undefined)
    }
}
