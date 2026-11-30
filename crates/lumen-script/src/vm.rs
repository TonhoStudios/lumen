#![forbid(unsafe_code)]

//! Fuel- and memory-bounded AST interpreter (`ScriptContext`) for `lumen-script`.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::Arc;

use lumen_dom::{Document, NodeId};
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, BudgetCounter, LimitKind, LimitViolation, ResourceLimits};

use crate::ast::{
    ArrayItem, ArrayPatternElem, AssignOp, AssignTarget, BinaryOp, BindingPattern, CallArg,
    ClassMethod, Expr, LogicalOp, ObjectPatternProp, ObjectProp, Stmt, UnaryOp, UpdateOp,
};
use crate::dom_api::{
    build_mutation_record_object, call_element_method, call_host_object_method,
    construct_abort_controller, construct_event, construct_mutation_observer, construct_url,
    construct_url_search_params, get_element_property, get_host_object_property,
    host_object_identity_eq, host_object_tag, host_usize_field, make_abort_signal_object,
    make_arena_promise_object, make_console_object, make_document_object, make_event_object,
    make_fetch_response_object, make_history_object, make_instance_object, make_json_object,
    make_location_object, make_map_object, make_math_object, make_mutation_observer_object,
    make_rejected_promise, make_script_event_object, make_set_object, make_settled_promise,
    make_storage_object, make_window_object, parse_absolute_url, serialize_query_entries,
    set_element_property, set_host_object_property, MutationKind, MutationObserverOptions,
    MutationObserverState, ObservedTarget, ParsedUrl, QueuedMutationRecord, SearchParamsState,
    UrlState,
};
use crate::lexer::tokenize;
use crate::parser::parse_program;

/// Supported DOM event categories for scripted dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptEventKind {
    Click,
    Input,
    Change,
    Focus,
    KeyDown,
    Submit,
}

impl ScriptEventKind {
    /// Canonical lowercase DOM event type string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Click => "click",
            Self::Input => "input",
            Self::Change => "change",
            Self::Focus => "focus",
            Self::KeyDown => "keydown",
            Self::Submit => "submit",
        }
    }
}

/// Typed DOM interaction event dispatched from host/engine into [`ScriptContext`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptEvent {
    pub kind: ScriptEventKind,
    pub target: NodeId,
    pub key: Option<String>,
    pub value: Option<String>,
}

/// Runtime value inside `lumen-script`.
#[derive(Debug, Clone, PartialEq)]
pub enum ScriptValue {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Element(NodeId),
    Array(Vec<ScriptValue>),
    Object(Vec<(String, ScriptValue)>),
    Function(usize),
}

impl ScriptValue {
    /// JavaScript truthiness coercion.
    #[must_use]
    pub fn is_truthy(&self) -> bool {
        match self {
            Self::Undefined | Self::Null => false,
            Self::Bool(b) => *b,
            Self::Number(n) => *n != 0.0 && !n.is_nan(),
            Self::String(s) => !s.is_empty(),
            Self::Element(_) | Self::Array(_) | Self::Object(_) | Self::Function(_) => true,
        }
    }

    /// JavaScript numeric coercion.
    #[must_use]
    pub fn to_number(&self) -> f64 {
        match self {
            Self::Undefined => f64::NAN,
            Self::Null => 0.0,
            Self::Bool(true) => 1.0,
            Self::Bool(false) => 0.0,
            Self::Number(n) => *n,
            Self::String(s) => {
                let t = s.trim();
                if t.is_empty() {
                    0.0
                } else {
                    t.parse::<f64>().unwrap_or(f64::NAN)
                }
            }
            Self::Element(_) | Self::Array(_) | Self::Object(_) | Self::Function(_) => f64::NAN,
        }
    }

    /// JavaScript `ToString` coercion for rendering, logs, and concatenation.
    #[must_use]
    pub fn to_js_string(&self) -> String {
        match self {
            Self::Undefined => "undefined".to_string(),
            Self::Null => "null".to_string(),
            Self::Bool(true) => "true".to_string(),
            Self::Bool(false) => "false".to_string(),
            Self::Number(n) => {
                if n.is_nan() {
                    "NaN".to_string()
                } else if *n == f64::INFINITY {
                    "Infinity".to_string()
                } else if *n == f64::NEG_INFINITY {
                    "-Infinity".to_string()
                } else if n.fract() == 0.0 && n.abs() < 1e15 {
                    format!("{}", *n as i64)
                } else {
                    n.to_string()
                }
            }
            Self::String(s) => s.clone(),
            Self::Element(id) => format!("[Element#{}]", id.0),
            Self::Array(items) => items
                .iter()
                .map(Self::to_js_string)
                .collect::<Vec<_>>()
                .join(","),
            Self::Object(pairs) => {
                if let Some(tag) = host_object_tag(pairs) {
                    format!("[Host:{tag}]")
                } else {
                    "[object Object]".to_string()
                }
            }
            Self::Function(id) => format!("[Function#{id}]"),
        }
    }

    /// JavaScript `typeof` operator string.
    #[must_use]
    pub fn type_of(&self) -> &'static str {
        match self {
            Self::Undefined => "undefined",
            Self::Null | Self::Element(_) | Self::Array(_) | Self::Object(_) => "object",
            Self::Bool(_) => "boolean",
            Self::Number(_) => "number",
            Self::String(_) => "string",
            Self::Function(_) => "function",
        }
    }
}

/// Request payload passed to a host-supplied live `fetch()` resolver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptFetchRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

/// Response payload returned by a host-supplied live `fetch()` resolver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptFetchResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

/// Callback invoked by `lumen-script` to satisfy live `http://`/`https://` `fetch()` calls via the
/// host/network IPC boundary `(document_origin, request) -> Result<ScriptFetchResponse, LumenError>`.
pub type FetchResolver =
    Arc<dyn Fn(&str, &ScriptFetchRequest) -> Result<ScriptFetchResponse, LumenError> + Send + Sync>;

/// Host callback used to read the `document.cookie` header string for an origin.
pub type CookieReadFn = Arc<dyn Fn(&str) -> String + Send + Sync>;

/// Host callback used to apply a `document.cookie = "..."` write for an origin.
pub type CookieWriteFn = Arc<dyn Fn(&str, &str) -> Result<(), LumenError> + Send + Sync>;

#[derive(Clone, Default)]
struct HostFetchHook(Option<FetchResolver>);

impl fmt::Debug for HostFetchHook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.is_some() {
            "HostFetchHook(Some)"
        } else {
            "HostFetchHook(None)"
        })
    }
}

#[derive(Clone, Default)]
struct HostCookieBridge(Option<(CookieReadFn, CookieWriteFn)>);

impl fmt::Debug for HostCookieBridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.is_some() {
            "HostCookieBridge(Some)"
        } else {
            "HostCookieBridge(None)"
        })
    }
}

#[derive(Debug, Clone)]
enum PromiseStatus {
    Pending,
    Fulfilled(ScriptValue),
    Rejected(ScriptValue),
}

#[derive(Debug, Clone)]
struct PromiseReaction {
    on_fulfilled: Option<usize>,
    on_rejected: Option<usize>,
    on_finally: Option<usize>,
    child_promise_id: usize,
}

#[derive(Debug, Clone)]
struct PromiseEntry {
    status: PromiseStatus,
    reactions: Vec<PromiseReaction>,
}

#[derive(Debug, Clone)]
struct Microtask {
    reaction: PromiseReaction,
    settled_ok: bool,
    settled_value: ScriptValue,
}

enum EvalAbort {
    Lumen(LumenError),
    JsThrow(ScriptValue),
}

impl From<LumenError> for EvalAbort {
    fn from(err: LumenError) -> Self {
        Self::Lumen(err)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HostBuiltin {
    Url,
    UrlSearchParams,
    MutationObserver,
    Promise,
    PromiseResolve(usize),
    PromiseReject(usize),
    SetTimeout,
    ClearTimeout,
    RequestAnimationFrame,
    CancelAnimationFrame,
    Fetch,
    Error,
    Map,
    Set,
    Event,
    CustomEvent,
    AbortController,
}

#[derive(Debug, Clone)]
struct ClassDef {
    name: String,
    super_class: Option<usize>,
    constructor: Option<usize>,
    methods: Vec<(String, usize)>,
}

#[derive(Debug, Clone)]
enum CallableFn {
    User {
        params: Vec<String>,
        body: Vec<Stmt>,
        captured: HashMap<String, ScriptValue>,
        is_async: bool,
        super_class: Option<usize>,
    },
    Class(ClassDef),
    Host(HostBuiltin),
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct HostFnIds {
    pub(crate) url: usize,
    pub(crate) url_search_params: usize,
    pub(crate) mutation_observer: usize,
    pub(crate) promise: usize,
    pub(crate) set_timeout: usize,
    pub(crate) clear_timeout: usize,
    pub(crate) request_animation_frame: usize,
    pub(crate) cancel_animation_frame: usize,
    pub(crate) fetch: usize,
    pub(crate) map: usize,
    pub(crate) set: usize,
    pub(crate) event: usize,
    pub(crate) custom_event: usize,
    pub(crate) abort_controller: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct InstanceState {
    pub(crate) class_fn_id: usize,
    pub(crate) fields: Vec<(String, ScriptValue)>,
}

#[derive(Debug, Clone)]
pub(crate) struct AbortSignalState {
    pub(crate) aborted: bool,
    pub(crate) reason: ScriptValue,
    pub(crate) listeners: Vec<usize>,
}

#[derive(Debug, Clone)]
pub(crate) struct ScriptEventState {
    pub(crate) event_type: String,
    pub(crate) bubbles: bool,
    pub(crate) cancelable: bool,
    pub(crate) detail: Option<ScriptValue>,
    pub(crate) target: Option<NodeId>,
    pub(crate) current_target: Option<NodeId>,
    pub(crate) default_prevented: bool,
    pub(crate) propagation_stopped: bool,
}

#[derive(Debug, Clone)]
struct RegisteredListener {
    node_id: NodeId,
    event_type: String,
    fn_id: usize,
}

#[derive(Debug, Clone)]
struct ScheduledTimer {
    id: usize,
    fn_id: usize,
    due_ms: u64,
    is_raf: bool,
    args: Vec<ScriptValue>,
}

#[derive(Debug, Clone)]
pub(crate) struct EventRuntimeState {
    pub(crate) id: usize,
    pub(crate) default_prevented: bool,
    pub(crate) propagation_stopped: bool,
}

enum ControlFlow {
    None,
    Return(ScriptValue),
    Break,
    Continue,
    Throw(ScriptValue),
}

/// Isolated execution state bound to a single loaded document, enforcing strict byte, step,
/// recursion-depth, and heap budgets from [`ResourceLimits`].
#[derive(Debug, Clone)]
pub struct ScriptContext {
    limits: ResourceLimits,
    scopes: Vec<HashMap<String, ScriptValue>>,
    functions: Vec<CallableFn>,
    host_fns: HostFnIds,
    listeners: Vec<RegisteredListener>,
    timers: Vec<ScheduledTimer>,
    promises: Vec<PromiseEntry>,
    microtasks: VecDeque<Microtask>,
    fetch_resources: HashMap<String, (u16, String)>,
    fetch_resolver: HostFetchHook,
    interactive_fetch: Option<fn() -> Result<(), LumenError>>,
    pending_fetches: Vec<crate::background_fetch::PendingFetch>,
    origin: String,
    location_href: String,
    viewport_width: u32,
    viewport_height: u32,
    history_entries: Vec<(String, ScriptValue)>,
    history_index: usize,
    urls: Vec<UrlState>,
    search_params: Vec<SearchParamsState>,
    mutation_observers: Vec<MutationObserverState>,
    instances: Vec<InstanceState>,
    maps: Vec<Vec<(ScriptValue, ScriptValue)>>,
    sets: Vec<Vec<ScriptValue>>,
    abort_signals: Vec<AbortSignalState>,
    script_events: Vec<ScriptEventState>,
    cookies: HashMap<String, Vec<(String, String)>>,
    cookie_bridge: HostCookieBridge,
    active_super_class: Option<usize>,
    local_storage: HashMap<String, Vec<(String, String)>>,
    session_storage: HashMap<String, Vec<(String, String)>>,
    console_logs: Vec<String>,
    total_script_bytes: usize,
    heap_bytes_used: usize,
    dom_mutated: bool,
    next_event_id: usize,
    next_timer_id: usize,
    virtual_time_ms: u64,
}

impl ScriptContext {
    /// Creates an empty sandboxed scripting context initialized with built-in globals (`window`,
    /// `document`, `location`, `history`, `console`, `Math`, `JSON`, `localStorage`,
    /// `sessionStorage`, `URL`, `URLSearchParams`, `MutationObserver`, `Map`, `Set`, `Event`,
    /// `CustomEvent`, `AbortController`, and timer/fetch builtins).
    #[must_use]
    pub fn new(limits: ResourceLimits) -> Self {
        let mut functions = Vec::new();
        let mut reg_host = |kind: HostBuiltin| -> usize {
            let id = functions.len();
            functions.push(CallableFn::Host(kind));
            id
        };
        let host_fns = HostFnIds {
            url: reg_host(HostBuiltin::Url),
            url_search_params: reg_host(HostBuiltin::UrlSearchParams),
            mutation_observer: reg_host(HostBuiltin::MutationObserver),
            promise: reg_host(HostBuiltin::Promise),
            set_timeout: reg_host(HostBuiltin::SetTimeout),
            clear_timeout: reg_host(HostBuiltin::ClearTimeout),
            request_animation_frame: reg_host(HostBuiltin::RequestAnimationFrame),
            cancel_animation_frame: reg_host(HostBuiltin::CancelAnimationFrame),
            fetch: reg_host(HostBuiltin::Fetch),
            map: reg_host(HostBuiltin::Map),
            set: reg_host(HostBuiltin::Set),
            event: reg_host(HostBuiltin::Event),
            custom_event: reg_host(HostBuiltin::CustomEvent),
            abort_controller: reg_host(HostBuiltin::AbortController),
        };

        let mut globals = HashMap::new();
        globals.insert("window".to_string(), make_window_object());
        globals.insert("document".to_string(), make_document_object());
        globals.insert("location".to_string(), make_location_object());
        globals.insert("history".to_string(), make_history_object());
        globals.insert("console".to_string(), make_console_object());
        globals.insert("Math".to_string(), make_math_object());
        globals.insert("JSON".to_string(), make_json_object());
        globals.insert("localStorage".to_string(), make_storage_object("local"));
        globals.insert("sessionStorage".to_string(), make_storage_object("session"));
        globals.insert("URL".to_string(), ScriptValue::Function(host_fns.url));
        globals.insert(
            "URLSearchParams".to_string(),
            ScriptValue::Function(host_fns.url_search_params),
        );
        globals.insert(
            "MutationObserver".to_string(),
            ScriptValue::Function(host_fns.mutation_observer),
        );
        globals.insert(
            "Promise".to_string(),
            ScriptValue::Function(host_fns.promise),
        );
        globals.insert("Map".to_string(), ScriptValue::Function(host_fns.map));
        globals.insert("Set".to_string(), ScriptValue::Function(host_fns.set));
        globals.insert("Event".to_string(), ScriptValue::Function(host_fns.event));
        globals.insert(
            "CustomEvent".to_string(),
            ScriptValue::Function(host_fns.custom_event),
        );
        globals.insert(
            "AbortController".to_string(),
            ScriptValue::Function(host_fns.abort_controller),
        );
        globals.insert(
            "setTimeout".to_string(),
            ScriptValue::Function(host_fns.set_timeout),
        );
        globals.insert(
            "clearTimeout".to_string(),
            ScriptValue::Function(host_fns.clear_timeout),
        );
        globals.insert(
            "requestAnimationFrame".to_string(),
            ScriptValue::Function(host_fns.request_animation_frame),
        );
        globals.insert(
            "cancelAnimationFrame".to_string(),
            ScriptValue::Function(host_fns.cancel_animation_frame),
        );
        globals.insert("fetch".to_string(), ScriptValue::Function(host_fns.fetch));
        globals.insert(
            "Error".to_string(),
            ScriptValue::Function(reg_host(HostBuiltin::Error)),
        );

        let initial_href = "local://document/".to_owned();
        Self {
            limits,
            scopes: vec![globals],
            functions,
            host_fns,
            listeners: Vec::new(),
            timers: Vec::new(),
            promises: Vec::new(),
            microtasks: VecDeque::new(),
            fetch_resources: HashMap::new(),
            fetch_resolver: HostFetchHook(None),
            interactive_fetch: None,
            pending_fetches: Vec::new(),
            origin: "local://document".to_owned(),
            location_href: initial_href.clone(),
            viewport_width: 800,
            viewport_height: 600,
            history_entries: vec![(initial_href, ScriptValue::Null)],
            history_index: 0,
            urls: Vec::new(),
            search_params: Vec::new(),
            mutation_observers: Vec::new(),
            instances: Vec::new(),
            maps: Vec::new(),
            sets: Vec::new(),
            abort_signals: Vec::new(),
            script_events: Vec::new(),
            cookies: HashMap::new(),
            cookie_bridge: HostCookieBridge(None),
            active_super_class: None,
            local_storage: HashMap::new(),
            session_storage: HashMap::new(),
            console_logs: Vec::new(),
            total_script_bytes: 0,
            heap_bytes_used: 0,
            dom_mutated: false,
            next_event_id: 1,
            next_timer_id: 1,
            virtual_time_ms: 0,
        }
    }

    /// Installs host callbacks for reading and writing `document.cookie` partitioned by origin.
    pub fn set_cookie_bridge(&mut self, read: CookieReadFn, write: CookieWriteFn) {
        self.cookie_bridge = HostCookieBridge(Some((read, write)));
    }

    /// Sets the layout viewport dimensions exposed via `window.innerWidth` and
    /// `window.innerHeight`.
    pub fn set_viewport_size(&mut self, width: u32, height: u32) {
        self.viewport_width = width;
        self.viewport_height = height;
    }

    /// Returns the layout viewport dimensions `(width, height)` in CSS pixels.
    #[must_use]
    pub const fn viewport_size(&self) -> (u32, u32) {
        (self.viewport_width, self.viewport_height)
    }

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

    /// Returns the active Web Storage origin key.
    #[must_use]
    pub fn origin(&self) -> &str {
        &self.origin
    }

    /// Returns whether any DOM event listeners are currently registered in this context.
    #[must_use]
    pub fn has_listeners(&self) -> bool {
        !self.listeners.is_empty()
    }

    /// Sets the active Web Storage origin used to isolate `localStorage` and `sessionStorage`.
    pub fn set_origin(&mut self, origin: &str) {
        let trimmed = origin.trim();
        self.origin = if trimmed.is_empty() {
            "local://document".to_owned()
        } else {
            trimmed.to_owned()
        };
    }

    /// Returns a cloned origin-partitioned snapshot of `localStorage` entries.
    #[must_use]
    pub fn local_storage_snapshot(&self) -> HashMap<String, Vec<(String, String)>> {
        self.local_storage.clone()
    }

    /// Restores `localStorage` entries from a previously captured origin-partitioned snapshot.
    pub fn set_local_storage_snapshot(&mut self, snapshot: HashMap<String, Vec<(String, String)>>) {
        self.local_storage = snapshot;
    }

    fn storage_map(&self, is_local: bool) -> &HashMap<String, Vec<(String, String)>> {
        if is_local {
            &self.local_storage
        } else {
            &self.session_storage
        }
    }

    fn storage_map_mut(&mut self, is_local: bool) -> &mut HashMap<String, Vec<(String, String)>> {
        if is_local {
            &mut self.local_storage
        } else {
            &mut self.session_storage
        }
    }

    pub(crate) fn storage_get(&self, is_local: bool, key: &str) -> Option<String> {
        self.storage_map(is_local)
            .get(&self.origin)
            .and_then(|entries| {
                entries
                    .iter()
                    .find(|(k, _)| k == key)
                    .map(|(_, v)| v.clone())
            })
    }

    pub(crate) fn storage_len(&self, is_local: bool) -> usize {
        self.storage_map(is_local)
            .get(&self.origin)
            .map_or(0, Vec::len)
    }

    pub(crate) fn storage_key(&self, is_local: bool, idx: usize) -> Option<String> {
        self.storage_map(is_local)
            .get(&self.origin)
            .and_then(|entries| entries.get(idx))
            .map(|(k, _)| k.clone())
    }

    pub(crate) fn storage_remove(&mut self, is_local: bool, key: &str) {
        let origin = self.origin.clone();
        let map = self.storage_map_mut(is_local);
        if let Some(entries) = map.get_mut(&origin) {
            entries.retain(|(k, _)| k != key);
            if entries.is_empty() {
                map.remove(&origin);
            }
        }
    }

    pub(crate) fn storage_clear(&mut self, is_local: bool) {
        let origin = self.origin.clone();
        self.storage_map_mut(is_local).remove(&origin);
    }

    pub(crate) fn storage_set(
        &mut self,
        is_local: bool,
        key: String,
        value: String,
    ) -> Result<(), LumenError> {
        for len in [key.len(), value.len()] {
            if let Err(violation) =
                check_limit(LimitKind::StringBytes, len, self.limits.max_string_bytes)
            {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    violation.kind.as_str(),
                    violation.to_string(),
                ));
            }
        }

        let origin = self.origin.clone();
        let max_entries = self.limits.max_storage_entries;
        let max_bytes = self.limits.max_storage_bytes;
        let (existing_idx, existing_count, next_bytes) = {
            let map = self.storage_map(is_local);
            if let Some(entries) = map.get(&origin) {
                let idx = entries.iter().position(|(k, _)| k == &key);
                let total = if let Some(found_idx) = idx {
                    entries
                        .iter()
                        .enumerate()
                        .map(|(i, (k, v))| {
                            if i == found_idx {
                                key.len().saturating_add(value.len())
                            } else {
                                k.len().saturating_add(v.len())
                            }
                        })
                        .fold(0usize, usize::saturating_add)
                } else {
                    entries
                        .iter()
                        .map(|(k, v)| k.len().saturating_add(v.len()))
                        .fold(0usize, usize::saturating_add)
                        .saturating_add(key.len())
                        .saturating_add(value.len())
                };
                (idx, entries.len(), total)
            } else {
                (None, 0, key.len().saturating_add(value.len()))
            }
        };

        if existing_idx.is_none() {
            if let Err(violation) = check_limit(
                LimitKind::StorageEntries,
                existing_count.saturating_add(1),
                max_entries,
            ) {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    violation.kind.as_str(),
                    violation.to_string(),
                ));
            }
        }

        if let Err(violation) = check_limit(LimitKind::StorageBytes, next_bytes, max_bytes) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }

