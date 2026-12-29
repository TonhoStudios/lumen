//! Event handlers: `element.onclick = f`, `onclick="..."` attributes and those of `window` and
//! `document`.
//!
//! A handler assigned by a script is an ordinary property of the node. It also takes a place
//! among the node's listeners ([`HANDLER_SLOT`]), so it runs in the order it was first set. The
//! code of an attribute is compiled the first time it is needed and runs before the listeners.
//! As in browsers, only the events of [`HANDLER_EVENTS`] have handlers.

use super::*;

/// The `fn_id` of a listener that stands for the node's `on<type>` property.
pub(super) const HANDLER_SLOT: usize = usize::MAX;

/// How many different attribute texts keep their compiled function.
const MAX_INLINE_HANDLERS: usize = 4096;

/// Touch events are left out: pages take `ontouchstart` as the sign of a touch screen.
const HANDLER_EVENTS: &[&str] = &[
    "abort",
    "animationcancel",
    "animationend",
    "animationiteration",
    "animationstart",
    "auxclick",
    "beforeinput",
    "beforetoggle",
    "blur",
    "cancel",
    "canplay",
    "canplaythrough",
    "change",
    "click",
    "close",
    "contextmenu",
    "copy",
    "cuechange",
    "cut",
    "dblclick",
    "drag",
    "dragend",
    "dragenter",
    "dragleave",
    "dragover",
    "dragstart",
    "drop",
    "durationchange",
    "emptied",
    "ended",
    "error",
    "focus",
    "formdata",
    "gotpointercapture",
    "input",
    "invalid",
    "keydown",
    "keypress",
    "keyup",
    "load",
    "loadeddata",
    "loadedmetadata",
    "loadstart",
    "lostpointercapture",
    "mousedown",
    "mouseenter",
    "mouseleave",
    "mousemove",
    "mouseout",
    "mouseover",
    "mouseup",
    "paste",
    "pause",
    "play",
    "playing",
    "pointercancel",
    "pointerdown",
    "pointerenter",
    "pointerleave",
    "pointermove",
    "pointerout",
    "pointerover",
    "pointerup",
    "progress",
    "ratechange",
    "reset",
    "resize",
    "scroll",
    "scrollend",
    "securitypolicyviolation",
    "seeked",
    "seeking",
    "select",
    "selectionchange",
    "selectstart",
    "slotchange",
    "stalled",
    "submit",
    "suspend",
    "timeupdate",
    "toggle",
    "transitioncancel",
    "transitionend",
    "transitionrun",
    "transitionstart",
    "volumechange",
    "waiting",
    "wheel",
];

/// Events whose handler on `<body>` is the handler of the window.
const BODY_WINDOW_EVENTS: &[&str] = &["blur", "error", "focus", "load", "resize", "scroll"];

/// Events only the window has handlers for.
const WINDOW_EVENTS: &[&str] = &["hashchange", "rejectionhandled", "unhandledrejection"];

/// A function to call for an event on one node of its path.
pub(super) struct ListenerCall {
    pub(super) fn_id: usize,
    /// What `this` is; `None` for the listeners of `window` and `document`.
    pub(super) this: Option<ScriptValue>,
    /// A handler cancels the event by returning `false`.
    pub(super) is_handler: bool,
    /// `window.onerror`, which takes a message instead of an `ErrorEvent`.
    pub(super) is_window_error: bool,
}

impl ListenerCall {
    pub(super) fn cancels(&self, result: &Result<ScriptValue, EvalAbort>) -> bool {
        self.is_handler && matches!(result, Ok(ScriptValue::Bool(false)))
    }
}

/// The event `name` is the handler property or attribute of, as `click` for `onclick`.
fn handler_event(name: &str) -> Option<&str> {
    let event = name.strip_prefix("on")?;
    HANDLER_EVENTS
        .binary_search(&event)
        .is_ok()
        .then_some(event)
}

fn body_of(doc: &Document) -> Option<NodeId> {
    doc.first_document_element(lumen_dom::DocumentElement::Body)
}