        self.alloc_heap(key.len().saturating_add(value.len()).saturating_add(24))?;
        let entries = self.storage_map_mut(is_local).entry(origin).or_default();
        if let Some(idx) = existing_idx {
            entries[idx].1 = value;
        } else {
            entries.push((key, value));
        }
        Ok(())
    }

    /// Registers an offline or host-fetched response for `fetch(url)` inside the sandboxed VM
    /// within URL, HTTP body, and per-document subresource budgets.
    pub fn register_fetch_response(
        &mut self,
        url: &str,
        status: u16,
        body: &str,
    ) -> Result<(), LumenError> {
        let trimmed = url.trim();
        if let Err(violation) = check_limit(
            LimitKind::UrlBytes,
            trimmed.len(),
            self.limits.max_url_bytes,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }
        if let Err(violation) = check_limit(
            LimitKind::HttpBodyBytes,
            body.len(),
            self.limits.max_http_body_bytes,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }
        if !self.fetch_resources.contains_key(trimmed) {
            if let Err(violation) = check_limit(
                LimitKind::SubresourcesPerDocument,
                self.fetch_resources.len().saturating_add(1),
                self.limits.max_subresources_per_document,
            ) {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    violation.kind.as_str(),
                    violation.to_string(),
                ));
            }
        }
        self.fetch_resources
            .insert(trimmed.to_owned(), (status, body.to_owned()));
        Ok(())
    }

    /// Installs or clears a host-supplied resolver for live `http://`/`https://` `fetch()` calls.
    pub fn set_fetch_resolver(&mut self, resolver: Option<FetchResolver>) {
        self.fetch_resolver = HostFetchHook(resolver);
    }

    /// Returns the number of currently queued promise microtasks.
    #[must_use]
    pub fn pending_microtask_count(&self) -> usize {
        self.microtasks.len()
    }

    /// Drains all currently queued promise microtasks and `MutationObserver` notifications
    /// deterministically within `max_microtasks` and `max_script_steps`.
    pub fn drain_microtasks(&mut self, doc: &mut Document) -> Result<usize, LumenError> {
        let mut fuel = BudgetCounter::new(LimitKind::ScriptSteps, self.limits.max_script_steps);
        let mut micro_budget =
            BudgetCounter::new(LimitKind::Microtasks, self.limits.max_microtasks);
        self.drain_microtasks_and_observers(doc, &mut fuel, &mut micro_budget, None)
    }

    /// Returns the number of currently queued `setTimeout` / `requestAnimationFrame` callbacks.
    #[must_use]
    pub fn pending_timer_count(&self) -> usize {
        self.timers.len()
    }

    /// Allows live promise-based fetches to complete on subsequent window ticks.
    pub fn enable_interactive_fetch(&mut self, authorize: fn() -> Result<(), LumenError>) {
        self.interactive_fetch = Some(authorize);
    }

    /// Whether the host should continue polling for live responses.
    pub fn has_pending_fetches(&self) -> bool {
        !self.pending_fetches.is_empty()
    }

    fn poll_fetches(&mut self) -> Result<(), LumenError> {
        let mut i = 0;
        while i < self.pending_fetches.len() {
            let pending = &self.pending_fetches[i];
            if pending
                .signal
                .and_then(|id| self.abort_signals.get(id))
                .is_some_and(|s| s.aborted)
            {
                let pid = pending.promise;
                self.pending_fetches.remove(i);
                self.settle_promise(
                    pid,
                    false,
                    ScriptValue::String("AbortError: The operation was aborted".into()),
                )?;
                continue;
            }
            if pending.result.get().is_none() {
                i += 1;
                continue;
            }
            let pending = self.pending_fetches.remove(i);
            let result = pending.result.get().expect("completed request");
            let value = match result {
                Ok(response) => self.fetch_response_value(response.clone()),
                Err(err) => Err(err.clone()),
            };
            match value {
                Ok(response) => self.settle_promise(pending.promise, true, response)?,
                Err(err) => self.settle_promise(
                    pending.promise,
                    false,
                    ScriptValue::String(err.code.to_string()),
                )?,
            }
        }
        Ok(())
    }

    fn fetch_response_value(
        &mut self,
        response: ScriptFetchResponse,
    ) -> Result<ScriptValue, LumenError> {
        check_limit(
            LimitKind::HttpBodyBytes,
            response.body.len(),
            self.limits.max_http_body_bytes,
        )
        .map_err(|v| {
            record(
                ErrorTier::Medium,
                Subsystem::Script,
                v.kind.as_str(),
                v.to_string(),
            )
        })?;
        self.alloc_heap(response.body.len().saturating_add(64))?;
        Ok(make_fetch_response_object(
            response.status,
            &response.headers,
            response.body,
        ))
    }

    /// Returns the deterministic virtual clock in milliseconds for timer scheduling.
    #[must_use]
    pub const fn virtual_time_ms(&self) -> u64 {
        self.virtual_time_ms
    }

    /// Advances virtual timer time by `delta_ms` and executes ready `setTimeout` /
    /// `requestAnimationFrame` callbacks in due order within fuel and pending-timer limits.
    pub fn tick_timers(&mut self, doc: &mut Document, delta_ms: u64) -> Result<usize, LumenError> {
        self.poll_fetches()?;
        self.virtual_time_ms = self.virtual_time_ms.saturating_add(delta_ms);
        let mut fuel = BudgetCounter::new(LimitKind::ScriptSteps, self.limits.max_script_steps);
        let mut micro_budget =
            BudgetCounter::new(LimitKind::Microtasks, self.limits.max_microtasks);
        let mut fired = 0usize;

        loop {
            let next_idx = self
                .timers
                .iter()
                .enumerate()
                .filter(|(_, t)| t.due_ms <= self.virtual_time_ms)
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
            let call_args = if timer.is_raf {
                vec![ScriptValue::Number(self.virtual_time_ms as f64)]
            } else {
                timer.args
            };
            self.call_user_fn(doc, timer.fn_id, call_args, &mut fuel, 0, None)
                .map_err(abort_to_lumen_error)?;
            let _ = self.drain_microtasks_and_observers(doc, &mut fuel, &mut micro_budget, None)?;
            fired += 1;
        }

        let _ = self.drain_microtasks_and_observers(doc, &mut fuel, &mut micro_budget, None)?;
        Ok(fired)
    }

    /// Returns the [`ResourceLimits`] enforced by this scripting context.
    #[must_use]
    pub const fn limits(&self) -> &ResourceLimits {
        &self.limits
    }

    /// Returns `true` if any DOM mutation occurred during the most recent evaluation or dispatch.
    #[must_use]
    pub const fn dom_mutated(&self) -> bool {
        self.dom_mutated
    }

    /// Clears the dirty DOM mutation flag after the host re-renders.
    pub fn clear_dom_mutated(&mut self) {
        self.dom_mutated = false;
    }

    /// Returns captured `console.log`/`warn`/`error` output messages.
    #[must_use]
    pub fn console_logs(&self) -> &[String] {
        &self.console_logs
    }

    /// Returns tracked dynamic heap bytes consumed within this scripting context.
    #[must_use]
    pub const fn heap_bytes_used(&self) -> usize {
        self.heap_bytes_used
    }

    pub(crate) const fn host_fn_ids(&self) -> HostFnIds {
        self.host_fns
    }

    pub(crate) fn global_var(&self, name: &str) -> Option<ScriptValue> {
        self.scopes.first().and_then(|g| g.get(name).cloned())
    }

    pub(crate) fn set_global_var(
        &mut self,
        name: &str,
        val: ScriptValue,
    ) -> Result<(), LumenError> {
        self.alloc_heap(name.len().saturating_add(estimate_value_bytes(&val)))?;
        if let Some(global_scope) = self.scopes.first_mut() {
            global_scope.insert(name.to_owned(), val);
        }
        Ok(())
    }

    pub(crate) fn set_runtime_location_href(&mut self, href: String) {
        self.location_href = href;
    }

    pub(crate) fn read_cookie(&self) -> String {
        if let Some((read, _)) = &self.cookie_bridge.0 {
            return read(&self.origin);
        }
        self.cookies
            .get(&self.origin)
            .map_or_else(String::new, |entries| {
                entries
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join("; ")
            })
    }

    pub(crate) fn write_cookie(&mut self, raw: &str) -> Result<(), LumenError> {
        if let Err(violation) = check_limit(
            LimitKind::CookieBytes,
            raw.len(),
            self.limits.max_cookie_bytes,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }
        if raw.chars().any(char::is_control) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "INVALID_COOKIE",
                "cookie string contains control characters",
            ));
        }
        if let Some((_, write)) = self.cookie_bridge.0.clone() {
            return write(&self.origin, raw);
        }

        let mut parts = raw.split(';');
        let first = parts.next().unwrap_or("");
        let Some((raw_name, raw_val)) = first.split_once('=') else {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "INVALID_COOKIE",
                "cookie assignment must be in name=value format",
            ));
        };
        let name = raw_name.trim();
        let value = raw_val.trim();
        if name.is_empty() || name.chars().any(char::is_whitespace) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "INVALID_COOKIE",
                "cookie name must be non-empty without whitespace",
            ));
        }

        let mut remove = false;
        for attr in parts {
            let trimmed = attr.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("httponly") {
                continue;
            }
            if let Some((ak, av)) = trimmed.split_once('=') {
                if ak.trim().eq_ignore_ascii_case("max-age") {
                    if let Ok(secs) = av.trim().parse::<i64>() {
                        if secs <= 0 {
                            remove = true;
                        }
                    }
                }
            }
        }

        let origin = self.origin.clone();
        if remove {
            if let Some(entries) = self.cookies.get_mut(&origin) {
                entries.retain(|(k, _)| k != name);
                if entries.is_empty() {
                    self.cookies.remove(&origin);
                }
            }
            return Ok(());
        }

        let (existing_idx, existing_count) = match self.cookies.get(&origin) {
            Some(entries) => (entries.iter().position(|(k, _)| k == name), entries.len()),
            None => (None, 0),
        };
        if existing_idx.is_none() {
            if let Err(violation) = check_limit(
                LimitKind::CookiesPerOrigin,
                existing_count.saturating_add(1),
                self.limits.max_cookies_per_origin,
            ) {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    violation.kind.as_str(),
                    violation.to_string(),
                ));
            }
        }

        self.alloc_heap(name.len().saturating_add(value.len()).saturating_add(24))?;
        let entries = self.cookies.entry(origin).or_default();
        if let Some(idx) = existing_idx {
            entries[idx].1 = value.to_owned();
        } else {
            entries.push((name.to_owned(), value.to_owned()));
        }
        Ok(())
    }

    pub(crate) fn instance_fields(&self, inst_id: usize) -> Option<&[(String, ScriptValue)]> {
        self.instances.get(inst_id).map(|i| i.fields.as_slice())
    }

    pub(crate) fn instance_property(&self, inst_id: usize, prop: &str) -> ScriptValue {
        let Some(inst) = self.instances.get(inst_id) else {
            return ScriptValue::Undefined;
        };
        if let Some((_, val)) = inst.fields.iter().find(|(k, _)| k == prop) {
            return val.clone();
        }
        if let Some(method_id) = self.find_class_method(inst.class_fn_id, prop) {
            return ScriptValue::Function(method_id);
        }
        ScriptValue::Undefined
    }

    pub(crate) fn set_instance_field(
        &mut self,
        inst_id: usize,
        prop: String,
        val: ScriptValue,
    ) -> Result<(), LumenError> {
        self.alloc_heap(prop.len().saturating_add(estimate_value_bytes(&val)))?;
        if let Some(inst) = self.instances.get_mut(inst_id) {
            if let Some((_, slot)) = inst.fields.iter_mut().find(|(k, _)| k == &prop) {
                *slot = val;
            } else {
                inst.fields.push((prop, val));
            }
        }
        Ok(())
    }

    fn find_class_method(&self, mut class_fn_id: usize, method: &str) -> Option<usize> {
        for _ in 0..=self.limits.max_script_call_depth {
            let Some(CallableFn::Class(def)) = self.functions.get(class_fn_id) else {
                return None;
            };
            if let Some((_, fn_id)) = def.methods.iter().find(|(name, _)| name == method) {
                return Some(*fn_id);
            }
            let super_id = def.super_class?;
            class_fn_id = super_id;
        }
        None
    }

    pub(crate) fn map_len(&self, map_id: usize) -> usize {
        self.maps.get(map_id).map_or(0, Vec::len)
    }

    pub(crate) fn map_set(
        &mut self,
        map_id: usize,
        key: ScriptValue,
        val: ScriptValue,
    ) -> Result<(), LumenError> {
        self.alloc_heap(
            estimate_value_bytes(&key)
                .saturating_add(estimate_value_bytes(&val))
                .saturating_add(16),
        )?;
        if let Some(entries) = self.maps.get_mut(map_id) {
            if let Some((_, slot)) = entries.iter_mut().find(|(k, _)| same_value_zero(k, &key)) {
                *slot = val;
            } else {
                entries.push((key, val));
            }
        }
        Ok(())
    }

    pub(crate) fn map_get(&self, map_id: usize, key: &ScriptValue) -> ScriptValue {
        self.maps
            .get(map_id)
            .and_then(|entries| entries.iter().find(|(k, _)| same_value_zero(k, key)))
            .map_or(ScriptValue::Undefined, |(_, v)| v.clone())
    }

    pub(crate) fn map_has(&self, map_id: usize, key: &ScriptValue) -> bool {
        self.maps
            .get(map_id)
            .is_some_and(|entries| entries.iter().any(|(k, _)| same_value_zero(k, key)))
    }

    pub(crate) fn map_delete(&mut self, map_id: usize, key: &ScriptValue) -> bool {
        let Some(entries) = self.maps.get_mut(map_id) else {
            return false;
        };
        if let Some(idx) = entries.iter().position(|(k, _)| same_value_zero(k, key)) {
            entries.remove(idx);
            true
        } else {
            false
        }
    }

    pub(crate) fn map_clear(&mut self, map_id: usize) {
        if let Some(entries) = self.maps.get_mut(map_id) {
            entries.clear();
        }
    }

    pub(crate) fn map_keys(&self, map_id: usize) -> Vec<ScriptValue> {
        self.maps
            .get(map_id)
            .map(|entries| entries.iter().map(|(k, _)| k.clone()).collect())
            .unwrap_or_default()
    }

    pub(crate) fn map_values(&self, map_id: usize) -> Vec<ScriptValue> {
        self.maps
            .get(map_id)
            .map(|entries| entries.iter().map(|(_, v)| v.clone()).collect())
            .unwrap_or_default()
    }

    pub(crate) fn map_entries(&self, map_id: usize) -> Vec<ScriptValue> {
        self.maps
            .get(map_id)
            .map(|entries| {
                entries
                    .iter()
                    .map(|(k, v)| ScriptValue::Array(vec![k.clone(), v.clone()]))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn set_len(&self, set_id: usize) -> usize {
        self.sets.get(set_id).map_or(0, Vec::len)
    }

    pub(crate) fn set_add(&mut self, set_id: usize, val: ScriptValue) -> Result<(), LumenError> {
        self.alloc_heap(estimate_value_bytes(&val).saturating_add(16))?;
        if let Some(entries) = self.sets.get_mut(set_id) {
            if !entries.iter().any(|v| same_value_zero(v, &val)) {
                entries.push(val);
            }
        }
        Ok(())
    }

    pub(crate) fn set_has(&self, set_id: usize, val: &ScriptValue) -> bool {
        self.sets
            .get(set_id)
            .is_some_and(|entries| entries.iter().any(|v| same_value_zero(v, val)))
    }

    pub(crate) fn set_delete(&mut self, set_id: usize, val: &ScriptValue) -> bool {
        let Some(entries) = self.sets.get_mut(set_id) else {
            return false;
        };
        if let Some(idx) = entries.iter().position(|v| same_value_zero(v, val)) {
            entries.remove(idx);
            true
        } else {
            false
        }
    }

    pub(crate) fn set_clear(&mut self, set_id: usize) {
        if let Some(entries) = self.sets.get_mut(set_id) {
            entries.clear();
        }
    }

    pub(crate) fn set_values(&self, set_id: usize) -> Vec<ScriptValue> {
        self.sets.get(set_id).cloned().unwrap_or_default()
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
            current_target: None,
            default_prevented: false,
            propagation_stopped: false,
        });
        Ok(id)
    }

    pub(crate) fn script_event_state(&self, ev_id: usize) -> Option<&ScriptEventState> {
        self.script_events.get(ev_id)
    }

    pub(crate) fn prevent_script_event_default(&mut self, ev_id: usize) {
        if let Some(ev) = self.script_events.get_mut(ev_id) {
            if ev.cancelable {
                ev.default_prevented = true;
            }
        }
    }

    pub(crate) fn stop_script_event_propagation(&mut self, ev_id: usize) {
        if let Some(ev) = self.script_events.get_mut(ev_id) {
            ev.propagation_stopped = true;
        }
    }

    pub(crate) fn url_state(&self, url_id: usize) -> Option<&UrlState> {
        self.urls.get(url_id)
    }

    pub(crate) fn alloc_url_state(
        &mut self,
        parsed: ParsedUrl,
        entries: Vec<(String, String)>,
    ) -> Result<usize, LumenError> {
        let entry_bytes = entries
            .iter()
            .map(|(k, v)| k.len().saturating_add(v.len()).saturating_add(16))
            .fold(24usize, usize::saturating_add);
        self.alloc_heap(
            parsed
                .href
                .len()
                .saturating_add(entry_bytes)
                .saturating_add(48),
        )?;
        let url_id = self.urls.len();
        let sp_id = self.search_params.len();
        self.search_params.push(SearchParamsState {
            entries,
            linked_url_id: Some(url_id),
        });
        self.urls.push(UrlState {
            parsed,
            search_params_id: sp_id,
        });
        Ok(url_id)
    }

    pub(crate) fn update_url_parsed(&mut self, url_id: usize, parsed: ParsedUrl) {
        if let Some(slot) = self.urls.get_mut(url_id) {
            slot.parsed = parsed;
        }
    }

    pub(crate) fn alloc_search_params_state(
        &mut self,
        entries: Vec<(String, String)>,
    ) -> Result<usize, LumenError> {
        let bytes = entries
            .iter()
            .map(|(k, v)| k.len().saturating_add(v.len()).saturating_add(16))
            .fold(24usize, usize::saturating_add);
        self.alloc_heap(bytes)?;
        let sp_id = self.search_params.len();
        self.search_params.push(SearchParamsState {
            entries,
            linked_url_id: None,
        });
        Ok(sp_id)
    }

    pub(crate) fn search_params_len(&self, sp_id: usize) -> usize {
        self.search_params.get(sp_id).map_or(0, |s| s.entries.len())
    }

    pub(crate) fn search_params_entries(&self, sp_id: usize) -> Option<&[(String, String)]> {
        self.search_params.get(sp_id).map(|s| s.entries.as_slice())
    }

    pub(crate) fn replace_search_params_entries(
        &mut self,
        sp_id: usize,
        entries: Vec<(String, String)>,
    ) {
        if let Some(slot) = self.search_params.get_mut(sp_id) {
            slot.entries = entries;
        }
    }

    pub(crate) fn mutate_search_params(
        &mut self,
        sp_id: usize,
        mutator: impl FnOnce(&mut Vec<(String, String)>),
    ) -> Result<(), LumenError> {
        let Some(state) = self.search_params.get(sp_id) else {
            return Ok(());
        };
        let mut next_entries = state.entries.clone();
        let linked_url_id = state.linked_url_id;
        mutator(&mut next_entries);

        let serialized = serialize_query_entries(&next_entries);
        if let Some(url_id) = linked_url_id {
            if let Some(url_state) = self.urls.get(url_id) {
                let mut next_parsed = url_state.parsed.clone();
                next_parsed.search = if serialized.is_empty() {
                    String::new()
                } else {
                    format!("?{serialized}")
                };
                next_parsed.recompute_href();
                if let Err(violation) = check_limit(
                    LimitKind::UrlBytes,
                    next_parsed.href.len(),
                    self.limits.max_url_bytes,
                ) {
                    return Err(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        violation.kind.as_str(),
                        violation.to_string(),
                    ));
                }
                self.urls[url_id].parsed = next_parsed;
            }
        } else if let Err(violation) = check_limit(
            LimitKind::UrlBytes,
            serialized.len(),
            self.limits.max_url_bytes,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }

        if let Some(slot) = self.search_params.get_mut(sp_id) {
            slot.entries = next_entries;
        }
        Ok(())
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

    pub(crate) fn alloc_mutation_observer(
        &mut self,
        callback_fn_id: usize,
    ) -> Result<usize, LumenError> {
        if let Err(violation) = check_limit(
            LimitKind::MutationObservers,
            self.mutation_observers.len().saturating_add(1),
            self.limits.max_mutation_observers,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }
        self.alloc_heap(64)?;
        let obs_id = self.mutation_observers.len();
        self.mutation_observers.push(MutationObserverState {
            callback_fn_id,
            targets: Vec::new(),
            records: Vec::new(),
        });
        Ok(obs_id)
    }

    pub(crate) fn observe_mutation_target(
        &mut self,
        obs_id: usize,
        target: NodeId,
        options: MutationObserverOptions,
    ) -> Result<(), LumenError> {
        self.alloc_heap(32)?;
        if let Some(obs) = self.mutation_observers.get_mut(obs_id) {
            if let Some(existing) = obs.targets.iter_mut().find(|t| t.target == target) {
                existing.options = options;
            } else {
                obs.targets.push(ObservedTarget { target, options });
            }
        }
        Ok(())
    }

    pub(crate) fn disconnect_mutation_observer(&mut self, obs_id: usize) {
        if let Some(obs) = self.mutation_observers.get_mut(obs_id) {
            obs.targets.clear();
            obs.records.clear();
        }
    }

    pub(crate) fn take_mutation_records(&mut self, obs_id: usize) -> Vec<QueuedMutationRecord> {
        self.mutation_observers
            .get_mut(obs_id)
            .map_or_else(Vec::new, |obs| std::mem::take(&mut obs.records))
    }

    pub(crate) fn record_mutation(
        &mut self,
        doc: &Document,
        target: NodeId,
        kind: MutationKind,
    ) -> Result<(), LumenError> {
        if self.mutation_observers.is_empty() {
            return Ok(());
        }

        let mut ancestors = Vec::new();
        let mut cursor = doc.node(target).and_then(|n| n.parent);
        let max_steps = doc.node_count();
        for _ in 0..=max_steps {
            let Some(cid) = cursor else {
                break;
            };
            ancestors.push(cid);
            cursor = doc.node(cid).and_then(|n| n.parent);
        }

        let mut matching_observers = Vec::new();
        for (obs_idx, obs) in self.mutation_observers.iter().enumerate() {
            let matches = obs.targets.iter().any(|ot| {
                let node_matches =
                    ot.target == target || (ot.options.subtree && ancestors.contains(&ot.target));
                if !node_matches {
                    return false;
                }
                match &kind {
                    MutationKind::ChildList { .. } => ot.options.child_list,
                    MutationKind::Attributes { .. } => ot.options.attributes,
                    MutationKind::CharacterData => ot.options.character_data,
                }
            });
            if matches {
                matching_observers.push(obs_idx);
            }
        }
        if matching_observers.is_empty() {
            return Ok(());
        }

        let mut total_queued: usize = self
            .mutation_observers
            .iter()
            .map(|obs| obs.records.len())
            .sum();

        for obs_idx in matching_observers {
            if let Err(violation) = check_limit(
                LimitKind::MutationRecords,
                total_queued.saturating_add(1),
                self.limits.max_mutation_records,
            ) {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    violation.kind.as_str(),
                    violation.to_string(),
                ));
            }
            total_queued = total_queued.saturating_add(1);
            self.alloc_heap(64)?;
            self.mutation_observers[obs_idx]
                .records
                .push(QueuedMutationRecord {
                    target,
                    kind: kind.clone(),
                });
        }
        Ok(())
    }

    fn flush_mutation_observers(
        &mut self,
        doc: &mut Document,
        fuel: &mut BudgetCounter,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(), LumenError> {
        loop {
            let pending_indices: Vec<usize> = self
                .mutation_observers
                .iter()
                .enumerate()
                .filter(|(_, obs)| !obs.records.is_empty())
                .map(|(idx, _)| idx)
                .collect();
            if pending_indices.is_empty() {
                break;
            }
            self.step_fuel(fuel)?;
            for obs_idx in pending_indices {
                let records = std::mem::take(&mut self.mutation_observers[obs_idx].records);
                if records.is_empty() {
                    continue;
                }
                let fn_id = self.mutation_observers[obs_idx].callback_fn_id;
                let js_records: Vec<ScriptValue> = records
                    .into_iter()
                    .map(build_mutation_record_object)
                    .collect();
                self.charge_array_bytes(&js_records)?;
                let observer_obj = make_mutation_observer_object(obs_idx);
                let _ = self
                    .call_user_fn(
                        doc,
                        fn_id,
                        vec![ScriptValue::Array(js_records), observer_obj],
                        fuel,
                        0,
                        event_state.as_deref_mut(),
                    )
                    .map_err(abort_to_lumen_error)?;
            }
        }
        Ok(())
    }

    fn alloc_promise(&mut self, status: PromiseStatus) -> Result<usize, LumenError> {
        self.alloc_heap(48)?;
        let id = self.promises.len();
        self.promises.push(PromiseEntry {
            status,
            reactions: Vec::new(),
        });
        Ok(id)
    }

    fn enqueue_microtask(&mut self, task: Microtask) -> Result<(), LumenError> {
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

    fn settle_promise(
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

    fn attach_promise_reaction(
        &mut self,
        promise_id: usize,
        reaction: PromiseReaction,
    ) -> Result<(), LumenError> {
        let settled = match self.promises.get_mut(promise_id) {
            Some(entry) => match &entry.status {
                PromiseStatus::Pending => {
                    entry.reactions.push(reaction.clone());
                    None
                }
                PromiseStatus::Fulfilled(v) => Some((true, v.clone())),
                PromiseStatus::Rejected(r) => Some((false, r.clone())),
            },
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

    fn drain_microtasks_and_observers(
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
            if !progressed {
                break;
            }
        }
        Ok(count)
    }

    fn run_microtask(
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
                Err(EvalAbort::Lumen(err)) => return Err(err),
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
            Ok(next_val) => {
                if let Some((ok, resolved)) = self.inspect_settled_promise(&next_val) {
                    self.settle_promise(reaction.child_promise_id, ok, resolved)?;
                } else if let Some(inner_pid) = arena_promise_id(&next_val) {
                    self.attach_promise_reaction(
                        inner_pid,
                        PromiseReaction {
                            on_fulfilled: None,
                            on_rejected: None,
                            on_finally: None,
                            child_promise_id: reaction.child_promise_id,
                        },
                    )?;
                } else {
                    self.settle_promise(reaction.child_promise_id, true, next_val)?;
                }
            }
            Err(EvalAbort::JsThrow(err_val)) => {
                self.settle_promise(reaction.child_promise_id, false, err_val)?;
            }
            Err(EvalAbort::Lumen(err)) => return Err(err),
        }
        Ok(())
    }

    fn inspect_settled_promise(&self, val: &ScriptValue) -> Option<(bool, ScriptValue)> {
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

    pub(crate) fn mark_dom_mutated(&mut self) {
        self.dom_mutated = true;
    }

    pub(crate) fn register_listener(&mut self, node_id: NodeId, event_type: String, fn_id: usize) {
        self.listeners.push(RegisteredListener {
            node_id,
            event_type,
            fn_id,
        });
    }

    pub(crate) fn push_console_log(&mut self, line: String) -> Result<(), LumenError> {
        self.alloc_heap(line.len().saturating_add(16))?;
        self.console_logs.push(line);
        Ok(())
    }

    pub(crate) fn charge_array_bytes(&mut self, items: &[ScriptValue]) -> Result<(), LumenError> {
        let bytes = items
            .iter()
            .map(estimate_value_bytes)
            .fold(16usize, usize::saturating_add);
        self.alloc_heap(bytes)
    }

    pub(crate) fn alloc_heap(&mut self, bytes: usize) -> Result<(), LumenError> {
        let next = self.heap_bytes_used.saturating_add(bytes);
        if let Err(violation) = check_limit(
            LimitKind::ScriptHeapBytes,
            next,
            self.limits.max_script_heap_bytes,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }
        self.heap_bytes_used = next;
        Ok(())
    }

    /// Parses and evaluates `source` against `doc`, consuming fuel against `max_script_steps` and
    /// tracking cumulative script bytes and heap allocations.
    pub fn eval_script(
        &mut self,
        doc: &mut Document,
        source: &str,
    ) -> Result<ScriptValue, LumenError> {
        let next_bytes = self.total_script_bytes.saturating_add(source.len());
        if let Err(violation) = check_limit(
            LimitKind::ScriptBytes,
            next_bytes,
            self.limits.max_script_bytes,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }
        self.total_script_bytes = next_bytes;

        let tokens = tokenize(source, &self.limits)?;
        let program = parse_program(&tokens, &self.limits)?;

        let mut fuel = BudgetCounter::new(LimitKind::ScriptSteps, self.limits.max_script_steps);
        let mut micro_budget =
            BudgetCounter::new(LimitKind::Microtasks, self.limits.max_microtasks);
        let mut last = ScriptValue::Undefined;
        for stmt in &program.statements {
            let (cf, val) = self.exec_stmt(doc, stmt, &mut fuel, 0, None, false)?;
            last = val;
            match cf {
                ControlFlow::None => {}
                ControlFlow::Throw(err_val) => return Err(uncaught_throw_error(&err_val)),
                ControlFlow::Return(_) | ControlFlow::Break | ControlFlow::Continue => break,
            }
        }
        let _ = self.drain_microtasks_and_observers(doc, &mut fuel, &mut micro_budget, None)?;
        Ok(last)
    }

    /// Dispatches `event` from `event.target` bubbling up through ancestor elements, invoking any
    /// registered matching listeners and returning `Ok(true)` if `preventDefault()` was called.
    pub fn dispatch_event(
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
        let mut fuel = BudgetCounter::new(LimitKind::ScriptSteps, self.limits.max_script_steps);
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
            cursor = doc.node(cid).and_then(|n| n.parent);
        }

        for current_target in path {
            if state.propagation_stopped {
                break;
            }
            let matching_fns: Vec<usize> = self
                .listeners
                .iter()
                .filter(|l| l.node_id == current_target && l.event_type == event_type)
                .map(|l| l.fn_id)
                .collect();

            for fn_id in matching_fns {
                if state.propagation_stopped {
                    break;
                }
                let evt_obj = make_event_object(
                    event_id,
                    &event_type,
                    event.target,
                    current_target,
                    event.key.as_deref(),
                    event.value.as_deref(),
                );
                let _ = self
                    .call_user_fn(doc, fn_id, vec![evt_obj], &mut fuel, 0, Some(&mut state))
                    .map_err(abort_to_lumen_error)?;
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

    fn step_fuel(&self, fuel: &mut BudgetCounter) -> Result<(), LumenError> {
        if let Err(violation) = fuel.step() {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }
        Ok(())
    }

    fn exec_stmt(
        &mut self,
        doc: &mut Document,
        stmt: &Stmt,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
        in_function: bool,
    ) -> Result<(ControlFlow, ScriptValue), LumenError> {
        self.step_fuel(fuel)?;

        match stmt {
            Stmt::Empty => Ok((ControlFlow::None, ScriptValue::Undefined)),
            Stmt::VarDecl { pattern, init } => {
                let val = match init {
                    Some(expr) => match self.eval_expr(
                        doc,
                        expr,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    ) {
                        Ok(v) => v,
                        Err(EvalAbort::JsThrow(tv)) => {
                            return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                        }
                        Err(EvalAbort::Lumen(e)) => return Err(e),
                    },
                    None => ScriptValue::Undefined,
                };
                match self.bind_pattern_in_current_scope(
                    doc,
                    pattern,
                    val,
                    fuel,
                    call_depth,
                    event_state,
                    0,
                ) {
                    Ok(()) => Ok((ControlFlow::None, ScriptValue::Undefined)),
                    Err(EvalAbort::JsThrow(tv)) => {
                        Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                    }
                    Err(EvalAbort::Lumen(e)) => Err(e),
                }
            }
            Stmt::FnDecl {
                name,
                params,
                body,
                is_async,
            } => {
                let captured = if in_function {
                    self.collect_captured_locals()
                } else {
                    HashMap::new()
                };
                let fn_id = self.functions.len();
                self.functions.push(CallableFn::User {
                    params: params.clone(),
                    body: body.clone(),
                    captured,
                    is_async: *is_async,
                    super_class: self.active_super_class,
                });
                if let Some(scope) = self.scopes.last_mut() {
                    scope.insert(name.clone(), ScriptValue::Function(fn_id));
                }
                Ok((ControlFlow::None, ScriptValue::Undefined))
            }
            Stmt::ClassDecl {
                name,
                super_class,
                constructor,
                methods,
            } => {
                let class_fn_id = match self.build_class_fn(
                    doc,
                    name.clone(),
                    super_class.as_ref(),
                    constructor.as_ref(),
                    methods,
                    fuel,
                    call_depth,
                    event_state,
                ) {
                    Ok(id) => id,
                    Err(EvalAbort::JsThrow(tv)) => {
                        return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                    }
                    Err(EvalAbort::Lumen(e)) => return Err(e),
                };
                if let Some(scope) = self.scopes.last_mut() {
                    scope.insert(name.clone(), ScriptValue::Function(class_fn_id));
                }
                Ok((ControlFlow::None, ScriptValue::Undefined))
            }
            Stmt::Block(stmts) => {
                self.scopes.push(HashMap::new());
                let res = self.exec_stmt_list(
                    doc,
                    stmts,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                    in_function,
                );
                self.scopes.pop();
                res
            }
            Stmt::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let c =
                    match self.eval_expr(doc, cond, fuel, call_depth, event_state.as_deref_mut()) {
                        Ok(v) => v,
                        Err(EvalAbort::JsThrow(tv)) => {
                            return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                        }
                        Err(EvalAbort::Lumen(e)) => return Err(e),
                    };
                if c.is_truthy() {
                    self.exec_stmt(doc, then_branch, fuel, call_depth, event_state, in_function)
                } else if let Some(else_stmt) = else_branch {
                    self.exec_stmt(doc, else_stmt, fuel, call_depth, event_state, in_function)
                } else {
                    Ok((ControlFlow::None, ScriptValue::Undefined))
                }
            }
            Stmt::Switch {
                discriminant,
                cases,
            } => {
                let disc_val = match self.eval_expr(
                    doc,
                    discriminant,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                ) {
                    Ok(v) => v,
                    Err(EvalAbort::JsThrow(tv)) => {
                        return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                    }
                    Err(EvalAbort::Lumen(e)) => return Err(e),
                };

                self.scopes.push(HashMap::new());
                let switch_res = (|| -> Result<(ControlFlow, ScriptValue), LumenError> {
                    let mut matched_idx = None;
                    let mut default_idx = None;
                    for (idx, case) in cases.iter().enumerate() {
                        self.step_fuel(fuel)?;
                        match &case.test {
                            Some(test_expr) => {
                                let test_val = match self.eval_expr(
                                    doc,
                                    test_expr,
                                    fuel,
                                    call_depth,
                                    event_state.as_deref_mut(),
                                ) {
                                    Ok(v) => v,
                                    Err(EvalAbort::JsThrow(tv)) => {
                                        return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                                    }
                                    Err(EvalAbort::Lumen(e)) => return Err(e),
                                };
                                if strict_eq(&disc_val, &test_val) {
                                    matched_idx = Some(idx);
                                    break;
                                }
                            }
                            None => {
                                if default_idx.is_none() {
                                    default_idx = Some(idx);
                                }
                            }
                        }
                    }

                    let mut last = ScriptValue::Undefined;
                    if let Some(start_idx) = matched_idx.or(default_idx) {
                        for case in &cases[start_idx..] {
                            let (cf, val) = self.exec_stmt_list(
                                doc,
                                &case.body,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                                in_function,
                            )?;
                            last = val;
                            match cf {
                                ControlFlow::None => {}
                                ControlFlow::Break => break,
                                ControlFlow::Continue
                                | ControlFlow::Return(_)
                                | ControlFlow::Throw(_) => return Ok((cf, last)),
                            }
                        }
                    }
                    Ok((ControlFlow::None, last))
                })();
                self.scopes.pop();
                switch_res
            }
            Stmt::While { cond, body } => {
                let mut last = ScriptValue::Undefined;
                loop {
                    self.step_fuel(fuel)?;
                    let c = match self.eval_expr(
                        doc,
                        cond,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    ) {
                        Ok(v) => v,
                        Err(EvalAbort::JsThrow(tv)) => {
                            return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                        }
                        Err(EvalAbort::Lumen(e)) => return Err(e),
                    };
                    if !c.is_truthy() {
                        break;
                    }
                    let (cf, val) = self.exec_stmt(
                        doc,
                        body,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                        in_function,
                    )?;
                    last = val;
                    match cf {
                        ControlFlow::None | ControlFlow::Continue => {}
                        ControlFlow::Break => break,
                        ControlFlow::Return(rv) => {
                            return Ok((ControlFlow::Return(rv), ScriptValue::Undefined))
                        }
                        ControlFlow::Throw(tv) => {
                            return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                        }
                    }
                }
                Ok((ControlFlow::None, last))
            }
            Stmt::For {
                init,
                cond,
                update,
                body,
            } => {
                self.scopes.push(HashMap::new());
                let loop_res = (|| -> Result<(ControlFlow, ScriptValue), LumenError> {
                    if let Some(init_stmt) = init {
                        let (cf, _) = self.exec_stmt(
                            doc,
                            init_stmt,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                            in_function,
                        )?;
                        if !matches!(cf, ControlFlow::None) {
                            return Ok((cf, ScriptValue::Undefined));
                        }
                    }
                    let mut last = ScriptValue::Undefined;
                    loop {
                        self.step_fuel(fuel)?;
                        if let Some(cond_expr) = cond {
                            let c = match self.eval_expr(
                                doc,
                                cond_expr,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            ) {
                                Ok(v) => v,
                                Err(EvalAbort::JsThrow(tv)) => {
                                    return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                                }
                                Err(EvalAbort::Lumen(e)) => return Err(e),
                            };
                            if !c.is_truthy() {
                                break;
                            }
                        }
                        let (cf, val) = self.exec_stmt(
                            doc,
                            body,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                            in_function,
                        )?;
                        last = val;
                        match cf {
                            ControlFlow::None | ControlFlow::Continue => {}
                            ControlFlow::Break => break,
                            ControlFlow::Return(rv) => {
                                return Ok((ControlFlow::Return(rv), ScriptValue::Undefined));
                            }
                            ControlFlow::Throw(tv) => {
                                return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined));
                            }
                        }
                        if let Some(upd_expr) = update {
                            match self.eval_expr(
                                doc,
                                upd_expr,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            ) {
                                Ok(_) => {}
                                Err(EvalAbort::JsThrow(tv)) => {
                                    return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                                }
                                Err(EvalAbort::Lumen(e)) => return Err(e),
                            }
                        }
                    }
                    Ok((ControlFlow::None, last))
                })();
                self.scopes.pop();
                loop_res
            }
            Stmt::ForOf {
                pattern,
                iterable,
                body,
            } => {
                let iter_val = match self.eval_expr(
                    doc,
                    iterable,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                ) {
                    Ok(v) => v,
                    Err(EvalAbort::JsThrow(tv)) => {
                        return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                    }
                    Err(EvalAbort::Lumen(e)) => return Err(e),
                };
                let items = self.extract_iterable_items(&iter_val)?;
                let mut last = ScriptValue::Undefined;
                for item in items {
                    self.step_fuel(fuel)?;
                    self.scopes.push(HashMap::new());
                    let bind_res = self.bind_pattern_in_current_scope(
                        doc,
                        pattern,
                        item,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                        0,
                    );
                    let res = match bind_res {
                        Ok(()) => self.exec_stmt(
                            doc,
                            body,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                            in_function,
                        ),
                        Err(EvalAbort::JsThrow(tv)) => {
                            Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                        }
                        Err(EvalAbort::Lumen(e)) => Err(e),
                    };
                    self.scopes.pop();
                    let (cf, val) = res?;
                    last = val;
                    match cf {
                        ControlFlow::None | ControlFlow::Continue => {}
                        ControlFlow::Break => break,
                        ControlFlow::Return(rv) => {
                            return Ok((ControlFlow::Return(rv), ScriptValue::Undefined))
                        }
                        ControlFlow::Throw(tv) => {
                            return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                        }
                    }
                }
                Ok((ControlFlow::None, last))
            }
            Stmt::Return(expr_opt) => {
                let val = match expr_opt {
                    Some(expr) => match self.eval_expr(doc, expr, fuel, call_depth, event_state) {
                        Ok(v) => v,
                        Err(EvalAbort::JsThrow(tv)) => {
                            return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                        }
                        Err(EvalAbort::Lumen(e)) => return Err(e),
                    },
                    None => ScriptValue::Undefined,
                };
                Ok((ControlFlow::Return(val), ScriptValue::Undefined))
            }
            Stmt::Throw(expr) => {
                let val = match self.eval_expr(doc, expr, fuel, call_depth, event_state) {
                    Ok(v) => v,
                    Err(EvalAbort::JsThrow(tv)) => tv,
                    Err(EvalAbort::Lumen(e)) => return Err(e),
                };
                Ok((ControlFlow::Throw(val), ScriptValue::Undefined))
            }
            Stmt::Try {
                try_block,
                catch_param,
                catch_block,
                finally_block,
            } => {
                self.scopes.push(HashMap::new());
                let try_res = self.exec_stmt_list(
                    doc,
                    try_block,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                    in_function,
                );
                self.scopes.pop();
                let (mut cf, mut last) = try_res?;

                if let ControlFlow::Throw(err_val) = cf {
                    if let Some(cb) = catch_block {
                        let mut catch_scope = HashMap::new();
                        if let Some(param) = catch_param {
                            catch_scope.insert(param.clone(), err_val);
                        }
                        self.scopes.push(catch_scope);
                        let catch_res = self.exec_stmt_list(
                            doc,
                            cb,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                            in_function,
                        );
                        self.scopes.pop();
                        let (c_cf, c_val) = catch_res?;
                        cf = c_cf;
                        last = c_val;
                    } else {
                        cf = ControlFlow::Throw(err_val);
                    }
                }

                if let Some(fb) = finally_block {
                    self.scopes.push(HashMap::new());
                    let fin_res =
                        self.exec_stmt_list(doc, fb, fuel, call_depth, event_state, in_function);
                    self.scopes.pop();
                    let (f_cf, _) = fin_res?;
                    if !matches!(f_cf, ControlFlow::None) {
                        cf = f_cf;
                    }
                }

                Ok((cf, last))
            }
            Stmt::Break => Ok((ControlFlow::Break, ScriptValue::Undefined)),
            Stmt::Continue => Ok((ControlFlow::Continue, ScriptValue::Undefined)),
            Stmt::Expr(expr) => match self.eval_expr(doc, expr, fuel, call_depth, event_state) {
                Ok(val) => Ok((ControlFlow::None, val)),
                Err(EvalAbort::JsThrow(tv)) => Ok((ControlFlow::Throw(tv), ScriptValue::Undefined)),
                Err(EvalAbort::Lumen(e)) => Err(e),
            },
        }
    }

    fn exec_stmt_list(
        &mut self,
        doc: &mut Document,
        stmts: &[Stmt],
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
        in_function: bool,
    ) -> Result<(ControlFlow, ScriptValue), LumenError> {
        let mut last = ScriptValue::Undefined;
        for stmt in stmts {
            let (cf, val) = self.exec_stmt(
                doc,
                stmt,
                fuel,
                call_depth,
                event_state.as_deref_mut(),
                in_function,
            )?;
            last = val;
            if !matches!(cf, ControlFlow::None) {
                return Ok((cf, last));
            }
        }
        Ok((ControlFlow::None, last))
    }

    fn eval_expr(
        &mut self,
        doc: &mut Document,
        expr: &Expr,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        self.step_fuel(fuel)?;

        match expr {
            Expr::Undefined => Ok(ScriptValue::Undefined),
            Expr::Null => Ok(ScriptValue::Null),
            Expr::Bool(b) => Ok(ScriptValue::Bool(*b)),
            Expr::Number(n) => Ok(ScriptValue::Number(*n)),
            Expr::Str(s) => {
                self.alloc_heap(s.len())?;
                Ok(ScriptValue::String(s.clone()))
            }
            Expr::Ident(name) => Ok(self.lookup_var(name).unwrap_or(ScriptValue::Undefined)),
            Expr::This => Ok(self.lookup_var("this").unwrap_or(ScriptValue::Undefined)),
            Expr::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    match item {
                        ArrayItem::Expr(e) => {
                            out.push(self.eval_expr(
                                doc,
                                e,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?);
                        }
                        ArrayItem::Spread(e) => {
                            let val = self.eval_expr(
                                doc,
                                e,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?;
                            out.extend(self.extract_iterable_items(&val)?);
                        }
                    }
                }
                self.charge_array_bytes(&out)?;
                Ok(ScriptValue::Array(out))
            }
            Expr::Object(props) => {
                let mut out: Vec<(String, ScriptValue)> = Vec::with_capacity(props.len());
                let mut mem = 16usize;
                for prop in props {
                    match prop {
                        ObjectProp::KeyValue(k, v_expr) => {
                            let val = self.eval_expr(
                                doc,
                                v_expr,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?;
                            mem = mem
                                .saturating_add(k.len())
                                .saturating_add(estimate_value_bytes(&val));
                            if let Some((_, slot)) = out.iter_mut().find(|(ek, _)| ek == k) {
                                *slot = val;
                            } else {
                                out.push((k.clone(), val));
                            }
                        }
                        ObjectProp::Spread(s_expr) => {
                            let val = self.eval_expr(
                                doc,
                                s_expr,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?;
                            for (k, v) in self.extract_object_spread_pairs(&val) {
                                mem = mem
                                    .saturating_add(k.len())
                                    .saturating_add(estimate_value_bytes(&v));
                                if let Some((_, slot)) = out.iter_mut().find(|(ek, _)| ek == &k) {
                                    *slot = v;
                                } else {
                                    out.push((k, v));
                                }
                            }
                        }
                    }
                }
                self.alloc_heap(mem)?;
                Ok(ScriptValue::Object(out))
            }
            Expr::Function {
                params,
                body,
                is_async,
            } => {
                let captured = self.collect_captured_locals();
                let fn_id = self.functions.len();
                self.functions.push(CallableFn::User {
                    params: params.clone(),
                    body: body.clone(),
                    captured,
                    is_async: *is_async,
                    super_class: self.active_super_class,
                });
                Ok(ScriptValue::Function(fn_id))
            }
            Expr::Class {
                name,
                super_class,
                constructor,
                methods,
            } => {
                let class_fn_id = self.build_class_fn(
                    doc,
                    name.clone().unwrap_or_default(),
                    super_class.as_deref(),
                    constructor.as_ref(),
                    methods,
                    fuel,
                    call_depth,
                    event_state,
                )?;
                Ok(ScriptValue::Function(class_fn_id))
            }
            Expr::Await(inner) => {
                let val =
                    self.eval_expr(doc, inner, fuel, call_depth, event_state.as_deref_mut())?;
                let mut micro_budget =
                    BudgetCounter::new(LimitKind::Microtasks, self.limits.max_microtasks);
                self.drain_microtasks_and_observers(
                    doc,
                    fuel,
                    &mut micro_budget,
                    event_state.as_deref_mut(),
                )?;
                while self.has_pending_fetches()
                    && arena_promise_id(&val).is_some()
                    && self.inspect_settled_promise(&val).is_none()
                {
                    self.poll_fetches()?;
                    self.drain_microtasks_and_observers(
                        doc,
                        fuel,
                        &mut micro_budget,
                        event_state.as_deref_mut(),
                    )?;
                    if self.has_pending_fetches() && self.inspect_settled_promise(&val).is_none() {
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                }
                if let Some((ok, settled)) = self.inspect_settled_promise(&val) {
                    if ok {
                        Ok(settled)
                    } else {
                        Err(EvalAbort::JsThrow(settled))
                    }
                } else if arena_promise_id(&val).is_some() {
                    Err(EvalAbort::JsThrow(ScriptValue::String(
                        "PROMISE_PENDING".to_string(),
                    )))
                } else {
                    Ok(val)
                }
            }
            Expr::Member { object, property } => {
                let obj = self.eval_expr(doc, object, fuel, call_depth, event_state)?;
                Ok(self.get_member_value(doc, &obj, property)?)
            }
            Expr::Index { object, index } => {
                let obj =
                    self.eval_expr(doc, object, fuel, call_depth, event_state.as_deref_mut())?;
                let idx_val = self.eval_expr(doc, index, fuel, call_depth, event_state)?;
                Ok(self.get_index_value(doc, &obj, &idx_val)?)
            }
            Expr::New { callee, args } => {
                self.eval_new(doc, callee, args, fuel, call_depth, event_state)
            }
            Expr::SuperCall(args) => self.eval_super_call(doc, args, fuel, call_depth, event_state),
            Expr::SuperMember { property } => {
                let Some(super_id) = self.active_super_class else {
                    return Err(EvalAbort::Lumen(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_TYPE_ERROR",
                        "'super' referenced outside subclass method",
                    )));
                };
                Ok(self
                    .find_class_method(super_id, property)
                    .map_or(ScriptValue::Undefined, ScriptValue::Function))
            }
            Expr::Call { callee, args } => {
                let arg_vals =
                    self.eval_call_args(doc, args, fuel, call_depth, event_state.as_deref_mut())?;
                match &**callee {
                    Expr::SuperMember { property } => {
                        let Some(super_id) = self.active_super_class else {
                            return Err(EvalAbort::Lumen(record(
                                ErrorTier::Medium,
                                Subsystem::Script,
                                "SCRIPT_TYPE_ERROR",
                                "'super' method called outside subclass",
                            )));
                        };
                        let Some(method_fn_id) = self.find_class_method(super_id, property) else {
                            return Err(EvalAbort::Lumen(record(
                                ErrorTier::Medium,
                                Subsystem::Script,
                                "SCRIPT_TYPE_ERROR",
                                format!("super method '{property}' is not a function"),
                            )));
                        };
                        let this_val = self.lookup_var("this");
                        self.call_user_fn_with_this(
                            doc,
                            method_fn_id,
                            arg_vals,
                            this_val,
                            fuel,
                            call_depth,
                            event_state,
                        )
                    }
                    Expr::Member { object, property } => {
                        let mut receiver = self.eval_expr(
                            doc,
                            object,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
                        let (ret, updated_receiver) = self.call_method(
                            doc,
                            receiver.clone(),
                            property,
                            arg_vals,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
                        if let Some(updated) = updated_receiver {
                            receiver = updated;
                            if let Expr::Ident(var_name) = &**object {
                                self.assign_existing_or_global(var_name, receiver);
                            } else if let Expr::Member {
                                object: owner_expr,
                                property: owner_prop,
                            } = &**object
                            {
                                if let Ok(ScriptValue::Object(owner_pairs)) =
                                    self.eval_expr(doc, owner_expr, fuel, call_depth, event_state)
                                {
                                    let _ = set_host_object_property(
                                        self,
                                        doc,
                                        &owner_pairs,
                                        owner_prop,
                                        receiver,
                                    )?;
                                }
                            }
                        }
                        Ok(ret)
                    }
                    Expr::Ident(fn_name) => {
                        if let Some(val) = call_global_builtin(self, fn_name, &arg_vals)? {
                            return Ok(val);
                        }
                        let callee_val = self.lookup_var(fn_name).unwrap_or(ScriptValue::Undefined);
                        let ScriptValue::Function(fn_id) = callee_val else {
                            return Err(EvalAbort::Lumen(record(
                                ErrorTier::Medium,
                                Subsystem::Script,
                                "SCRIPT_TYPE_ERROR",
                                format!("'{fn_name}' is not a function"),
                            )));
                        };
                        self.call_user_fn(doc, fn_id, arg_vals, fuel, call_depth, event_state)
                    }
                    other => {
                        let callee_val = self.eval_expr(
                            doc,
                            other,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
                        let ScriptValue::Function(fn_id) = callee_val else {
                            return Err(EvalAbort::Lumen(record(
                                ErrorTier::Medium,
                                Subsystem::Script,
                                "SCRIPT_TYPE_ERROR",
                                "callee is not a function",
                            )));
                        };
                        self.call_user_fn(doc, fn_id, arg_vals, fuel, call_depth, event_state)
                    }
                }
            }
            Expr::Unary { op, expr } => {
                let v = self.eval_expr(doc, expr, fuel, call_depth, event_state)?;
                Ok(match op {
                    UnaryOp::Not => ScriptValue::Bool(!v.is_truthy()),
                    UnaryOp::Neg => ScriptValue::Number(-v.to_number()),
                    UnaryOp::Pos => ScriptValue::Number(v.to_number()),
                    UnaryOp::Typeof => ScriptValue::String(v.type_of().to_string()),
                })
            }
            Expr::Update { target, op, prefix } => {
                let delta = match op {
                    UpdateOp::Inc => 1.0,
                    UpdateOp::Dec => -1.0,
                };
                self.eval_update(doc, target, delta, *prefix, fuel, call_depth, event_state)
            }
            Expr::Binary { op, left, right } => {
                let lv = self.eval_expr(doc, left, fuel, call_depth, event_state.as_deref_mut())?;
                let rv = self.eval_expr(doc, right, fuel, call_depth, event_state)?;
                Ok(self.eval_binary(*op, lv, rv)?)
            }
            Expr::Logical { op, left, right } => {
                let lv = self.eval_expr(doc, left, fuel, call_depth, event_state.as_deref_mut())?;
                match op {
                    LogicalOp::And => {
                        if lv.is_truthy() {
                            self.eval_expr(doc, right, fuel, call_depth, event_state)
                        } else {
                            Ok(lv)
                        }
                    }
                    LogicalOp::Or => {
                        if lv.is_truthy() {
                            Ok(lv)
                        } else {
                            self.eval_expr(doc, right, fuel, call_depth, event_state)
                        }
                    }
                }
            }
            Expr::Ternary {
                cond,
                then_expr,
                else_expr,
            } => {
                let cv = self.eval_expr(doc, cond, fuel, call_depth, event_state.as_deref_mut())?;
                if cv.is_truthy() {
                    self.eval_expr(doc, then_expr, fuel, call_depth, event_state)
                } else {
                    self.eval_expr(doc, else_expr, fuel, call_depth, event_state)
                }
            }
            Expr::Assign { target, op, value } => {
                let rhs =
                    self.eval_expr(doc, value, fuel, call_depth, event_state.as_deref_mut())?;
                self.eval_assign(doc, target, *op, rhs, fuel, call_depth, event_state)
            }
        }
    }

    fn eval_binary(
        &mut self,
        op: BinaryOp,
        left: ScriptValue,
        right: ScriptValue,
    ) -> Result<ScriptValue, LumenError> {
        match op {
            BinaryOp::Add => {
                if matches!(left, ScriptValue::String(_)) || matches!(right, ScriptValue::String(_))
                {
                    let mut combined = left.to_js_string();
                    let r = right.to_js_string();
                    self.alloc_heap(combined.len().saturating_add(r.len()))?;
                    combined.push_str(&r);
                    Ok(ScriptValue::String(combined))
                } else {
                    Ok(ScriptValue::Number(left.to_number() + right.to_number()))
                }
            }
            BinaryOp::Sub => Ok(ScriptValue::Number(left.to_number() - right.to_number())),
            BinaryOp::Mul => Ok(ScriptValue::Number(left.to_number() * right.to_number())),
            BinaryOp::Div => Ok(ScriptValue::Number(left.to_number() / right.to_number())),
            BinaryOp::Mod => Ok(ScriptValue::Number(left.to_number() % right.to_number())),
            BinaryOp::Lt => Ok(ScriptValue::Bool(compare_lt(&left, &right))),
            BinaryOp::Le => Ok(ScriptValue::Bool(compare_le(&left, &right))),
            BinaryOp::Gt => Ok(ScriptValue::Bool(compare_lt(&right, &left))),
            BinaryOp::Ge => Ok(ScriptValue::Bool(compare_le(&right, &left))),
            BinaryOp::StrictEq => Ok(ScriptValue::Bool(strict_eq(&left, &right))),
            BinaryOp::StrictNe => Ok(ScriptValue::Bool(!strict_eq(&left, &right))),
            BinaryOp::Eq => Ok(ScriptValue::Bool(loose_eq(&left, &right))),
            BinaryOp::Ne => Ok(ScriptValue::Bool(!loose_eq(&left, &right))),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_update(
        &mut self,
        doc: &mut Document,
        target: &AssignTarget,
        delta: f64,
        prefix: bool,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let cur = match target {
            AssignTarget::Ident(name) => self.lookup_var(name).unwrap_or(ScriptValue::Undefined),
            AssignTarget::Member { object, property } => {
                let obj =
                    self.eval_expr(doc, object, fuel, call_depth, event_state.as_deref_mut())?;
                self.get_member_value(doc, &obj, property)?
            }
            AssignTarget::Index { object, index } => {
                let obj =
                    self.eval_expr(doc, object, fuel, call_depth, event_state.as_deref_mut())?;
                let idx =
                    self.eval_expr(doc, index, fuel, call_depth, event_state.as_deref_mut())?;
                self.get_index_value(doc, &obj, &idx)?
            }
        };
        let old_num = cur.to_number();
        let new_val = ScriptValue::Number(old_num + delta);
        let _ = self.eval_assign(
            doc,
            target,
            AssignOp::Assign,
            new_val.clone(),
            fuel,
            call_depth,
            event_state,
        )?;
        Ok(if prefix {
            new_val
        } else {
            ScriptValue::Number(old_num)
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_assign(
        &mut self,
        doc: &mut Document,
        target: &AssignTarget,
        op: AssignOp,
        rhs: ScriptValue,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        match target {
            AssignTarget::Ident(name) => {
                let final_val = if op == AssignOp::Assign {
                    rhs
                } else {
                    let cur = self.lookup_var(name).unwrap_or(ScriptValue::Undefined);
                    let bin = assign_op_to_binary(op);
                    self.eval_binary(bin, cur, rhs)?
                };
                self.assign_existing_or_global(name, final_val.clone());
                Ok(final_val)
            }
            AssignTarget::Member { object, property } => {
                let obj =
                    self.eval_expr(doc, object, fuel, call_depth, event_state.as_deref_mut())?;
                let final_val = if op == AssignOp::Assign {
                    rhs
                } else {
                    let cur = self.get_member_value(doc, &obj, property)?;
                    self.eval_binary(assign_op_to_binary(op), cur, rhs)?
                };
                if let ScriptValue::Element(node_id) = obj {
                    set_element_property(self, doc, node_id, property, final_val.clone())?;
                } else if let ScriptValue::Object(mut pairs) = obj {
                    if !set_host_object_property(self, doc, &pairs, property, final_val.clone())? {
                        if let Some((_, slot)) = pairs.iter_mut().find(|(k, _)| k == property) {
                            *slot = final_val.clone();
                        } else {
                            self.alloc_heap(
                                property
                                    .len()
                                    .saturating_add(estimate_value_bytes(&final_val)),
                            )?;
                            pairs.push((property.clone(), final_val.clone()));
                        }
                        if let Expr::Ident(var_name) = &**object {
                            self.assign_existing_or_global(var_name, ScriptValue::Object(pairs));
                        }
                    }
                }
                Ok(final_val)
            }
            AssignTarget::Index { object, index } => {
                let mut obj =
                    self.eval_expr(doc, object, fuel, call_depth, event_state.as_deref_mut())?;
                let idx_val = self.eval_expr(doc, index, fuel, call_depth, event_state)?;
                let final_val = if op == AssignOp::Assign {
                    rhs
                } else {
                    let cur = self.get_index_value(doc, &obj, &idx_val)?;
                    self.eval_binary(assign_op_to_binary(op), cur, rhs)?
                };
                if let ScriptValue::Array(ref mut items) = obj {
                    let idx_f = idx_val.to_number();
                    if idx_f >= 0.0 && idx_f.is_finite() {
                        let idx = idx_f as usize;
                        if idx < items.len() {
                            items[idx] = final_val.clone();
                        } else if idx == items.len() {
                            self.alloc_heap(estimate_value_bytes(&final_val))?;
                            items.push(final_val.clone());
                        }
                        if let Expr::Ident(var_name) = &**object {
                            self.assign_existing_or_global(var_name, obj);
                        }
                    }
                } else if let ScriptValue::Object(mut pairs) = obj {
                    let key = idx_val.to_js_string();
                    if !set_host_object_property(self, doc, &pairs, &key, final_val.clone())? {
                        if let Some((_, slot)) = pairs.iter_mut().find(|(k, _)| k == &key) {
                            *slot = final_val.clone();
                        } else {
                            self.alloc_heap(
                                key.len().saturating_add(estimate_value_bytes(&final_val)),
                            )?;
                            pairs.push((key, final_val.clone()));
                        }
                        if let Expr::Ident(var_name) = &**object {
                            self.assign_existing_or_global(var_name, ScriptValue::Object(pairs));
                        }
                    }
                }
                Ok(final_val)
            }
        }
    }

    fn get_member_value(
        &self,
        doc: &Document,
        obj: &ScriptValue,
        prop: &str,
    ) -> Result<ScriptValue, LumenError> {
        match obj {
            ScriptValue::Element(node_id) => get_element_property(self, doc, *node_id, prop),
            ScriptValue::Array(items) => match prop {
                "length" => Ok(ScriptValue::Number(items.len() as f64)),
                _ => Ok(ScriptValue::Undefined),
            },
            ScriptValue::String(s) => match prop {
                "length" => Ok(ScriptValue::Number(s.chars().count() as f64)),
                _ => Ok(ScriptValue::Undefined),
            },
            ScriptValue::Object(pairs) => {
                if let Some(host_val) = get_host_object_property(self, doc, pairs, prop)? {
                    return Ok(host_val);
                }
                Ok(pairs
                    .iter()
                    .find(|(k, _)| k == prop)
                    .map_or(ScriptValue::Undefined, |(_, v)| v.clone()))
            }
            _ => Ok(ScriptValue::Undefined),
        }
    }

    fn get_index_value(
        &self,
        doc: &Document,
        obj: &ScriptValue,
        idx_val: &ScriptValue,
    ) -> Result<ScriptValue, LumenError> {
        match obj {
            ScriptValue::Array(items) => {
                let n = idx_val.to_number();
                if n >= 0.0 && n.is_finite() {
                    Ok(items
                        .get(n as usize)
                        .cloned()
                        .unwrap_or(ScriptValue::Undefined))
                } else {
                    Ok(ScriptValue::Undefined)
                }
            }
            ScriptValue::String(s) => {
                let n = idx_val.to_number();
                if n >= 0.0 && n.is_finite() {
                    Ok(s.chars()
                        .nth(n as usize)
                        .map_or(ScriptValue::Undefined, |c| {
                            ScriptValue::String(c.to_string())
                        }))
                } else {
                    Ok(ScriptValue::Undefined)
                }
            }
            ScriptValue::Object(pairs) => {
                let key = idx_val.to_js_string();
                if let Some(host_val) = get_host_object_property(self, doc, pairs, &key)? {
                    return Ok(host_val);
                }
                Ok(pairs
                    .iter()
                    .find(|(k, _)| k == &key)
                    .map_or(ScriptValue::Undefined, |(_, v)| v.clone()))
            }
            _ => Ok(ScriptValue::Undefined),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn call_method(
        &mut self,
        doc: &mut Document,
        receiver: ScriptValue,
        method: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        match receiver {
            ScriptValue::Function(fn_id) if fn_id == self.host_fns.promise => match method {
                "resolve" => {
                    let val = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                    if matches!(val, ScriptValue::Object(ref p) if matches!(host_object_tag(p), Some("promise" | "arena_promise")))
                    {
                        return Ok((val, None));
                    }
                    let pid = self.alloc_promise(PromiseStatus::Fulfilled(val))?;
                    Ok((make_arena_promise_object(pid), None))
                }
                "reject" => {
                    let err = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                    let pid = self.alloc_promise(PromiseStatus::Rejected(err))?;
                    Ok((make_arena_promise_object(pid), None))
                }
                _ => Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    format!("unknown Promise method '{method}'"),
                ))),
            },
            ScriptValue::Element(node_id) => {
                if method == "dispatchEvent" {
                    let res = self.dispatch_script_event(
                        doc,
                        node_id,
                        &args,
                        fuel,
                        call_depth,
                        event_state,
                    )?;
                    return Ok((res, None));
                }
                let res = call_element_method(self, doc, node_id, method, args)?;
                Ok((res, None))
            }
            ScriptValue::Object(pairs) => {
                if host_object_tag(&pairs) == Some("arena_promise") {
                    if let Some(pid) = arena_promise_id(&ScriptValue::Object(pairs.clone())) {
                        let fn_arg = |idx: usize| -> Option<usize> {
                            match args.get(idx) {
                                Some(ScriptValue::Function(id)) => Some(*id),
                                _ => None,
                            }
                        };
                        match method {
                            "then" => {
                                let child_id = self.alloc_promise(PromiseStatus::Pending)?;
                                self.attach_promise_reaction(
                                    pid,
                                    PromiseReaction {
                                        on_fulfilled: fn_arg(0),
                                        on_rejected: fn_arg(1),
                                        on_finally: None,
                                        child_promise_id: child_id,
                                    },
                                )?;
                                return Ok((make_arena_promise_object(child_id), None));
                            }
                            "catch" => {
                                let child_id = self.alloc_promise(PromiseStatus::Pending)?;
                                self.attach_promise_reaction(
                                    pid,
                                    PromiseReaction {
                                        on_fulfilled: None,
                                        on_rejected: fn_arg(0),
                                        on_finally: None,
                                        child_promise_id: child_id,
                                    },
                                )?;
                                return Ok((make_arena_promise_object(child_id), None));
                            }
                            "finally" => {
                                let child_id = self.alloc_promise(PromiseStatus::Pending)?;
                                self.attach_promise_reaction(
                                    pid,
                                    PromiseReaction {
                                        on_fulfilled: None,
                                        on_rejected: None,
                                        on_finally: fn_arg(0),
                                        child_promise_id: child_id,
                                    },
                                )?;
                                return Ok((make_arena_promise_object(child_id), None));
                            }
                            _ => {}
                        }
                    }
                }
                if host_object_tag(&pairs) == Some("promise") {
                    if let Some(err_val) = pairs
                        .iter()
                        .find(|(k, _)| k == "__lumen_error")
                        .map(|(_, v)| v.clone())
                    {
                        match method {
                            "catch" => {
                                if let Some(ScriptValue::Function(fn_id)) = args.first() {
                                    return Ok((
                                        self.invoke_inline_promise_cb(
                                            doc,
                                            *fn_id,
                                            vec![err_val],
                                            fuel,
                                            call_depth,
                                            event_state,
                                        )?,
                                        None,
                                    ));
                                }
                                return Ok((ScriptValue::Object(pairs), None));
                            }
                            "then" => {
                                if let Some(ScriptValue::Function(fn_id)) = args.get(1) {
                                    return Ok((
                                        self.invoke_inline_promise_cb(
                                            doc,
                                            *fn_id,
                                            vec![err_val],
                                            fuel,
                                            call_depth,
                                            event_state,
                                        )?,
                                        None,
                                    ));
                                }
                                return Ok((ScriptValue::Object(pairs), None));
                            }
                            "finally" => {
                                if let Some(ScriptValue::Function(fn_id)) = args.first() {
                                    match self.call_user_fn(
                                        doc,
                                        *fn_id,
                                        Vec::new(),
                                        fuel,
                                        call_depth,
                                        event_state,
                                    ) {
                                        Ok(_) => return Ok((ScriptValue::Object(pairs), None)),
                                        Err(EvalAbort::JsThrow(tv)) => {
                                            return Ok((
                                                make_rejected_promise(tv.to_js_string()),
                                                None,
                                            ))
                                        }
                                        Err(EvalAbort::Lumen(e)) => {
                                            return Err(EvalAbort::Lumen(e))
                                        }
                                    }
                                }
                                return Ok((ScriptValue::Object(pairs), None));
                            }
                            _ => return Ok((ScriptValue::Object(pairs), None)),
                        }
                    }
                    if let Some(resolved) = pairs
                        .iter()
                        .find(|(k, _)| k == "__lumen_value")
                        .map(|(_, v)| v.clone())
                    {
                        match method {
                            "then" => {
                                if let Some(ScriptValue::Function(fn_id)) = args.first() {
                                    return Ok((
                                        self.invoke_inline_promise_cb(
                                            doc,
                                            *fn_id,
                                            vec![resolved],
                                            fuel,
                                            call_depth,
                                            event_state,
                                        )?,
                                        None,
                                    ));
                                }
                                return Ok((ScriptValue::Object(pairs), None));
                            }
                            "catch" => return Ok((ScriptValue::Object(pairs), None)),
                            "finally" => {
                                if let Some(ScriptValue::Function(fn_id)) = args.first() {
                                    match self.call_user_fn(
                                        doc,
                                        *fn_id,
                                        Vec::new(),
                                        fuel,
                                        call_depth,
                                        event_state,
                                    ) {
                                        Ok(_) => return Ok((ScriptValue::Object(pairs), None)),
                                        Err(EvalAbort::JsThrow(tv)) => {
                                            return Ok((
                                                make_rejected_promise(tv.to_js_string()),
                                                None,
                                            ))
                                        }
                                        Err(EvalAbort::Lumen(e)) => {
                                            return Err(EvalAbort::Lumen(e))
                                        }
                                    }
                                }
                                return Ok((ScriptValue::Object(pairs), None));
                            }
                            _ => {
                                return self.call_method(
                                    doc,
                                    resolved,
                                    method,
                                    args,
                                    fuel,
                                    call_depth,
                                    event_state,
                                );
                            }
                        }
                    }
                }
                if host_object_tag(&pairs) == Some("abort_controller") && method == "abort" {
                    if let Some(sig_id) = host_usize_field(&pairs, "__lumen_signal_id") {
                        self.trigger_abort(
                            doc,
                            sig_id,
                            args.first().cloned(),
                            fuel,
                            call_depth,
                            event_state,
                        )?;
                    }
                    return Ok((ScriptValue::Undefined, None));
                }
                if host_object_tag(&pairs) == Some("map") && method == "forEach" {
                    if let (Some(map_id), Some(ScriptValue::Function(fn_id))) =
                        (host_usize_field(&pairs, "__lumen_map_id"), args.first())
                    {
                        let entries = self.maps.get(map_id).cloned().unwrap_or_default();
                        let receiver_obj = ScriptValue::Object(pairs);
                        for (k, v) in entries {
                            self.step_fuel(fuel)?;
                            let _ = self.call_user_fn(
                                doc,
                                *fn_id,
                                vec![v, k, receiver_obj.clone()],
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?;
                        }
                    }
                    return Ok((ScriptValue::Undefined, None));
                }
                if host_object_tag(&pairs) == Some("set") && method == "forEach" {
                    if let (Some(set_id), Some(ScriptValue::Function(fn_id))) =
                        (host_usize_field(&pairs, "__lumen_set_id"), args.first())
                    {
                        let values = self.sets.get(set_id).cloned().unwrap_or_default();
                        let receiver_obj = ScriptValue::Object(pairs);
                        for v in values {
                            self.step_fuel(fuel)?;
                            let _ = self.call_user_fn(
                                doc,
                                *fn_id,
                                vec![v.clone(), v, receiver_obj.clone()],
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?;
                        }
                    }
                    return Ok((ScriptValue::Undefined, None));
                }
                if let Some(res) = call_host_object_method(
                    self,
                    doc,
                    &pairs,
                    method,
                    args.clone(),
                    event_state.as_deref_mut(),
                )? {
                    return Ok((res, None));
                }
                if let Some(ScriptValue::Function(fn_id)) =
                    get_host_object_property(self, doc, &pairs, method)?
                {
                    let res = self.call_user_fn_with_this(
                        doc,
                        fn_id,
                        args,
                        Some(ScriptValue::Object(pairs)),
                        fuel,
                        call_depth,
                        event_state,
                    )?;
                    return Ok((res, None));
                }
                let maybe_fn = pairs
                    .iter()
                    .find(|(k, _)| k == method)
                    .and_then(|(_, v)| match v {
                        ScriptValue::Function(fid) => Some(*fid),
                        _ => None,
                    });
                if let Some(fn_id) = maybe_fn {
                    let res = self.call_user_fn_with_this(
                        doc,
                        fn_id,
                        args,
                        Some(ScriptValue::Object(pairs)),
                        fuel,
                        call_depth,
                        event_state,
                    )?;
                    return Ok((res, None));
                }
                Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    format!("method '{method}' not found on object"),
                )))
            }
            ScriptValue::Array(mut items) => match method {
                "push" => {
                    self.charge_array_bytes(&args)?;
                    items.extend(args);
                    let len = items.len() as f64;
                    Ok((ScriptValue::Number(len), Some(ScriptValue::Array(items))))
                }
                "pop" => {
                    let popped = items.pop().unwrap_or(ScriptValue::Undefined);
                    Ok((popped, Some(ScriptValue::Array(items))))
                }
                "join" => {
                    let sep = args
                        .first()
                        .map_or_else(|| ",".to_string(), ScriptValue::to_js_string);
                    let joined = items
                        .iter()
                        .map(ScriptValue::to_js_string)
                        .collect::<Vec<_>>()
                        .join(&sep);
                    self.alloc_heap(joined.len())?;
                    Ok((ScriptValue::String(joined), None))
                }
                "includes" => {
                    let target = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                    let found = items.iter().any(|item| strict_eq(item, &target));
                    Ok((ScriptValue::Bool(found), None))
                }
                "forEach" => {
                    if let Some(ScriptValue::Function(fn_id)) = args.first() {
                        for (idx, item) in items.iter().cloned().enumerate() {
                            self.step_fuel(fuel)?;
                            let _ = self.call_user_fn(
                                doc,
                                *fn_id,
                                vec![item, ScriptValue::Number(idx as f64)],
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?;
                        }
                    }
                    Ok((ScriptValue::Undefined, None))
                }
                _ => Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    format!("unknown array method '{method}'"),
                ))),
            },
            ScriptValue::String(s) => match method {
                "trim" => {
                    let res = s.trim().to_string();
                    self.alloc_heap(res.len())?;
                    Ok((ScriptValue::String(res), None))
                }
                "toUpperCase" => {
                    let res = s.to_uppercase();
                    self.alloc_heap(res.len())?;
                    Ok((ScriptValue::String(res), None))
                }
                "toLowerCase" => {
                    let res = s.to_lowercase();
                    self.alloc_heap(res.len())?;
                    Ok((ScriptValue::String(res), None))
                }
                "includes" => {
                    let sub = args
                        .first()
                        .map(ScriptValue::to_js_string)
                        .unwrap_or_default();
                    Ok((ScriptValue::Bool(s.contains(&sub)), None))
                }
                "startsWith" => {
                    let pre = args
                        .first()
                        .map(ScriptValue::to_js_string)
                        .unwrap_or_default();
                    Ok((ScriptValue::Bool(s.starts_with(&pre)), None))
                }
                "endsWith" => {
                    let suf = args
                        .first()
                        .map(ScriptValue::to_js_string)
                        .unwrap_or_default();
                    Ok((ScriptValue::Bool(s.ends_with(&suf)), None))
                }
                "split" => {
                    let sep = args
                        .first()
                        .map(ScriptValue::to_js_string)
                        .unwrap_or_default();
                    let parts: Vec<ScriptValue> = if sep.is_empty() {
                        s.chars()
                            .map(|c| ScriptValue::String(c.to_string()))
                            .collect()
                    } else {
                        s.split(&sep)
                            .map(|part| ScriptValue::String(part.to_string()))
                            .collect()
                    };
                    self.charge_array_bytes(&parts)?;
                    Ok((ScriptValue::Array(parts), None))
                }
                "replace" => {
                    let from = args
                        .first()
                        .map(ScriptValue::to_js_string)
                        .unwrap_or_default();
                    let to = args
                        .get(1)
                        .map(ScriptValue::to_js_string)
                        .unwrap_or_default();
                    let out = s.replacen(&from, &to, 1);
                    self.alloc_heap(out.len())?;
                    Ok((ScriptValue::String(out), None))
                }
                "slice" => {
                    let chars: Vec<char> = s.chars().collect();
                    let len = chars.len() as isize;
                    let raw_start = args.first().map_or(0, |v| v.to_number() as isize);
                    let raw_end = args.get(1).map_or(len, |v| v.to_number() as isize);
                    let start = resolve_slice_index(raw_start, len);
                    let end = resolve_slice_index(raw_end, len);
                    let res: String = if start < end {
                        chars[start..end].iter().collect()
                    } else {
                        String::new()
                    };
                    self.alloc_heap(res.len())?;
                    Ok((ScriptValue::String(res), None))
                }
                _ => Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    format!("unknown string method '{method}'"),
                ))),
            },
            _ => Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                format!("cannot call method '{method}' on non-object value"),
            ))),
        }
    }

    fn invoke_inline_promise_cb(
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

    fn call_user_fn(
        &mut self,
        doc: &mut Document,
        fn_id: usize,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        self.call_user_fn_with_this(doc, fn_id, args, None, fuel, call_depth, event_state)
    }

    #[allow(clippy::too_many_arguments)]
    fn call_user_fn_with_this(
        &mut self,
        doc: &mut Document,
        fn_id: usize,
        args: Vec<ScriptValue>,
        this_val: Option<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let next_depth = call_depth.saturating_add(1);
        if let Err(violation) = check_limit(
            LimitKind::ScriptCallDepth,
            next_depth,
            self.limits.max_script_call_depth,
        ) {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            )));
        }

        let Some(func) = self.functions.get(fn_id).cloned() else {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                "referenced function does not exist",
            )));
        };

        let (params, body, captured, is_async, fn_super_class) = match func {
            CallableFn::Host(builtin) => {
                return match builtin {
                    HostBuiltin::Url => Ok(construct_url(self, &args)?),
                    HostBuiltin::UrlSearchParams => Ok(construct_url_search_params(self, &args)?),
                    HostBuiltin::MutationObserver => Ok(construct_mutation_observer(self, &args)?),
                    HostBuiltin::Promise => {
                        self.builtin_promise(doc, &args, fuel, next_depth, event_state)
                    }
                    HostBuiltin::PromiseResolve(pid) => {
                        let val = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                        self.settle_promise(pid, true, val)?;
                        Ok(ScriptValue::Undefined)
                    }
                    HostBuiltin::PromiseReject(pid) => {
                        let err = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                        self.settle_promise(pid, false, err)?;
                        Ok(ScriptValue::Undefined)
                    }
                    HostBuiltin::SetTimeout => Ok(self.builtin_set_timeout(&args)?),
                    HostBuiltin::ClearTimeout | HostBuiltin::CancelAnimationFrame => {
                        Ok(self.builtin_clear_timer(&args))
                    }
                    HostBuiltin::RequestAnimationFrame => Ok(self.builtin_raf(&args)?),
                    HostBuiltin::Fetch => {
                        self.execute_fetch_builtin(doc, &args, fuel, call_depth, event_state)
                    }
                    HostBuiltin::Error => Ok(ScriptValue::Object(vec![
                        ("name".to_string(), ScriptValue::String("Error".to_string())),
                        (
                            "message".to_string(),
                            ScriptValue::String(
                                args.first()
                                    .map_or_else(String::new, ScriptValue::to_js_string),
                            ),
                        ),
                    ])),
                    HostBuiltin::Map => Ok(self.construct_map(&args)?),
                    HostBuiltin::Set => Ok(self.construct_set(&args)?),
                    HostBuiltin::Event => Ok(construct_event(self, &args, false)?),
                    HostBuiltin::CustomEvent => Ok(construct_event(self, &args, true)?),
                    HostBuiltin::AbortController => Ok(construct_abort_controller(self)?),
                };
            }
            CallableFn::Class(def) => {
                return Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    format!(
                        "Class constructor '{}' cannot be invoked without 'new'",
                        def.name
                    ),
                )));
            }
            CallableFn::User {
                params,
                body,
                captured,
                is_async,
                super_class,
            } => (params, body, captured, is_async, super_class),
        };

        let mut frame = captured;
        if let Some(tv) = this_val {
            frame.insert("this".to_string(), tv);
        }
        for (idx, param) in params.iter().enumerate() {
            frame.insert(
                param.clone(),
                args.get(idx).cloned().unwrap_or(ScriptValue::Undefined),
            );
        }

        let prev_super = self.active_super_class;
        self.active_super_class = fn_super_class;
        let saved_scopes = self.scopes.split_off(1);
        self.scopes.push(frame);
        let exec_res = self.exec_stmt_list(doc, &body, fuel, next_depth, event_state, true);
        self.scopes.truncate(1);
        self.scopes.extend(saved_scopes);
        self.active_super_class = prev_super;

        let (cf, _) = exec_res?;
        if is_async {
            let pid = match cf {
                ControlFlow::Return(val) => self.alloc_promise(PromiseStatus::Fulfilled(val))?,
                ControlFlow::Throw(err_val) => {
                    self.alloc_promise(PromiseStatus::Rejected(err_val))?
                }
                _ => self.alloc_promise(PromiseStatus::Fulfilled(ScriptValue::Undefined))?,
            };
            return Ok(make_arena_promise_object(pid));
        }

        match cf {
            ControlFlow::Return(val) => Ok(val),
            ControlFlow::Throw(err_val) => Err(EvalAbort::JsThrow(err_val)),
            _ => Ok(ScriptValue::Undefined),
        }
    }

    fn builtin_promise(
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
            Err(EvalAbort::Lumen(e)) => return Err(EvalAbort::Lumen(e)),
        }
        Ok(make_arena_promise_object(pid))
    }

    fn collect_captured_locals(&self) -> HashMap<String, ScriptValue> {
        let mut captured = HashMap::new();
        for scope in self.scopes.iter().skip(1) {
            for (k, v) in scope {
                captured.insert(k.clone(), v.clone());
            }
        }
        captured
    }

    fn lookup_var(&self, name: &str) -> Option<ScriptValue> {
        for scope in self.scopes.iter().rev() {
            if let Some(val) = scope.get(name) {
                return Some(val.clone());
            }
        }
        None
    }

    fn assign_existing_or_global(&mut self, name: &str, val: ScriptValue) {
        for scope in self.scopes.iter_mut().rev() {
            if let Some(slot) = scope.get_mut(name) {
                *slot = val;
                return;
            }
        }
        if let Some(global_scope) = self.scopes.first_mut() {
            global_scope.insert(name.to_owned(), val);
        }
    }

    fn execute_fetch_builtin(
        &mut self,
        doc: &mut Document,
        args: &[ScriptValue],
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let mut method = "GET".to_string();
        let mut req_headers: Vec<(String, String)> = Vec::new();
        let mut req_body: Option<String> = None;

        let mut signal = None;
        if let Some(ScriptValue::Object(init_pairs)) = args.get(1) {
            if let Some((_, ScriptValue::Object(pairs))) =
                init_pairs.iter().find(|(k, _)| k == "signal")
            {
                if host_object_tag(pairs) == Some("abort_signal") {
                    signal = host_usize_field(pairs, "__lumen_signal_id");
                }
            }
            if signal
                .and_then(|id| self.abort_signals.get(id))
                .is_some_and(|s| s.aborted)
            {
                return Ok(make_rejected_promise(
                    "AbortError: The operation was aborted".into(),
                ));
            }

            if let Some((_, m_val)) = init_pairs.iter().find(|(k, _)| k == "method") {
                if !matches!(m_val, ScriptValue::Undefined | ScriptValue::Null) {
                    let normalized = m_val.to_js_string().trim().to_ascii_uppercase();
                    if !matches!(
                        normalized.as_str(),
                        "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS"
                    ) {
                        return Ok(make_rejected_promise(format!(
                            "FETCH_INVALID_METHOD: unsupported HTTP method '{normalized}'"
                        )));
                    }
                    method = normalized;
                }
            }

            if let Some((_, h_val)) = init_pairs.iter().find(|(k, _)| k == "headers") {
                match h_val {
                    ScriptValue::Object(h_pairs) => {
                        if host_object_tag(h_pairs) == Some("headers") {
                            if let Some((_, ScriptValue::Array(entries))) =
                                h_pairs.iter().find(|(k, _)| k == "__lumen_headers")
                            {
                                for entry in entries {
                                    if let ScriptValue::Array(kv) = entry {
                                        if let (Some(k), Some(v)) = (kv.first(), kv.get(1)) {
                                            req_headers.push((k.to_js_string(), v.to_js_string()));
                                        }
                                    }
                                }
                            }
                        } else {
                            for (k, v) in h_pairs {
                                if !k.starts_with("__lumen_") {
                                    req_headers.push((k.clone(), v.to_js_string()));
                                }
                            }
                        }
                    }
                    ScriptValue::Array(entries) => {
                        for entry in entries {
                            if let ScriptValue::Array(kv) = entry {
                                if let (Some(k), Some(v)) = (kv.first(), kv.get(1)) {
                                    req_headers.push((k.to_js_string(), v.to_js_string()));
                                }
                            }
                        }
                    }
                    _ => {}
                }
                let hdr_bytes: usize = req_headers
                    .iter()
                    .map(|(k, v)| k.len().saturating_add(v.len()).saturating_add(16))
                    .sum();
                self.alloc_heap(hdr_bytes)?;
            }

            if let Some((_, b_val)) = init_pairs.iter().find(|(k, _)| k == "body") {
                if !matches!(b_val, ScriptValue::Undefined | ScriptValue::Null) {
                    let body_str = b_val.to_js_string();
                    if let Err(violation) = check_limit(
                        LimitKind::HttpBodyBytes,
                        body_str.len(),
                        self.limits.max_http_body_bytes,
                    ) {
                        return Err(EvalAbort::Lumen(record(
                            ErrorTier::Medium,
                            Subsystem::Script,
                            violation.kind.as_str(),
                            violation.to_string(),
                        )));
                    }
                    self.alloc_heap(body_str.len())?;
                    req_body = Some(body_str);
                }
            }
        }

        let Some(url_val) = args.first() else {
            let err = record(
                ErrorTier::Medium,
                Subsystem::Script,
                "FETCH_ORIGIN_DENIED",
                "fetch() requires a non-empty URL",
            );
            return Ok(make_rejected_promise(format!(
                "FETCH_ORIGIN_DENIED: {}",
                err.message
            )));
        };
        let raw_url = url_val.to_js_string();
        let trimmed = raw_url.trim();
        if let Err(violation) = check_limit(
            LimitKind::UrlBytes,
            trimmed.len(),
            self.limits.max_url_bytes,
        ) {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            )));
        }
        if trimmed.is_empty() {
            let err = record(
                ErrorTier::Medium,
                Subsystem::Script,
                "FETCH_ORIGIN_DENIED",
                "fetch() URL must not be empty",
            );
            return Ok(make_rejected_promise(format!(
                "FETCH_ORIGIN_DENIED: {}",
                err.message
            )));
        }

        let lower = trimmed.to_ascii_lowercase();
        let blocked_scheme = ["file:", "javascript:", "ftp:", "vbscript:"]
            .into_iter()
            .any(|prefix| lower.starts_with(prefix));
        let has_dotdot = trimmed.split(['/', '\\']).any(|seg| seg == "..");
        if blocked_scheme || has_dotdot {
            let scheme_label = trimmed
                .split(':')
                .next()
                .filter(|_| trimmed.contains(':'))
                .unwrap_or("relative");
            let err = record(
                ErrorTier::Medium,
                Subsystem::Script,
                "FETCH_ORIGIN_DENIED",
                format!("fetch() blocked unsafe or cross-origin URL ({scheme_label})"),
            );
            return Ok(make_rejected_promise(format!(
                "FETCH_ORIGIN_DENIED: {}",
                err.message
            )));
        }

        let resolved_resp: Result<ScriptFetchResponse, LumenError> = if lower.starts_with("data:") {
            match decode_fetch_data_url(trimmed, self.limits.max_http_body_bytes) {
                Ok((status, body)) => Ok(ScriptFetchResponse {
                    status,
                    headers: vec![("content-type".to_string(), "text/plain".to_string())],
                    body,
                }),
                Err((code, msg)) => {
                    let err = record(ErrorTier::Medium, Subsystem::Script, code, msg);
                    if code == LimitKind::HttpBodyBytes.as_str() {
                        return Err(EvalAbort::Lumen(err));
                    }
                    return Ok(make_rejected_promise(format!("{code}: {}", err.message)));
                }
            }
        } else if let Some((status, body)) = self.fetch_resources.get(trimmed) {
            Ok(ScriptFetchResponse {
                status: *status,
                headers: Vec::new(),
                body: body.clone(),
            })
        } else if let Some(resolver) = self.fetch_resolver.0.clone() {
            let target_url = if lower.starts_with("http://") || lower.starts_with("https://") {
                trimmed.to_string()
            } else if let Some(abs) = resolve_relative_http_url(&self.location_href, trimmed) {
                abs
            } else {
                let err = record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "FETCH_NOT_FOUND",
                    "fetch() requested unregistered offline resource",
                );
                return Ok(make_rejected_promise(format!(
                    "FETCH_NOT_FOUND: {}",
                    err.message
                )));
            };
            let req = ScriptFetchRequest {
                url: target_url,
                method,
                headers: req_headers,
                body: req_body,
            };
            if let Some(authorize) = self
                .interactive_fetch
                .filter(|_| !matches!(args.get(1), Some(ScriptValue::Function(_))))
            {
                if let Err(err) = authorize() {
                    return Ok(make_rejected_promise(err.code.to_string()));
                }
                let pid = self.alloc_promise(PromiseStatus::Pending)?;
                match crate::background_fetch::PendingFetch::start(
                    pid,
                    signal,
                    resolver,
                    self.origin.clone(),
                    req,
                    self.pending_fetches.len(),
                    self.limits.max_subresources_per_document,
                ) {
                    Ok(job) => self.pending_fetches.push(job),
                    Err(err) => {
                        self.settle_promise(pid, false, ScriptValue::String(err.code.to_string()))?
                    }
                }
                return Ok(make_arena_promise_object(pid));
            }
            resolver(&self.origin, &req)
        } else {
            let err = record(
                ErrorTier::Medium,
                Subsystem::Script,
                "FETCH_NOT_FOUND",
                "fetch() requested unregistered offline resource",
            );
            return Ok(make_rejected_promise(format!(
                "FETCH_NOT_FOUND: {}",
                err.message
            )));
        };

        let resp = match resolved_resp {
            Ok(ok) => ok,
            Err(err) => {
                if err.code == LimitKind::HttpBodyBytes.as_str()
                    || err.code == LimitKind::UrlBytes.as_str()
                {
                    return Err(EvalAbort::Lumen(err));
                }
                return Ok(make_rejected_promise(format!(
                    "{}: {}",
                    err.code, err.message
                )));
            }
        };

        let response = self.fetch_response_value(resp)?;
        if let Some(ScriptValue::Function(cb_id)) = args.get(1) {
            let _ = self.call_user_fn(
                doc,
                *cb_id,
                vec![response.clone()],
                fuel,
                call_depth,
                event_state,
            )?;
        }
        Ok(make_settled_promise(response))
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_pattern_in_current_scope(
        &mut self,
        doc: &mut Document,
        pattern: &BindingPattern,
        val: ScriptValue,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
        depth: usize,
    ) -> Result<(), EvalAbort> {
        let next_depth = depth.saturating_add(1);
        if let Err(violation) = check_limit(
            LimitKind::ScriptCallDepth,
            next_depth,
            self.limits.max_script_call_depth,
        ) {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            )));
        }

        match pattern {
            BindingPattern::Ident(name) => {
                self.alloc_heap(name.len().saturating_add(estimate_value_bytes(&val)))?;
                if let Some(scope) = self.scopes.last_mut() {
                    scope.insert(name.clone(), val);
                }
                Ok(())
            }
            BindingPattern::Array(elems) => {
                let items = self.extract_iterable_items(&val)?;
                let mut idx = 0usize;
                for elem in elems {
                    match elem {
                        ArrayPatternElem::Hole => {
                            idx = idx.saturating_add(1);
                        }
                        ArrayPatternElem::Rest(rest_pat) => {
                            let rest_items = if idx < items.len() {
                                items[idx..].to_vec()
                            } else {
                                Vec::new()
                            };
                            self.charge_array_bytes(&rest_items)?;
                            self.bind_pattern_in_current_scope(
                                doc,
                                rest_pat,
                                ScriptValue::Array(rest_items),
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                                next_depth,
                            )?;
                        }
                        ArrayPatternElem::Elem { pattern, default } => {
                            let raw = items.get(idx).cloned().unwrap_or(ScriptValue::Undefined);
                            idx = idx.saturating_add(1);
                            let bound = if matches!(raw, ScriptValue::Undefined) {
                                match default {
                                    Some(def_expr) => self.eval_expr(
                                        doc,
                                        def_expr,
                                        fuel,
                                        call_depth,
                                        event_state.as_deref_mut(),
                                    )?,
                                    None => ScriptValue::Undefined,
                                }
                            } else {
                                raw
                            };
                            self.bind_pattern_in_current_scope(
                                doc,
                                pattern,
                                bound,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                                next_depth,
                            )?;
                        }
                    }
                }
                Ok(())
            }
            BindingPattern::Object(props) => {
                if matches!(val, ScriptValue::Undefined | ScriptValue::Null) {
                    return Err(EvalAbort::Lumen(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_TYPE_ERROR",
                        "cannot destructure property of undefined or null",
                    )));
                }
                let mut consumed = Vec::new();
                for prop in props {
                    match prop {
                        ObjectPatternProp::Prop {
                            key,
                            pattern,
                            default,
                        } => {
                            consumed.push(key.clone());
                            let raw = self.get_member_value(doc, &val, key)?;
                            let bound = if matches!(raw, ScriptValue::Undefined) {
                                match default {
                                    Some(def_expr) => self.eval_expr(
                                        doc,
                                        def_expr,
                                        fuel,
                                        call_depth,
                                        event_state.as_deref_mut(),
                                    )?,
                                    None => ScriptValue::Undefined,
                                }
                            } else {
                                raw
                            };
                            self.bind_pattern_in_current_scope(
                                doc,
                                pattern,
                                bound,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                                next_depth,
                            )?;
                        }
                        ObjectPatternProp::Rest(rest_name) => {
                            let mut rest_pairs = Vec::new();
                            for (k, v) in self.extract_object_spread_pairs(&val) {
                                if !consumed.iter().any(|ck| ck == &k) {
                                    rest_pairs.push((k, v));
                                }
                            }
                            self.alloc_heap(
                                rest_pairs.len().saturating_mul(24).saturating_add(16),
                            )?;
                            if let Some(scope) = self.scopes.last_mut() {
                                scope.insert(rest_name.clone(), ScriptValue::Object(rest_pairs));
                            }
                        }
                    }
                }
                Ok(())
            }
        }
    }

    fn extract_iterable_items(
        &mut self,
        val: &ScriptValue,
    ) -> Result<Vec<ScriptValue>, LumenError> {
        match val {
            ScriptValue::Array(items) => Ok(items.clone()),
            ScriptValue::String(s) => {
                let chars: Vec<ScriptValue> = s
                    .chars()
                    .map(|c| ScriptValue::String(c.to_string()))
                    .collect();
                self.charge_array_bytes(&chars)?;
                Ok(chars)
            }
            ScriptValue::Object(pairs) => match host_object_tag(pairs) {
                Some("map") => {
                    let Some(map_id) = host_usize_field(pairs, "__lumen_map_id") else {
                        return Ok(Vec::new());
                    };
                    let entries = self.map_entries(map_id);
                    self.charge_array_bytes(&entries)?;
                    Ok(entries)
                }
                Some("set") => {
                    let Some(set_id) = host_usize_field(pairs, "__lumen_set_id") else {
                        return Ok(Vec::new());
                    };
                    let vals = self.set_values(set_id);
                    self.charge_array_bytes(&vals)?;
                    Ok(vals)
                }
                _ => Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    "value is not iterable",
                )),
            },
            _ => Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                "value is not iterable",
            )),
        }
    }

    fn extract_object_spread_pairs(&self, val: &ScriptValue) -> Vec<(String, ScriptValue)> {
        match val {
            ScriptValue::Object(pairs) => {
                if host_object_tag(pairs) == Some("instance") {
                    host_usize_field(pairs, "__lumen_instance_id")
                        .and_then(|id| self.instance_fields(id))
                        .map(<[(String, ScriptValue)]>::to_vec)
                        .unwrap_or_default()
                } else {
                    pairs
                        .iter()
                        .filter(|(k, _)| !k.starts_with("__lumen_"))
                        .cloned()
                        .collect()
                }
            }
            ScriptValue::Array(items) => items
                .iter()
                .enumerate()
                .map(|(i, v)| (i.to_string(), v.clone()))
                .collect(),
            _ => Vec::new(),
        }
    }

    fn eval_call_args(
        &mut self,
        doc: &mut Document,
        args: &[CallArg],
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<Vec<ScriptValue>, EvalAbort> {
        let mut out = Vec::with_capacity(args.len());
        for arg in args {
            match arg {
                CallArg::Expr(e) => {
                    out.push(self.eval_expr(
                        doc,
                        e,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?);
                }
                CallArg::Spread(e) => {
                    let val =
                        self.eval_expr(doc, e, fuel, call_depth, event_state.as_deref_mut())?;
                    out.extend(self.extract_iterable_items(&val)?);
                }
            }
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    fn build_class_fn(
        &mut self,
        doc: &mut Document,
        name: String,
        super_expr: Option<&Expr>,
        constructor: Option<&ClassMethod>,
        methods: &[ClassMethod],
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<usize, EvalAbort> {
        let super_class = if let Some(expr) = super_expr {
            let super_val = self.eval_expr(doc, expr, fuel, call_depth, event_state)?;
            let ScriptValue::Function(super_id) = super_val else {
                return Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    "class extends value is not a constructor",
                )));
            };
            if !matches!(
                self.functions.get(super_id),
                Some(CallableFn::Class(_) | CallableFn::User { .. })
            ) {
                return Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    "class extends target is not a valid constructor",
                )));
            }
            Some(super_id)
        } else {
            None
        };

        let captured = self.collect_captured_locals();
        self.alloc_heap(
            name.len()
                .saturating_add(methods.len().saturating_mul(32))
                .saturating_add(48),
        )?;

        let ctor_fn_id = constructor.map(|ctor| {
            let id = self.functions.len();
            self.functions.push(CallableFn::User {
                params: ctor.params.clone(),
                body: ctor.body.clone(),
                captured: captured.clone(),
                is_async: false,
                super_class,
            });
            id
        });

        let mut method_entries = Vec::with_capacity(methods.len());
        for m in methods {
            let m_id = self.functions.len();
            self.functions.push(CallableFn::User {
                params: m.params.clone(),
                body: m.body.clone(),
                captured: captured.clone(),
                is_async: m.is_async,
                super_class,
            });
            method_entries.push((m.name.clone(), m_id));
        }

        let class_fn_id = self.functions.len();
        self.functions.push(CallableFn::Class(ClassDef {
            name,
            super_class,
            constructor: ctor_fn_id,
            methods: method_entries,
        }));
        Ok(class_fn_id)
    }

    fn eval_new(
        &mut self,
        doc: &mut Document,
        callee: &Expr,
        args: &[CallArg],
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let callee_val =
            self.eval_expr(doc, callee, fuel, call_depth, event_state.as_deref_mut())?;
        let arg_vals =
            self.eval_call_args(doc, args, fuel, call_depth, event_state.as_deref_mut())?;
        let ScriptValue::Function(fn_id) = callee_val else {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                "new target is not a constructor",
            )));
        };
        let Some(func) = self.functions.get(fn_id).cloned() else {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                "constructor does not exist",
            )));
        };

        match func {
            CallableFn::Host(builtin) => match builtin {
                HostBuiltin::Url
                | HostBuiltin::UrlSearchParams
                | HostBuiltin::MutationObserver
                | HostBuiltin::Promise
                | HostBuiltin::Error
                | HostBuiltin::Map
                | HostBuiltin::Set
                | HostBuiltin::Event
                | HostBuiltin::CustomEvent
                | HostBuiltin::AbortController => {
                    self.call_user_fn(doc, fn_id, arg_vals, fuel, call_depth, event_state)
                }
                _ => Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    "builtin function is not a constructor",
                ))),
            },
            CallableFn::Class(_) => {
                let next_depth = call_depth.saturating_add(1);
                if let Err(violation) = check_limit(
                    LimitKind::ScriptCallDepth,
                    next_depth,
                    self.limits.max_script_call_depth,
                ) {
                    return Err(EvalAbort::Lumen(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        violation.kind.as_str(),
                        violation.to_string(),
                    )));
                }
                self.alloc_heap(48)?;
                let inst_id = self.instances.len();
                self.instances.push(InstanceState {
                    class_fn_id: fn_id,
                    fields: Vec::new(),
                });
                let this_val = make_instance_object(inst_id);
                let ret = self.call_class_constructor(
                    doc,
                    fn_id,
                    this_val.clone(),
                    arg_vals,
                    fuel,
                    call_depth,
                    event_state,
                )?;
                if matches!(
                    ret,
                    ScriptValue::Object(_)
                        | ScriptValue::Array(_)
                        | ScriptValue::Element(_)
                        | ScriptValue::Function(_)
                ) {
                    Ok(ret)
                } else {
                    Ok(this_val)
                }
            }
            CallableFn::User { .. } => {
                self.alloc_heap(48)?;
                let inst_id = self.instances.len();
                self.instances.push(InstanceState {
                    class_fn_id: fn_id,
                    fields: Vec::new(),
                });
                let this_val = make_instance_object(inst_id);
                let ret = self.call_user_fn_with_this(
                    doc,
                    fn_id,
                    arg_vals,
                    Some(this_val.clone()),
                    fuel,
                    call_depth,
                    event_state,
                )?;
                if matches!(
                    ret,
                    ScriptValue::Object(_)
                        | ScriptValue::Array(_)
                        | ScriptValue::Element(_)
                        | ScriptValue::Function(_)
                ) {
                    Ok(ret)
                } else {
                    Ok(this_val)
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn call_class_constructor(
        &mut self,
        doc: &mut Document,
        class_fn_id: usize,
        this_val: ScriptValue,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let next_depth = call_depth.saturating_add(1);
        if let Err(violation) = check_limit(
            LimitKind::ScriptCallDepth,
            next_depth,
            self.limits.max_script_call_depth,
        ) {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            )));
        }
        match self.functions.get(class_fn_id).cloned() {
            Some(CallableFn::Class(def)) => {
                if let Some(ctor_id) = def.constructor {
                    self.call_user_fn_with_this(
                        doc,
                        ctor_id,
                        args,
                        Some(this_val),
                        fuel,
                        call_depth,
                        event_state,
                    )
                } else if let Some(super_id) = def.super_class {
                    self.call_class_constructor(
                        doc,
                        super_id,
                        this_val,
                        args,
                        fuel,
                        next_depth,
                        event_state,
                    )
                } else {
                    Ok(ScriptValue::Undefined)
                }
            }
            Some(CallableFn::User { .. }) => self.call_user_fn_with_this(
                doc,
                class_fn_id,
                args,
                Some(this_val),
                fuel,
                call_depth,
                event_state,
            ),
            _ => Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                "superclass is not a constructor",
            ))),
        }
    }

    fn eval_super_call(
        &mut self,
        doc: &mut Document,
        args: &[CallArg],
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let Some(super_id) = self.active_super_class else {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                "'super()' called outside subclass constructor",
            )));
        };
        let arg_vals =
            self.eval_call_args(doc, args, fuel, call_depth, event_state.as_deref_mut())?;
        let this_val = self.lookup_var("this").unwrap_or(ScriptValue::Undefined);
        let _ = self.call_class_constructor(
            doc,
            super_id,
            this_val.clone(),
            arg_vals,
            fuel,
            call_depth,
            event_state,
        )?;
        Ok(this_val)
    }

    fn construct_map(&mut self, args: &[ScriptValue]) -> Result<ScriptValue, LumenError> {
        self.alloc_heap(48)?;
        let map_id = self.maps.len();
        self.maps.push(Vec::new());
        if let Some(init) = args.first() {
            if !matches!(init, ScriptValue::Undefined | ScriptValue::Null) {
                let items = self.extract_iterable_items(init)?;
                for item in items {
                    let ScriptValue::Array(pair) = item else {
                        return Err(record(
                            ErrorTier::Medium,
                            Subsystem::Script,
                            "SCRIPT_TYPE_ERROR",
                            "Map iterable entry must be a [key, value] array",
                        ));
                    };
                    let k = pair.first().cloned().unwrap_or(ScriptValue::Undefined);
                    let v = pair.get(1).cloned().unwrap_or(ScriptValue::Undefined);
                    self.map_set(map_id, k, v)?;
                }
            }
        }
        Ok(make_map_object(map_id))
    }

    fn construct_set(&mut self, args: &[ScriptValue]) -> Result<ScriptValue, LumenError> {
        self.alloc_heap(48)?;
        let set_id = self.sets.len();
        self.sets.push(Vec::new());
        if let Some(init) = args.first() {
            if !matches!(init, ScriptValue::Undefined | ScriptValue::Null) {
                let items = self.extract_iterable_items(init)?;
                for item in items {
                    self.set_add(set_id, item)?;
                }
            }
        }
        Ok(make_set_object(set_id))
    }

    fn trigger_abort(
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
                _ => ScriptValue::String("AbortError: The operation was aborted".to_string()),
            };
            sig.listeners.clone()
        };

        let signal_obj = make_abort_signal_object(sig_id);
        for fn_id in listeners {
            self.step_fuel(fuel)?;
            let ev_obj = ScriptValue::Object(vec![
                ("type".to_string(), ScriptValue::String("abort".to_string())),
                ("target".to_string(), signal_obj.clone()),
                ("currentTarget".to_string(), signal_obj.clone()),
            ]);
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

    fn dispatch_script_event(
        &mut self,
        doc: &mut Document,
        target: NodeId,
        args: &[ScriptValue],
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let Some(ev_val) = args.first() else {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                "dispatchEvent expects an Event argument",
            )));
        };
        let ScriptValue::Object(ev_pairs) = ev_val else {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                "dispatchEvent argument must be an Event object",
            )));
        };
        if host_object_tag(ev_pairs) != Some("script_event") {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                "dispatchEvent argument must be an Event object",
            )));
        }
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
            ev.target = Some(target);
            ev.current_target = None;
            ev.propagation_stopped = false;
            (ev.event_type.to_ascii_lowercase(), ev.bubbles)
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

        let ev_obj = make_script_event_object(ev_id);
        for current_target in path {
            if self
                .script_events
                .get(ev_id)
                .is_some_and(|e| e.propagation_stopped)
            {
                break;
            }
            if let Some(ev) = self.script_events.get_mut(ev_id) {
                ev.current_target = Some(current_target);
            }
            let matching_fns: Vec<usize> = self
                .listeners
                .iter()
                .filter(|l| l.node_id == current_target && l.event_type == event_type)
                .map(|l| l.fn_id)
                .collect();

            for fn_id in matching_fns {
                if self
                    .script_events
                    .get(ev_id)
                    .is_some_and(|e| e.propagation_stopped)
                {
                    break;
                }
                self.step_fuel(fuel)?;
                let _ = self.call_user_fn(
                    doc,
                    fn_id,
                    vec![ev_obj.clone()],
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                )?;
            }
        }

        if let Some(ev) = self.script_events.get_mut(ev_id) {
            ev.current_target = None;
        }
        let mut micro_budget =
            BudgetCounter::new(LimitKind::Microtasks, self.limits.max_microtasks);
        let _ = self.drain_microtasks_and_observers(doc, fuel, &mut micro_budget, event_state)?;

        let default_prevented = self
            .script_events
            .get(ev_id)
            .is_some_and(|e| e.default_prevented);
        Ok(ScriptValue::Bool(!default_prevented))
    }
    fn builtin_set_timeout(&mut self, args: &[ScriptValue]) -> Result<ScriptValue, LumenError> {
        let Some(ScriptValue::Function(fn_id)) = args.first() else {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                "setTimeout callback must be a function",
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
            args: extra.to_vec(),
        });
        Ok(ScriptValue::Number(id as f64))
    }

    fn builtin_raf(&mut self, args: &[ScriptValue]) -> Result<ScriptValue, LumenError> {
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
            args: Vec::new(),
        });
        Ok(ScriptValue::Number(id as f64))
    }

    fn builtin_clear_timer(&mut self, args: &[ScriptValue]) -> ScriptValue {
        let target = args.first().map_or(-1.0, ScriptValue::to_number);
        if target.is_finite() && target >= 1.0 {
            let target_id = target as usize;
            self.timers.retain(|t| t.id != target_id);
        }
        ScriptValue::Undefined
    }
}

fn decode_fetch_data_url(
    url: &str,
    max_body_bytes: usize,
) -> Result<(u16, String), (&'static str, String)> {
    let rest = url.get(5..).ok_or((
        "FETCH_INVALID_DATA_URL",
        "malformed data: URL prefix".to_owned(),
    ))?;
    let (meta, payload) = rest.split_once(',').ok_or((
        "FETCH_INVALID_DATA_URL",
        "data: URL missing ',' delimiter".to_owned(),
    ))?;
    let is_base64 = meta
        .split(';')
        .any(|part| part.trim().eq_ignore_ascii_case("base64"));
    let decoded = if is_base64 {
        decode_base64_bounded(payload, max_body_bytes)?
    } else {
        decode_percent_bounded(payload, max_body_bytes)?
    };
    let text = String::from_utf8(decoded).map_err(|_| {
        (
            "FETCH_INVALID_DATA_URL",
            "data: URL payload is not valid UTF-8".to_owned(),
        )
    })?;
    Ok((200, text))
}

fn decode_percent_bounded(
    input: &str,
    max_body_bytes: usize,
) -> Result<Vec<u8>, (&'static str, String)> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len().min(max_body_bytes));
    let mut idx = 0usize;
    while idx < bytes.len() {
        let byte = if bytes[idx] == b'%' {
            if idx + 2 >= bytes.len() {
                return Err((
                    "FETCH_INVALID_DATA_URL",
                    "truncated percent escape in data: URL".to_owned(),
                ));
            }
            let hi = hex_nibble(bytes[idx + 1]).ok_or((
                "FETCH_INVALID_DATA_URL",
                "invalid hex escape in data: URL".to_owned(),
            ))?;
            let lo = hex_nibble(bytes[idx + 2]).ok_or((
                "FETCH_INVALID_DATA_URL",
                "invalid hex escape in data: URL".to_owned(),
            ))?;
            idx += 3;
            (hi << 4) | lo
        } else {
            idx += 1;
            bytes[idx - 1]
        };
        if out.len() >= max_body_bytes {
            let violation = LimitViolation {
                kind: LimitKind::HttpBodyBytes,
                limit: max_body_bytes,
                attempted: out.len().saturating_add(1),
            };
            return Err((LimitKind::HttpBodyBytes.as_str(), violation.to_string()));
        }
        out.push(byte);
    }
    Ok(out)
}