impl ScriptContext {
    /// Whether a script may react to `event`: a listener is registered, or a handler for it is
    /// written in the page.
    #[must_use]
    pub fn may_handle(&self, doc: &Document, event: &ScriptEvent) -> bool {
        if self.has_listeners() {
            return true;
        }
        let name = format!("on{}", event.kind.as_str());
        if matches!(self.global_var(&name), Some(ScriptValue::Function(_))) {
            return true;
        }
        let up = |id: &NodeId| {
            doc.node(*id)
                .and_then(|node| node.parent)
                .or_else(|| doc.shadow_host(*id))
        };
        std::iter::successors(Some(event.target), up)
            .take(doc.node_count().saturating_add(1))
            .any(|id| doc.get_attribute(id, &name).is_some())
    }

    /// Keeps the handler's place among the listeners in step with the property `name`, which is
    /// about to be set to `value`.
    pub(super) fn note_handler_property(&mut self, node: NodeId, name: &str, value: &ScriptValue) {
        let Some(event) = handler_event(name) else {
            return;
        };
        if matches!(value, ScriptValue::Function(_)) {
            self.register_listener(node, event.to_owned(), HANDLER_SLOT);
        } else {
            self.listeners
                .retain(|l| l.fn_id != HANDLER_SLOT || l.node_id != node || l.event_type != event);
        }
    }

    /// Forgets the handler a script assigned, because its attribute was written after it.
    pub(crate) fn note_handler_attribute(&mut self, node: NodeId, attribute: &str) {
        let name = attribute.to_ascii_lowercase();
        if handler_event(&name).is_none() {
            return;
        }
        self.note_handler_property(node, &name, &ScriptValue::Null);
        if let Some(properties) = self.node_properties.get_mut(&node) {
            properties.retain(|(key, _)| *key != name);
        }
    }

    /// What `element.on<type>` gives when no script assigned it: the function of the attribute
    /// once it is compiled, or `null`. `None` when `name` is not a handler of an element.
    pub(super) fn unset_handler(
        &self,
        doc: &Document,
        node: NodeId,
        name: &str,
    ) -> Option<ScriptValue> {
        handler_event(name)?;
        doc.tag_name(node)?;
        let compiled = doc
            .get_attribute(node, name)
            .and_then(|source| self.inline_handlers.get(source).copied().flatten());
        Some(compiled.map_or(ScriptValue::Null, ScriptValue::Function))
    }

    /// Compiles the attribute behind `element.on<type>` before a script reads the property.
    // Not inlined: its caller is part of the interpreter's recursion, whose frames stay small.
    #[inline(never)]
    pub(super) fn prepare_handler_read(
        &mut self,
        doc: &mut Document,
        node: NodeId,
        name: &str,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) {
        if handler_event(name).is_some() && !self.node_has_own_property(node, name) {
            let _ = self.inline_handler(doc, node, name, fuel, depth);
        }
    }