fn decode_base64_bounded(
    input: &str,
    max_body_bytes: usize,
) -> Result<Vec<u8>, (&'static str, String)> {
    let mut cleaned = Vec::new();
    for &b in input.as_bytes() {
        if !b.is_ascii_whitespace() {
            cleaned.push(b);
        }
    }
    if cleaned.len() % 4 != 0 {
        return Err((
            "FETCH_INVALID_DATA_URL",
            "invalid base64 padding length in data: URL".to_owned(),
        ));
    }
    let mut out = Vec::with_capacity((cleaned.len() / 4 * 3).min(max_body_bytes));
    for chunk in cleaned.as_chunks::<4>().0 {
        let mut vals = [0u8; 4];
        let mut pad = 0usize;
        for (i, &c) in chunk.iter().enumerate() {
            if c == b'=' {
                pad += 1;
                vals[i] = 0;
            } else if pad > 0 {
                return Err((
                    "FETCH_INVALID_DATA_URL",
                    "unexpected base64 character after padding".to_owned(),
                ));
            } else {
                vals[i] = match c {
                    b'A'..=b'Z' => c - b'A',
                    b'a'..=b'z' => c - b'a' + 26,
                    b'0'..=b'9' => c - b'0' + 52,
                    b'+' | b'-' => 62,
                    b'/' | b'_' => 63,
                    _ => {
                        return Err((
                            "FETCH_INVALID_DATA_URL",
                            "invalid base64 character in data: URL".to_owned(),
                        ))
                    }
                };
            }
        }
        if pad > 2 {
            return Err((
                "FETCH_INVALID_DATA_URL",
                "invalid base64 padding count in data: URL".to_owned(),
            ));
        }
        let emitted = [
            (vals[0] << 2) | (vals[1] >> 4),
            (vals[1] << 4) | (vals[2] >> 2),
            (vals[2] << 6) | vals[3],
        ];
        let keep = 3 - pad;
        if out.len().saturating_add(keep) > max_body_bytes {
            let violation = LimitViolation {
                kind: LimitKind::HttpBodyBytes,
                limit: max_body_bytes,
                attempted: out.len().saturating_add(keep),
            };
            return Err((LimitKind::HttpBodyBytes.as_str(), violation.to_string()));
        }
        out.extend_from_slice(&emitted[..keep]);
    }
    Ok(out)
}

const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn call_global_builtin(
    ctx: &mut ScriptContext,
    name: &str,
    args: &[ScriptValue],
) -> Result<Option<ScriptValue>, LumenError> {
    match name {
        "parseInt" => {
            let s = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            let t = s.trim();
            let parsed = t.parse::<i64>().map_or(f64::NAN, |v| v as f64);
            Ok(Some(ScriptValue::Number(parsed)))
        }
        "parseFloat" => {
            let s = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            let t = s.trim();
            Ok(Some(ScriptValue::Number(
                t.parse::<f64>().unwrap_or(f64::NAN),
            )))
        }
        "String" => {
            let s = args
                .first()
                .map_or_else(String::new, ScriptValue::to_js_string);
            ctx.alloc_heap(s.len())?;
            Ok(Some(ScriptValue::String(s)))
        }
        "Number" => {
            let n = args.first().map_or(0.0, ScriptValue::to_number);
            Ok(Some(ScriptValue::Number(n)))
        }
        "Boolean" => {
            let b = args.first().is_some_and(ScriptValue::is_truthy);
            Ok(Some(ScriptValue::Bool(b)))
        }
        _ => Ok(None),
    }
}

fn assign_op_to_binary(op: AssignOp) -> BinaryOp {
    match op {
        AssignOp::AddAssign => BinaryOp::Add,
        AssignOp::SubAssign => BinaryOp::Sub,
        AssignOp::MulAssign => BinaryOp::Mul,
        AssignOp::Assign => BinaryOp::Add,
    }
}