    /// The function of the attribute `name` of `node`. Code with a syntax error is reported
    /// once and gives none.
    #[inline(never)]
    fn inline_handler(
        &mut self,
        doc: &mut Document,
        node: NodeId,
        name: &str,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Option<usize> {
        let source = doc.get_attribute(node, name)?.to_owned();
        if let Some(known) = self.inline_handlers.get(&source) {
            return *known;
        }
        // The names of the element, its form and the document are in scope, as in browsers.
        let code = format!(
            "(function {name}(event) {{ with (document) with (this.form || {{}}) with (this) {{\n\
             {source}\n}} }})"
        );
        let what = format!("{name} attribute");
        self.next_script_source = Some(self.own_script_source());
        let compiled = match self.run_in_global_scope(doc, &code, &what, fuel, depth) {
            Ok(ScriptValue::Function(id)) => Some(id),
            Ok(_) => None,
            Err(abort) => {
                lumen_error::report_error(&abort_to_lumen_error(self, abort));
                None
            }
        };
        if self.inline_handlers.len() < MAX_INLINE_HANDLERS
            && self.alloc_heap(source.len().saturating_add(32)).is_ok()
        {
            self.inline_handlers.insert(source, compiled);
        }
        compiled
    }

    /// The handler of `node` for `event`: the function a script assigned, or its attribute.
    fn node_handler(
        &mut self,
        doc: &mut Document,
        node: NodeId,
        event: &str,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Option<usize> {
        let name = format!("on{event}");
        handler_event(&name)?;
        if self.node_has_own_property(node, &name) {
            return match self.node_script_property(doc, node, &name) {
                Some(ScriptValue::Function(id)) => Some(id),
                _ => None,
            };
        }
        self.inline_handler(doc, node, &name, fuel, depth)
    }

    /// The handler of the window for `event`, which may be written on `<body>`.
    pub(super) fn window_handler(
        &mut self,
        doc: &mut Document,
        event: &str,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Option<usize> {
        let name = format!("on{event}");
        if !WINDOW_EVENTS.contains(&event) {
            handler_event(&name)?;
        }
        if let Some(ScriptValue::Function(id)) = self.global_var(&name) {
            return Some(id);
        }
        if !BODY_WINDOW_EVENTS.contains(&event) {
            return None;
        }
        let body = body_of(doc)?;
        self.node_handler(doc, body, event, fuel, depth)
    }

    /// Whether `<body>` holds the `load` handler of the window.
    pub(super) fn body_handles_load(&self, doc: &Document) -> bool {
        self.body_handles(doc, "onload")
    }

    /// Whether `<body>` holds the handler `name` of the window.
    pub(super) fn body_handles(&self, doc: &Document, name: &str) -> bool {
        body_of(doc).is_some_and(|body| {
            doc.get_attribute(body, name).is_some() || self.node_has_own_property(body, name)
        })
    }

    /// What to call for `event` on `node`, in order. `once` listeners are removed. With
    /// `at_window`, `node` is the root and the event is for the window alone.
    #[inline(never)]
    pub(super) fn listener_calls(
        &mut self,
        doc: &mut Document,
        node: NodeId,
        event: &str,
        at_window: bool,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Vec<ListenerCall> {
        let is_root = node == doc.root();
        let element = (!is_root).then_some(ScriptValue::Element(node));
        let fns = self.take_listeners(node, event, at_window);
        let of_window = !is_root
            && BODY_WINDOW_EVENTS.contains(&event)
            && doc
                .tag_name(node)
                .is_some_and(|tag| tag.eq_ignore_ascii_case("body"));
        let handler = if of_window || at_window {
            None
        } else {
            self.node_handler(doc, node, event, fuel, depth)
        }
        .map(|fn_id| ListenerCall {
            fn_id,
            this: Some(element.clone().unwrap_or_else(make_document_object)),
            is_handler: true,
            is_window_error: false,
        });
        let mut calls = Vec::with_capacity(fns.len() + 1);
        let mut handler = handler;
        if !fns.contains(&HANDLER_SLOT) {
            calls.extend(handler.take());
        }
        for fn_id in fns {
            if fn_id == HANDLER_SLOT {
                calls.extend(handler.take());
            } else {
                calls.push(ListenerCall {
                    fn_id,
                    this: element.clone(),
                    is_handler: false,
                    is_window_error: false,
                });
            }
        }
        // The `error` event does not bubble: only one fired at the window reaches its handler.
        if is_root && (at_window || event != "error") {
            calls.extend(
                self.window_handler(doc, event, fuel, depth)
                    .map(|fn_id| ListenerCall {
                        fn_id,
                        this: Some(make_window_object()),
                        is_handler: true,
                        is_window_error: event == "error",
                    }),
            );
        }
        calls
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handler_names_are_sorted_and_known() {
        assert!(HANDLER_EVENTS.is_sorted());
        assert_eq!(handler_event("onclick"), Some("click"));
        assert_eq!(handler_event("ontouchstart"), None);
        assert_eq!(handler_event("one"), None);
    }
}