fn compare_lt(left: &ScriptValue, right: &ScriptValue) -> bool {
    match (left, right) {
        (ScriptValue::String(a), ScriptValue::String(b)) => a < b,
        _ => left.to_number() < right.to_number(),
    }
}

fn compare_le(left: &ScriptValue, right: &ScriptValue) -> bool {
    match (left, right) {
        (ScriptValue::String(a), ScriptValue::String(b)) => a <= b,
        _ => left.to_number() <= right.to_number(),
    }
}

fn same_value_zero(left: &ScriptValue, right: &ScriptValue) -> bool {
    if let (ScriptValue::Number(a), ScriptValue::Number(b)) = (left, right) {
        if a.is_nan() && b.is_nan() {
            return true;
        }
        return a == b;
    }
    strict_eq(left, right)
}

fn strict_eq(left: &ScriptValue, right: &ScriptValue) -> bool {
    match (left, right) {
        (ScriptValue::Undefined, ScriptValue::Undefined) => true,
        (ScriptValue::Null, ScriptValue::Null) => true,
        (ScriptValue::Bool(a), ScriptValue::Bool(b)) => a == b,
        (ScriptValue::Number(a), ScriptValue::Number(b)) => a == b,
        (ScriptValue::String(a), ScriptValue::String(b)) => a == b,
        (ScriptValue::Element(a), ScriptValue::Element(b)) => a == b,
        (ScriptValue::Function(a), ScriptValue::Function(b)) => a == b,
        (ScriptValue::Object(a), ScriptValue::Object(b)) => host_object_identity_eq(a, b),
        _ => false,
    }
}

fn loose_eq(left: &ScriptValue, right: &ScriptValue) -> bool {
    match (left, right) {
        (ScriptValue::Null, ScriptValue::Undefined)
        | (ScriptValue::Undefined, ScriptValue::Null) => true,
        (ScriptValue::Number(_), ScriptValue::String(_))
        | (ScriptValue::String(_), ScriptValue::Number(_))
        | (ScriptValue::Bool(_), _)
        | (_, ScriptValue::Bool(_)) => left.to_number() == right.to_number(),
        _ => strict_eq(left, right),
    }
}

fn resolve_slice_index(raw: isize, len: isize) -> usize {
    if raw < 0 {
        (len + raw).max(0) as usize
    } else {
        raw.min(len) as usize
    }
}

fn estimate_value_bytes(val: &ScriptValue) -> usize {
    match val {
        ScriptValue::String(s) => s.len().saturating_add(24),
        ScriptValue::Array(items) => 24usize.saturating_add(items.len().saturating_mul(16)),
        ScriptValue::Object(pairs) => 24usize.saturating_add(pairs.len().saturating_mul(24)),
        _ => 16,
    }
}

fn arena_promise_id(val: &ScriptValue) -> Option<usize> {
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

fn abort_to_lumen_error(abort: EvalAbort) -> LumenError {
    match abort {
        EvalAbort::Lumen(err) => err,
        EvalAbort::JsThrow(val) => uncaught_throw_error(&val),
    }
}

fn uncaught_throw_error(val: &ScriptValue) -> LumenError {
    record(
        ErrorTier::Medium,
        Subsystem::Script,
        "SCRIPT_UNCAUGHT_THROW",
        format!("uncaught script exception: {}", val.to_js_string()),
    )
}

fn resolve_relative_http_url(base: &str, rel: &str) -> Option<String> {
    let lower_base = base.to_ascii_lowercase();
    if !(lower_base.starts_with("http://") || lower_base.starts_with("https://")) {
        return None;
    }
    let parsed_base = parse_absolute_url(base, 65_536).ok()?;
    let origin = &parsed_base.origin;
    if origin == "null" {
        return None;
    }
    if rel.starts_with("//") {
        return Some(format!("{}{rel}", parsed_base.protocol));
    }
    if rel.starts_with('/') {
        return Some(format!("{origin}{rel}"));
    }
    if rel.starts_with('?') {
        return Some(format!("{origin}{}{rel}", parsed_base.pathname));
    }
    let dir = match parsed_base.pathname.rfind('/') {
        Some(idx) => &parsed_base.pathname[..=idx],
        None => "/",
    };
    Some(format!("{origin}{dir}{rel}"))
}
