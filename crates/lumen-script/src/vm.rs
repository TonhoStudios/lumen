#![forbid(unsafe_code)]

//! Fuel- and memory-bounded AST interpreter (`ScriptContext`) for `lumen-script`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::Arc;

use crate::array::JsArray;
use crate::scope::{HeapReleaseSink, Scope};

use lumen_dom::{Document, NodeId, NodeKind};
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, BudgetCounter, LimitKind, LimitViolation, ResourceLimits};

use crate::ast::{
    AccessorKey, ArrayItem, ArrayPatternElem, AssignOp, AssignTarget, BinaryOp, BindingPattern,
    CallArg, ClassInitializers, ClassMethod, ClassMethodKind, ExportSpecifier, Expr,
    ImportSpecifier, LogicalOp, ObjectPatternProp, ObjectProp, Stmt, UnaryOp, UpdateOp,
};
use crate::dom_api::{
    build_mutation_record_object, call_element_method, call_host_object_method, call_math_method,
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
    UrlState, MATH_METHODS,
};
use crate::lexer::tokenize;
use crate::parser::parse_program;
use crate::regex_lite::{
    regex_find_chars, regex_match_all, regex_split, regex_test, DEFAULT_REGEX_STEPS,
};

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
    /// A JavaScript array, shared by every value that refers to it.
    Array(JsArray),
    /// Internal marker for an absent index in an array.
    ArrayHole,
    Object(Vec<(String, ScriptValue)>),
    /// A plain JavaScript object owned by its originating ScriptContext.
    ObjectRef(usize),
    Function(usize),
}

impl ScriptValue {
    fn is_array_hole(&self) -> bool {
        matches!(self, Self::ArrayHole)
    }

    fn array_item_value(&self) -> &Self {
        if self.is_array_hole() {
            &Self::Undefined
        } else {
            self
        }
    }

    fn array_item_string(&self) -> String {
        if matches!(self, Self::ArrayHole | Self::Undefined | Self::Null) {
            String::new()
        } else {
            self.to_js_string()
        }
    }

    /// JavaScript truthiness coercion.
    #[must_use]
    pub fn is_truthy(&self) -> bool {
        match self {
            Self::Undefined | Self::Null | Self::ArrayHole => false,
            Self::Bool(b) => *b,
            Self::Number(n) => *n != 0.0 && !n.is_nan(),
            Self::String(s) => !s.is_empty(),
            Self::Element(_)
            | Self::Array(_)
            | Self::Object(_)
            | Self::ObjectRef(_)
            | Self::Function(_) => true,
        }
    }

    /// JavaScript numeric coercion.
    #[must_use]
    pub fn to_number(&self) -> f64 {
        match self {
            Self::Undefined | Self::ArrayHole => f64::NAN,
            Self::Null => 0.0,
            Self::Bool(true) => 1.0,
            Self::Bool(false) => 0.0,
            Self::Number(n) => *n,
            Self::String(s) => crate::numconv::string_to_number(s),
            Self::Object(pairs) => {
                if host_object_tag(pairs) == Some("date") {
                    pairs
                        .iter()
                        .find(|(k, _)| k == "__lumen_epoch_ms")
                        .map_or(f64::NAN, |(_, v)| v.to_number())
                } else {
                    f64::NAN
                }
            }
            Self::Element(_) | Self::Array(_) | Self::ObjectRef(_) | Self::Function(_) => f64::NAN,
        }
    }

    /// JavaScript `ToString` coercion for rendering, logs, and concatenation.
    #[must_use]
    pub fn to_js_string(&self) -> String {
        match self {
            Self::Undefined | Self::ArrayHole => "undefined".to_string(),
            Self::Null => "null".to_string(),
            Self::Bool(true) => "true".to_string(),
            Self::Bool(false) => "false".to_string(),
            Self::Number(n) => crate::numconv::number_to_string(*n),
            Self::String(s) => s.clone(),
            Self::Element(id) => format!("[Element#{}]", id.0),
            // An array that contains itself contributes an empty string, as in JavaScript.
            Self::Array(array) => array
                .items_unless_cyclic()
                .map_or_else(String::new, |items| {
                    items
                        .iter()
                        .map(Self::array_item_string)
                        .collect::<Vec<_>>()
                        .join(",")
                }),
            Self::Object(pairs) => {
                if let Some(tag) = host_object_tag(pairs) {
                    format!("[Host:{tag}]")
                } else {
                    "[object Object]".to_string()
                }
            }
            Self::ObjectRef(_) => "[object Object]".to_string(),
            Self::Function(id) => format!("[Function#{id}]"),
        }
    }

    /// JavaScript `typeof` operator string.
    #[must_use]
    pub fn type_of(&self) -> &'static str {
        match self {
            Self::Undefined | Self::ArrayHole => "undefined",
            Self::Null
            | Self::Element(_)
            | Self::Array(_)
            | Self::Object(_)
            | Self::ObjectRef(_) => "object",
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
    /// What the request is for: `fetch()` is checked against CORS, a script is not.
    pub kind: ScriptFetchKind,
}

/// The kind of a [`ScriptFetchRequest`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ScriptFetchKind {
    /// A `fetch()` call: the response is checked against CORS.
    #[default]
    Fetch,
    /// A `<script src>` a script inserted (no-cors, like the document's own scripts).
    Script,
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

/// State shared by the settle callbacks of one `Promise.all`-style combinator call.
#[derive(Debug, Clone)]
struct PromiseCombinator {
    result: usize,
    remaining: usize,
    values: Vec<ScriptValue>,
}

/// What a combinator callback does with the value it receives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CombinatorMode {
    /// `Promise.all`: store the value; fulfil with the array once all are in.
    AllFulfilled,
    /// `Promise.allSettled` fulfilment: store `{status:'fulfilled', value}`.
    SettledFulfilled,
    /// `Promise.allSettled` rejection: store `{status:'rejected', reason}`.
    SettledRejected,
    /// `Promise.any` rejection: store the reason; reject with an `AggregateError` at the end.
    AnyRejected,
    /// Reject the combined promise (`all`, `race`).
    RejectResult,
    /// Resolve the combined promise (`race`, `any`).
    ResolveResult,
}

#[derive(Debug, Clone)]
struct PromiseEntry {
    status: PromiseStatus,
    reactions: Vec<PromiseReaction>,
    handled: bool,
    reported_unhandled: bool,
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
    Proxy,
    Promise,
    PromiseResolve(usize),
    PromiseReject(usize),
    /// A settle callback of a `Promise.all`-style combinator: (state, index, mode).
    CombinatorSlot(usize, usize, CombinatorMode),
    SetTimeout,
    SetInterval,
    ClearTimeout,
    QueueMicrotask,
    RequestAnimationFrame,
    CancelAnimationFrame,
    Fetch,
    Error,
    NamedError(&'static str),
    MathMethod(&'static str),
    JsonParse,
    JsonStringify,
    GetComputedStyle,
    IsNaN,
    IsFinite,
    GlobalFn(&'static str),
    NodeMethod(&'static str),
    /// Prototype-visible DOM method (element or document) installed for polyfills.
    DomMethod(&'static str),
    DomGetter(&'static str),
    DomSetter(&'static str),
    RegistryMethod(&'static str),
    /// `history.pushState` and the other `History` methods read as values.
    HistoryMethod(&'static str),
    /// Static methods on `Object` (`Object.defineProperties`, `Object.create`, `Object.assign`, …)
    /// exposed as first-class function values.
    ObjectStaticMethod(&'static str),
    /// `Reflect.apply`, `Reflect.construct` and the other `Reflect` methods.
    ReflectMethod(&'static str),
    NumberStaticMethod(&'static str),
    ArrayStaticMethod(&'static str),
    ArrayMethod(&'static str),
    StringMethod(&'static str),
    StringStaticMethod(&'static str),
    /// A `Map`/`Set`/`WeakMap`/`WeakSet` method read as a value (`map.set.bind(map)`).
    CollectionMethod(&'static str),
    /// A native method of a primitive or promise read as a value (`p.then`, `n.toFixed`):
    /// calling it calls the method on `this`.
    ThisMethod(&'static str),
    /// A static method of `Promise` read as a value (`Promise.all`).
    PromiseStaticMethod(&'static str),
    DateGetter(&'static str),
    RegExpMethod(&'static str),
    FunctionMethod(&'static str),
    Date,
    RegExp,
    Number,
    Object,
    Array,
    Symbol,
    Map,
    Set,
    WeakMap,
    WeakSet,
    Event,
    CustomEvent,
    AbortController,
    Image,
    XmlHttpRequest,
    Intl(intl::IntlKind),
    /// `Intl.NumberFormat.supportedLocalesOf` and `Intl.DateTimeFormat.supportedLocalesOf`.
    IntlSupportedLocales,
    /// The global `addEventListener` / `removeEventListener` (`true`): the window's.
    WindowListener(bool),
    /// `CSS.supports(...)`.
    CssSupports,
    Request,
    Headers,
    FormData,
    NoopObserver,
    MessageChannel,
    DomParser,
    TextEncoder,
    TextDecoder,
    ArrayBuffer,
    /// A typed array constructor; the value is the element width in bits (0 for floats).
    TypedArray(u8),
    CryptoGetRandomValues,
    /// `MessagePort` members (see `vm::message_channel`).
    PortPostMessage,
    PortListener(bool),
    PortNoop,
    PortDeliver,
    /// `XMLHttpRequest` members (see `vm::xhr`).
    Xhr(xhr::XhrMethod),
    /// `__lumen_generator(body)`: runs a generator's body (see `vm::generators`).
    GeneratorRun,
    /// `__lumen_yield(value)` and, with `true`, `__lumen_yield_all(iterable)`.
    GeneratorYield(bool),
    CryptoRandomUuid,
    BigInt,
    ObjHasOwnProperty,
    ObjToString,
    ObjPropertyIsEnumerable,
    ObjIsPrototypeOf,
    ObjValueOf,
    ObjToLocaleString,
    MakeIterator,
    /// What the garbage collector leaves in the slot of a script function it freed.
    Collected,
}

/// Frame binding that holds `new.target` while a constructor runs.
const NEW_TARGET_BINDING: &str = "__lumen_new_target";

#[derive(Debug, Clone)]
struct ClassDef {
    name: String,
    super_class: Option<usize>,
    constructor: Option<usize>,
    methods: Vec<(String, usize)>,
    /// Function that assigns the class's instance fields on `this` (see `ClassInitializers`).
    field_init: Option<usize>,
}

#[derive(Debug, Clone)]
enum CallableFn {
    User {
        params: Vec<String>,
        body: Arc<[Stmt]>,
        captured: Vec<Scope>,
        is_async: bool,
        super_class: Option<usize>,
        /// Where the body starts (script and byte offset), for error messages.
        origin: CodeOrigin,
    },
    Class(ClassDef),
    Host(HostBuiltin),
    Bound {
        target: usize,
        this_arg: ScriptValue,
        bound_args: Vec<ScriptValue>,
    },
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct HostFnIds {
    pub(crate) url: usize,
    pub(crate) url_search_params: usize,
    pub(crate) mutation_observer: usize,
    pub(crate) promise: usize,
    pub(crate) set_timeout: usize,
    pub(crate) set_interval: usize,
    pub(crate) clear_timeout: usize,
    pub(crate) request_animation_frame: usize,
    pub(crate) cancel_animation_frame: usize,
    pub(crate) fetch: usize,
    pub(crate) map: usize,
    pub(crate) set: usize,
    pub(crate) event: usize,
    pub(crate) custom_event: usize,
    pub(crate) abort_controller: usize,
    pub(crate) date: usize,
    pub(crate) regexp: usize,
    pub(crate) number: usize,
    pub(crate) string: usize,
    pub(crate) string_from_char_code: usize,
    pub(crate) string_from_code_point: usize,
    pub(crate) function: usize,
    pub(crate) object: usize,
    /// `EventTarget`: the prototype parent of `Node`, `Window` and `AbortSignal`.
    pub(crate) event_target: usize,
    element: usize,
    html_element: usize,
    node: usize,
    document: usize,
    document_fragment: usize,
    character_data: usize,
    pub(crate) array: usize,
    pub(crate) symbol: usize,
    pub(crate) obj_has_own_property: usize,
    pub(crate) obj_to_string: usize,
    pub(crate) obj_property_is_enumerable: usize,
    pub(crate) obj_is_prototype_of: usize,
    pub(crate) obj_value_of: usize,
    pub(crate) obj_to_locale_string: usize,
    pub(crate) make_iterator: usize,
    /// `Iterator`: the prototype of iterators and generator objects.
    pub(crate) iterator: usize,
    port_post_message: usize,
    port_add_listener: usize,
    port_remove_listener: usize,
    port_noop: usize,
    port_deliver: usize,
    xhr: xhr::XhrFns,
    pub(crate) get_computed_style: usize,
    pub(crate) json_parse: usize,
    pub(crate) json_stringify: usize,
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
    /// Properties a script stored on the event (ShadyDOM keeps `__target` and the path here).
    pub(crate) expandos: Vec<(String, ScriptValue)>,
}

#[derive(Debug, Clone)]
struct RegisteredListener {
    node_id: NodeId,
    event_type: String,
    fn_id: usize,
    /// Removed before its first invocation (`{ once: true }`).
    once: bool,
}

#[derive(Debug, Clone)]
struct ScheduledTimer {
    nesting: u8,
    id: usize,
    fn_id: usize,
    due_ms: u64,
    is_raf: bool,
    interval_ms: Option<u64>,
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
    Break(Option<String>),
    Continue(Option<String>),
    Throw(ScriptValue),
}

/// Isolated execution state bound to a single loaded document, enforcing strict byte, step,
/// recursion-depth, and heap budgets from [`ResourceLimits`].
#[derive(Debug, Clone)]
pub struct ScriptContext {
    limits: ResourceLimits,
    scopes: Vec<Scope>,
    functions: Vec<CallableFn>,
    host_fns: HostFnIds,
    math_methods: HashMap<&'static str, usize>,
    reflect_methods: HashMap<&'static str, usize>,
    computed_styles: crate::computed_style::ComputedStyles,
    node_methods: HashMap<&'static str, usize>,
    /// Extra element/document methods exposed as function values on DOM prototypes.
    dom_methods: HashMap<&'static str, usize>,
    dom_getters: HashMap<&'static str, usize>,
    dom_setters: HashMap<&'static str, usize>,
    object_methods: HashMap<&'static str, usize>,
    number_methods: HashMap<&'static str, usize>,
    array_static_methods: HashMap<&'static str, usize>,
    array_methods: HashMap<&'static str, usize>,
    string_methods: HashMap<&'static str, usize>,
    collection_methods: HashMap<&'static str, usize>,
    /// Native methods of promises, numbers and booleans as function values.
    this_methods: HashMap<&'static str, usize>,
    /// `Promise` static methods as function values.
    promise_statics: HashMap<&'static str, usize>,
    date_getters: HashMap<&'static str, usize>,
    regexp_methods: HashMap<&'static str, usize>,
    function_methods: HashMap<&'static str, usize>,
    listeners: Vec<RegisteredListener>,
    readiness: readiness::Readiness,
    timers: Vec<ScheduledTimer>,
    promises: Vec<PromiseEntry>,
    /// Bookkeeping of the pending `Promise.all`/`allSettled`/`any` calls.
    combinators: Vec<PromiseCombinator>,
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
    proxies: Vec<(ScriptValue, ScriptValue)>,
    instances: Vec<InstanceState>,
    maps: Vec<Vec<(ScriptValue, ScriptValue)>>,
    sets: Vec<Vec<ScriptValue>>,
    /// Snapshot cursors backing `createTreeWalker` / `createNodeIterator`.
    walkers: Vec<tree_walker::WalkerState>,
    /// Snapshot iterators backing `[Symbol.iterator]()` on `Set`, `Map`, `Array`, `String`.
    iterators: Vec<(Vec<ScriptValue>, usize)>,
    abort_signals: Vec<AbortSignalState>,
    script_events: Vec<ScriptEventState>,
    cookies: HashMap<String, Vec<(String, String)>>,
    cookie_bridge: HostCookieBridge,
    active_super_class: Option<usize>,
    /// Derived classes whose constructor body is running, innermost last: `super()` assigns
    /// the instance fields of the last one once the parent constructor returns.
    constructing_classes: Vec<usize>,
    /// Constructor that the next function frame runs for, read there as `new.target`.
    pending_new_target: Option<usize>,
    /// Values yielded by the generator bodies running now, innermost last.
    generator_buffers: Vec<Vec<ScriptValue>>,
    /// Declared names of script functions (`function f() {}`, `var g = function h() {}`),
    /// for `Function.prototype.name`.
    user_fn_names: HashMap<usize, Arc<str>>,
    local_storage: HashMap<String, Vec<(String, String)>>,
    session_storage: HashMap<String, Vec<(String, String)>>,
    console_logs: Vec<String>,
    total_script_bytes: usize,
    heap_bytes_used: usize,
    /// Bytes handed back by lexical environments that nothing references any more.
    heap_released: HeapReleaseSink,
    dom_mutated: bool,
    next_event_id: usize,
    next_timer_id: usize,
    timer_nesting: u8,
    next_symbol_id: usize,
    plain_objects: Vec<ObjectProperties>,
    node_properties: HashMap<NodeId, ObjectProperties>,
    document_fragments: HashSet<NodeId>,
    /// Nodes whose prototype a script replaced (`node.__proto__ = X.prototype`,
    /// `Object.setPrototypeOf(node, X.prototype)`): the function whose prototype they now use.
    node_prototypes: HashMap<NodeId, usize>,
    /// Shadow roots attached with `mode: "closed"`: `element.shadowRoot` hides them.
    closed_shadow_roots: HashSet<NodeId>,
    /// Functions for `history.pushState` and friends, so pages can read and bind them.
    history_methods: Vec<(&'static str, usize)>,
    /// The `ShadowRoot` interface object, the prototype of every shadow root.
    shadow_root_interface: usize,
    /// The interface of each HTML tag that has its own (`button` -> `HTMLButtonElement`).
    tag_interfaces: HashMap<&'static str, usize>,
    /// The `Text` and `Comment` interfaces.
    text_interface: Option<usize>,
    comment_interface: Option<usize>,
    /// Measures the native stack script calls use (see `vm/stack_guard.rs`).
    stack_guard: stack_guard::StackGuard,
    /// Bytes of native stack script calls may use on the running thread.
    stack_budget: usize,
    pub(crate) template_contents: HashMap<NodeId, NodeId>,
    /// The content fragments of `template_contents`, to find what lies inside one.
    pub(crate) template_content_roots: HashSet<NodeId>,
    custom_elements: HashMap<String, ScriptValue>,
    /// The name each custom element constructor was defined under, for `new Class()`.
    custom_element_names: HashMap<usize, String>,
    upgraded: HashMap<NodeId, elements::Upgrade>,
    pending_elements: Vec<(NodeId, bool)>,
    /// Attribute reactions of custom elements: see `vm::elements`.
    attribute_reactions: elements::AttributeReactions,
    pending_definitions: HashMap<String, usize>,
    /// Global names of the host constructors (`HTMLElement.name`).
    host_fn_names: HashMap<usize, &'static str>,
    fn_prototypes: HashMap<usize, ObjectProperties>,
    /// Live `ObjectRef` prototypes assigned via `F.prototype = obj`.
    fn_prototype_objects: HashMap<usize, usize>,
    /// `[[Prototype]]` links of plain objects whose prototype is itself a data object (an
    /// object or array that is not a function's prototype): `Object.create(obj)`,
    /// `Object.setPrototypeOf(o, obj)`. Read through when a property is not found.
    pub(crate) object_prototypes: HashMap<usize, ScriptValue>,
    /// Live `[[Prototype]]` parent links between function prototypes (from `Object.create(Base.prototype)`).
    fn_prototype_parents: HashMap<usize, usize>,
    /// Functions whose `prototype` was set to a host constructor's prototype object
    /// (`w.prototype = HTMLElement.prototype`): both then share that one object.
    /// Prototypes taken from script functions are still copied.
    fn_prototype_aliases: HashMap<usize, usize>,
    /// Interface objects from `vm::interfaces` that descend from `Node`.
    node_interfaces: HashSet<usize>,
    /// Body offsets of the script functions running now, innermost last.
    active_origins: Vec<CodeOrigin>,
    /// Names of the scripts run so far ("inline script #3", ...), indexed by `CodeOrigin::script`.
    script_names: Vec<String>,
    /// Name given by the host for the next script `eval_script` runs.
    next_script_name: Option<String>,
    /// The script whose top level is running, or that ran last.
    current_script: u32,
    /// URL of the currently executing module/script (for `import.meta.url` and relative `import`).
    current_script_url: Option<String>,
    /// Cached ES module namespace objects keyed by resolved module URL/specifier.
    modules: HashMap<String, ScriptValue>,
    /// The document's merged import maps (`<script type="importmap">`).
    import_map: import_map::ImportMap,
    /// Keys of plain objects defined non-enumerable (`Object.defineProperty` without
    /// `enumerable: true`), keyed by object id.
    non_enumerable: HashMap<usize, std::collections::HashSet<String>>,
    /// The shared `timeRemaining` function of idle deadlines, made on first use.
    idle_time_remaining: Option<usize>,
    /// Stack of active module namespace `plain_objects` IDs for `export` statements.
    module_exports_stack: Vec<usize>,
    /// Live ESM export bindings keyed by `ns_id` -> `exported_name` -> `(source_scope, local_name)`.
    module_live_exports: HashMap<usize, HashMap<String, (Scope, String)>>,
    /// The `<script>` element running now, for `document.currentScript`.
    current_script_element: Option<NodeId>,
    /// Script elements that ran or are queued, so each runs once (see `vm::inserted_scripts`).
    started_scripts: HashSet<NodeId>,
    /// Script elements inserted by scripts and not yet run.
    pending_scripts: Vec<NodeId>,
    running_inserted_scripts: bool,
    inserted_script_count: usize,
    inserted_script_limit_logged: bool,
    /// Errors of inserted scripts, handed to the host with `finish_document`.
    inserted_script_errors: Vec<LumenError>,
    function_properties: HashMap<usize, ObjectProperties>,
    function_getters: HashMap<usize, HashMap<String, (usize, bool, bool)>>,
    /// Static setters of functions (`static set x(v)`, `Object.defineProperty(F, k, { set })`).
    function_setters: HashMap<usize, HashMap<String, usize>>,
    /// `[[Prototype]]` of functions set with `Object.setPrototypeOf(F, G)` (how transpiled
    /// classes inherit static members); classes fall back to their `extends` parent.
    function_parents: HashMap<usize, usize>,
    /// Set once a script defines an accessor property: see `vm::accessors`.
    accessors_defined: bool,
    /// Standard DOM members already logged as missing: see `vm::dom_support`.
    reported_dom_members: dom_support::ReportedDomMembers,
    virtual_time_ms: u64,
    /// When the next garbage collection runs.
    gc: gc::GcState,
    /// Small LRU/ring cache of char lengths and UTF-8 checkpoints for large strings.
    string_cache: std::cell::RefCell<StringIndexCache>,
}

type ObjectProperties = Vec<(String, ScriptValue)>;

enum StaticMember {
    Value(ScriptValue),
    Getter(usize),
}

enum ReceiverKey<'a, Index = ScriptValue> {
    Named(&'a str),
    Indexed(Index),
}

enum ReceiverLocation<'a> {
    Binding(&'a str),
    Property {
        owner: ScriptValue,
        key: ReceiverKey<'a>,
        outer: Option<Box<ReceiverLocation<'a>>>,
    },
}

mod accessors;
mod array_methods;
mod dom_support;
mod elements;
mod gc;
pub use gc::GcStats;
pub(crate) mod generators;
mod import_map;
mod inserted_scripts;
mod interfaces;
mod intl;
mod iteration;
pub(crate) mod media;
mod message_channel;
mod random;
mod readiness;
mod reflect;
mod request;
mod stack_guard;
mod string_replace;
pub(crate) mod tree_walker;
mod xhr;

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
            set_interval: reg_host(HostBuiltin::SetInterval),
            clear_timeout: reg_host(HostBuiltin::ClearTimeout),
            request_animation_frame: reg_host(HostBuiltin::RequestAnimationFrame),
            cancel_animation_frame: reg_host(HostBuiltin::CancelAnimationFrame),
            fetch: reg_host(HostBuiltin::Fetch),
            map: reg_host(HostBuiltin::Map),
            set: reg_host(HostBuiltin::Set),
            event: reg_host(HostBuiltin::Event),
            custom_event: reg_host(HostBuiltin::CustomEvent),
            abort_controller: reg_host(HostBuiltin::AbortController),
            date: reg_host(HostBuiltin::Date),
            regexp: reg_host(HostBuiltin::RegExp),
            number: reg_host(HostBuiltin::Number),
            string: reg_host(HostBuiltin::GlobalFn("String")),
            string_from_char_code: reg_host(HostBuiltin::StringStaticMethod("fromCharCode")),
            string_from_code_point: reg_host(HostBuiltin::StringStaticMethod("fromCodePoint")),
            function: reg_host(HostBuiltin::Object),
            object: reg_host(HostBuiltin::Object),
            event_target: reg_host(HostBuiltin::Object),
            element: reg_host(HostBuiltin::Object),
            html_element: reg_host(HostBuiltin::Object),
            node: reg_host(HostBuiltin::Object),
            document: reg_host(HostBuiltin::Object),
            document_fragment: reg_host(HostBuiltin::Object),
            character_data: reg_host(HostBuiltin::Object),
            array: reg_host(HostBuiltin::Array),
            symbol: reg_host(HostBuiltin::Symbol),
            obj_has_own_property: reg_host(HostBuiltin::ObjHasOwnProperty),
            obj_to_string: reg_host(HostBuiltin::ObjToString),
            obj_property_is_enumerable: reg_host(HostBuiltin::ObjPropertyIsEnumerable),
            obj_is_prototype_of: reg_host(HostBuiltin::ObjIsPrototypeOf),
            obj_value_of: reg_host(HostBuiltin::ObjValueOf),
            obj_to_locale_string: reg_host(HostBuiltin::ObjToLocaleString),
            make_iterator: reg_host(HostBuiltin::MakeIterator),
            iterator: reg_host(HostBuiltin::Object),
            port_post_message: reg_host(HostBuiltin::PortPostMessage),
            port_add_listener: reg_host(HostBuiltin::PortListener(false)),
            port_remove_listener: reg_host(HostBuiltin::PortListener(true)),
            port_noop: reg_host(HostBuiltin::PortNoop),
            port_deliver: reg_host(HostBuiltin::PortDeliver),
            xhr: xhr::XhrMethod::ALL.map(|method| reg_host(HostBuiltin::Xhr(method))),
            get_computed_style: reg_host(HostBuiltin::GetComputedStyle),
            json_parse: reg_host(HostBuiltin::JsonParse),
            json_stringify: reg_host(HostBuiltin::JsonStringify),
        };

        let math_methods = MATH_METHODS
            .iter()
            .map(|&name| (name, reg_host(HostBuiltin::MathMethod(name))))
            .collect();
        let reflect_methods = reflect::REFLECT_METHODS
            .iter()
            .map(|&name| (name, reg_host(HostBuiltin::ReflectMethod(name))))
            .collect();
        let node_methods = ["appendChild", "insertBefore", "removeChild", "contains"]
            .into_iter()
            .map(|name| (name, reg_host(HostBuiltin::NodeMethod(name))))
            .collect();
        let dom_methods = crate::dom_api::ELEMENT_PROTOTYPE_METHODS
            .iter()
            .chain(crate::dom_api::DOCUMENT_PROTOTYPE_METHODS.iter())
            .chain(media::METHODS.iter())
            .map(|&name| (name, reg_host(HostBuiltin::DomMethod(name))))
            .collect();
        let object_methods = [
            "keys",
            "getOwnPropertyNames",
            "getOwnPropertyDescriptors",
            "values",
            "entries",
            "fromEntries",
            "assign",
            "create",
            "defineProperty",
            "defineProperties",
            "freeze",
            "seal",
            "preventExtensions",
            "isExtensible",
            "isFrozen",
            "isSealed",
            "setPrototypeOf",
            "getOwnPropertyDescriptor",
            "getOwnPropertySymbols",
            "hasOwn",
            "is",
            "getPrototypeOf",
        ]
        .into_iter()
        .map(|name| (name, reg_host(HostBuiltin::ObjectStaticMethod(name))))
        .collect();
        let number_methods = [
            "isNaN",
            "isFinite",
            "isInteger",
            "isSafeInteger",
            "parseInt",
            "parseFloat",
        ]
        .into_iter()
        .map(|name| (name, reg_host(HostBuiltin::NumberStaticMethod(name))))
        .collect();
        let array_static_methods = ["isArray", "from", "of"]
            .into_iter()
            .map(|name| (name, reg_host(HostBuiltin::ArrayStaticMethod(name))))
            .collect();
        let array_methods = [
            "push",
            "pop",
            "shift",
            "unshift",
            "slice",
            "splice",
            "concat",
            "reverse",
            "sort",
            "indexOf",
            "lastIndexOf",
            "map",
            "filter",
            "some",
            "every",
            "find",
            "findIndex",
            "reduce",
            "flat",
            "flatMap",
            "toSorted",
            "toReversed",
            "fill",
            "join",
            "includes",
            "forEach",
            "at",
            "findLast",
            "findLastIndex",
            "reduceRight",
            "with",
            "toSpliced",
            "copyWithin",
            "keys",
            "values",
            "entries",
            "toString",
            "toLocaleString",
        ]
        .into_iter()
        .map(|name| (name, reg_host(HostBuiltin::ArrayMethod(name))))
        .collect();
        let this_methods = THIS_METHODS
            .iter()
            .map(|&name| (name, reg_host(HostBuiltin::ThisMethod(name))))
            .collect();
        let promise_statics = PROMISE_STATICS
            .iter()
            .map(|&name| (name, reg_host(HostBuiltin::PromiseStaticMethod(name))))
            .collect();
        let collection_methods = COLLECTION_METHODS
            .into_iter()
            .map(|name| (name, reg_host(HostBuiltin::CollectionMethod(name))))
            .collect();
        let string_methods = [
            "trim",
            "trimStart",
            "trimLeft",
            "trimEnd",
            "trimRight",
            "toUpperCase",
            "toLowerCase",
            "includes",
            "startsWith",
            "endsWith",
            "split",
            "replace",
            "replaceAll",
            "match",
            "search",
            "indexOf",
            "lastIndexOf",
            "charAt",
            "charCodeAt",
            "codePointAt",
            "substring",
            "substr",
            "repeat",
            "slice",
            "padStart",
            "padEnd",
            "concat",
            "localeCompare",
            "normalize",
            "at",
            "toString",
            "valueOf",
        ]
        .into_iter()
        .map(|name| (name, reg_host(HostBuiltin::StringMethod(name))))
        .collect();
        let date_getters = crate::date::GETTERS
            .iter()
            .map(|&name| (name, reg_host(HostBuiltin::DateGetter(name))))
            .collect();
        let regexp_methods = ["exec", "test", "toString"]
            .into_iter()
            .map(|name| (name, reg_host(HostBuiltin::RegExpMethod(name))))
            .collect();
        let function_methods = ["call", "apply", "bind", "toString"]
            .into_iter()
            .map(|name| (name, reg_host(HostBuiltin::FunctionMethod(name))))
            .collect();
        let mut globals = HashMap::new();
        globals.insert("this".to_string(), make_window_object());
        globals.insert("window".to_string(), make_window_object());
        globals.insert("self".to_string(), make_window_object());
        globals.insert("globalThis".to_string(), make_window_object());
        globals.insert("top".to_string(), make_window_object());
        globals.insert("parent".to_string(), make_window_object());
        globals.insert("document".to_string(), make_document_object());
        globals.insert("location".to_string(), make_location_object());
        globals.insert("history".to_string(), make_history_object());
        globals.insert("console".to_string(), make_console_object());
        globals.insert("Math".to_string(), make_math_object());
        let proxy_fn = reg_host(HostBuiltin::Proxy);
        globals.insert("Proxy".to_string(), ScriptValue::Function(proxy_fn));
        globals.insert(
            "queueMicrotask".to_string(),
            ScriptValue::Function(reg_host(HostBuiltin::QueueMicrotask)),
        );
        globals.insert("Reflect".to_string(), crate::dom_api::make_reflect_object());
        globals.insert(
            "isNaN".to_owned(),
            ScriptValue::Function(reg_host(HostBuiltin::IsNaN)),
        );
        globals.insert(
            "isFinite".to_owned(),
            ScriptValue::Function(reg_host(HostBuiltin::IsFinite)),
        );
        for name in [
            "encodeURI",
            "decodeURI",
            "encodeURIComponent",
            "decodeURIComponent",
            "atob",
            "btoa",
            "parseInt",
            "parseFloat",
            "Boolean",
            "scrollTo",
            "scroll",
            "scrollBy",
            "focus",
            "blur",
            "postMessage",
            "getSelection",
            "matchMedia",
            "eval",
            "structuredClone",
            "requestIdleCallback",
            "cancelIdleCallback",
            "open",
            "close",
            "stop",
            "print",
            "alert",
            "confirm",
            "prompt",
            "reportError",
            "moveTo",
            "resizeTo",
        ] {
            globals.insert(
                name.to_owned(),
                ScriptValue::Function(reg_host(HostBuiltin::GlobalFn(name))),
            );
        }
        globals.insert("String".to_owned(), ScriptValue::Function(host_fns.string));
        globals.insert(
            "Function".to_owned(),
            ScriptValue::Function(host_fns.function),
        );
        globals.insert(
            "getComputedStyle".to_owned(),
            ScriptValue::Function(host_fns.get_computed_style),
        );
        globals.insert("JSON".to_string(), make_json_object());
        let number_format = reg_host(HostBuiltin::Intl(intl::IntlKind::NumberFormat));
        let date_time_format = reg_host(HostBuiltin::Intl(intl::IntlKind::DateTimeFormat));
        let supported_locales = reg_host(HostBuiltin::IntlSupportedLocales);
        let locale = reg_host(HostBuiltin::Intl(intl::IntlKind::Locale));
        let plural_rules = reg_host(HostBuiltin::Intl(intl::IntlKind::PluralRules));
        globals.insert(
            "Intl".to_string(),
            ScriptValue::Object(vec![
                (
                    "NumberFormat".to_string(),
                    ScriptValue::Function(number_format),
                ),
                (
                    "DateTimeFormat".to_string(),
                    ScriptValue::Function(date_time_format),
                ),
                ("Locale".to_string(), ScriptValue::Function(locale)),
                (
                    "PluralRules".to_string(),
                    ScriptValue::Function(plural_rules),
                ),
            ]),
        );
        globals.insert("localStorage".to_string(), make_storage_object("local"));
        globals.insert("sessionStorage".to_string(), make_storage_object("session"));
        globals.insert("performance".to_string(), make_performance_object());
        let mut navigator = make_navigator_object();
        if let ScriptValue::Object(pairs) = &mut navigator {
            for name in ["sendBeacon", "javaEnabled", "vibrate", "getGamepads"] {
                pairs.push((
                    name.to_string(),
                    ScriptValue::Function(reg_host(HostBuiltin::GlobalFn(name))),
                ));
            }
        }
        globals.insert("navigator".to_string(), navigator);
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
        globals.insert("Date".to_string(), ScriptValue::Function(host_fns.date));
        globals.insert("RegExp".to_string(), ScriptValue::Function(host_fns.regexp));
        globals.insert("Number".to_string(), ScriptValue::Function(host_fns.number));
        globals.insert("Object".to_string(), ScriptValue::Function(host_fns.object));
        globals.insert("Array".to_string(), ScriptValue::Function(host_fns.array));
        globals.insert("Symbol".to_string(), ScriptValue::Function(host_fns.symbol));
        globals.insert(
            "customElements".to_string(),
            make_custom_elements_object(&mut reg_host),
        );
        for (name, id) in [
            ("Document", host_fns.document),
            ("DocumentFragment", host_fns.document_fragment),
            ("CharacterData", host_fns.character_data),
            ("Element", host_fns.element),
            ("Node", host_fns.node),
            ("HTMLElement", host_fns.html_element),
            ("EventTarget", host_fns.event_target),
        ] {
            globals.insert(name.to_string(), ScriptValue::Function(id));
        }
        let mut host_fn_names: HashMap<usize, &'static str> = HashMap::new();
        for (name, id) in [
            ("Object", host_fns.object),
            ("EventTarget", host_fns.event_target),
            ("Array", host_fns.array),
            ("Symbol", host_fns.symbol),
            ("Iterator", host_fns.iterator),
            ("Map", host_fns.map),
            ("Set", host_fns.set),
            ("Event", host_fns.event),
            ("Document", host_fns.document),
            ("DocumentFragment", host_fns.document_fragment),
            ("CharacterData", host_fns.character_data),
            ("Element", host_fns.element),
            ("Node", host_fns.node),
            ("HTMLElement", host_fns.html_element),
        ] {
            host_fn_names.insert(id, name);
        }
        let interfaces = interfaces::register(&mut reg_host, &host_fns);
        host_fn_names.extend(interfaces.globals.iter().map(|&(name, id)| (id, name)));
        let shadow_root_interface = interfaces
            .globals
            .iter()
            .find(|(name, _)| *name == "ShadowRoot")
            .map_or(host_fns.document_fragment, |&(_, id)| id);
        for &(name, id) in &interfaces.globals {
            globals.insert(name.to_string(), ScriptValue::Function(id));
        }
        globals.insert("NodeFilter".to_string(), make_node_filter_object());
        globals.insert("Map".to_string(), ScriptValue::Function(host_fns.map));
        globals.insert("Set".to_string(), ScriptValue::Function(host_fns.set));
        globals.insert(
            "WeakMap".to_string(),
            ScriptValue::Function(reg_host(HostBuiltin::WeakMap)),
        );
        globals.insert(
            "WeakSet".to_string(),
            ScriptValue::Function(reg_host(HostBuiltin::WeakSet)),
        );
        globals.insert("Event".to_string(), ScriptValue::Function(host_fns.event));
        for ev_ctor in [
            "UIEvent",
            "MouseEvent",
            "KeyboardEvent",
            "PointerEvent",
            "FocusEvent",
            "InputEvent",
            "TouchEvent",
            "WheelEvent",
            "ErrorEvent",
            "MessageEvent",
            "HashChangeEvent",
            "PopStateEvent",
            "TransitionEvent",
            "AnimationEvent",
        ] {
            globals.insert(ev_ctor.to_string(), ScriptValue::Function(host_fns.event));
        }
        globals.insert(
            "CustomEvent".to_string(),
            ScriptValue::Function(host_fns.custom_event),
        );
        globals.insert(
            "AbortController".to_string(),
            ScriptValue::Function(host_fns.abort_controller),
        );
        globals.insert(
            "setInterval".to_string(),
            ScriptValue::Function(host_fns.set_interval),
        );
        globals.insert(
            "clearInterval".to_string(),
            ScriptValue::Function(host_fns.clear_timeout),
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
        for err_name in [
            "TypeError",
            "RangeError",
            "SyntaxError",
            "ReferenceError",
            "URIError",
            "EvalError",
            "DOMException",
        ] {
            globals.insert(
                err_name.to_string(),
                ScriptValue::Function(reg_host(HostBuiltin::NamedError(err_name))),
            );
        }
        globals.insert(
            "Image".to_string(),
            ScriptValue::Function(reg_host(HostBuiltin::Image)),
        );
        globals.insert(
            "XMLHttpRequest".to_string(),
            ScriptValue::Function(reg_host(HostBuiltin::XmlHttpRequest)),
        );
        globals.insert(
            "Headers".to_string(),
            ScriptValue::Function(reg_host(HostBuiltin::Headers)),
        );
        globals.insert(
            "Request".to_string(),
            ScriptValue::Function(reg_host(HostBuiltin::Request)),
        );
        globals.insert(
            "FormData".to_string(),
            ScriptValue::Function(reg_host(HostBuiltin::FormData)),
        );
        // Lumen records no performance entries: `PerformanceObserver.supportedEntryTypes` is [].
        let performance_observer = reg_host(HostBuiltin::NoopObserver);
        globals.insert(
            "PerformanceObserver".to_string(),
            ScriptValue::Function(performance_observer),
        );
        for obs_name in [
            "IntersectionObserver",
            "ResizeObserver",
            "ReportingObserver",
            "BroadcastChannel",
            "FileReader",
            "Blob",
            "Response",
            "FinalizationRegistry",
            "WeakRef",
            "ReadableStream",
            "WritableStream",
            "TransformStream",
            "XMLSerializer",
        ] {
            globals.insert(
                obs_name.to_string(),
                ScriptValue::Function(reg_host(HostBuiltin::NoopObserver)),
            );
        }
        globals.insert(
            "MessageChannel".to_string(),
            ScriptValue::Function(reg_host(HostBuiltin::MessageChannel)),
        );
        globals.insert(
            "DOMParser".to_string(),
            ScriptValue::Function(reg_host(HostBuiltin::DomParser)),
        );
        globals.insert(
            "TextEncoder".to_string(),
            ScriptValue::Function(reg_host(HostBuiltin::TextEncoder)),
        );
        globals.insert(
            "TextDecoder".to_string(),
            ScriptValue::Function(reg_host(HostBuiltin::TextDecoder)),
        );
        globals.insert(
            "ArrayBuffer".to_string(),
            ScriptValue::Function(reg_host(HostBuiltin::ArrayBuffer)),
        );
        globals.insert(
            "SharedArrayBuffer".to_string(),
            ScriptValue::Function(reg_host(HostBuiltin::ArrayBuffer)),
        );
        globals.insert(
            "DataView".to_string(),
            ScriptValue::Function(reg_host(HostBuiltin::NoopObserver)),
        );
        for (ta_name, bits) in [
            ("Uint8Array", 8),
            ("Uint8ClampedArray", 8),
            ("Int8Array", 8),
            ("Uint16Array", 16),
            ("Int16Array", 16),
            ("Uint32Array", 32),
            ("Int32Array", 32),
            ("Float32Array", 0),
            ("Float64Array", 0),
            ("BigInt64Array", 64),
            ("BigUint64Array", 64),
        ] {
            globals.insert(
                ta_name.to_string(),
                ScriptValue::Function(reg_host(HostBuiltin::TypedArray(bits))),
            );
        }
        let crypto = ScriptValue::Object(vec![
            (
                "getRandomValues".to_string(),
                ScriptValue::Function(reg_host(HostBuiltin::CryptoGetRandomValues)),
            ),
            (
                "randomUUID".to_string(),
                ScriptValue::Function(reg_host(HostBuiltin::CryptoRandomUuid)),
            ),
        ]);
        globals.insert("crypto".to_string(), crypto);
        for (name, remove) in [("addEventListener", false), ("removeEventListener", true)] {
            globals.insert(
                name.to_string(),
                ScriptValue::Function(reg_host(HostBuiltin::WindowListener(remove))),
            );
        }
        globals.insert(
            "CSS".to_string(),
            ScriptValue::Object(vec![(
                "supports".to_string(),
                ScriptValue::Function(reg_host(HostBuiltin::CssSupports)),
            )]),
        );
        globals.insert(
            "Iterator".to_string(),
            ScriptValue::Function(host_fns.iterator),
        );
        for (name, builtin) in [
            (generators::RUN_BINDING, HostBuiltin::GeneratorRun),
            (
                generators::YIELD_BINDING,
                HostBuiltin::GeneratorYield(false),
            ),
            (
                generators::YIELD_ALL_BINDING,
                HostBuiltin::GeneratorYield(true),
            ),
        ] {
            globals.insert(name.to_string(), ScriptValue::Function(reg_host(builtin)));
        }
        globals.insert(
            "BigInt".to_string(),
            ScriptValue::Function(reg_host(HostBuiltin::BigInt)),
        );

        let history_methods: Vec<(&'static str, usize)> =
            ["pushState", "replaceState", "back", "forward", "go"]
                .into_iter()
                .map(|name| (name, reg_host(HostBuiltin::HistoryMethod(name))))
                .collect();
        let initial_href = "local://document/".to_owned();
        Self {
            history_methods,
            limits,
            scopes: vec![Scope::new(globals)],
            functions,
            host_fns,
            math_methods,
            reflect_methods,
            computed_styles: crate::computed_style::ComputedStyles::default(),
            node_methods,
            dom_methods,
            dom_getters: HashMap::new(),
            dom_setters: HashMap::new(),
            object_methods,
            number_methods,
            array_static_methods,
            array_methods,
            string_methods,
            collection_methods,
            this_methods,
            promise_statics,
            date_getters,
            regexp_methods,
            function_methods,
            listeners: Vec::new(),
            readiness: readiness::Readiness::default(),
            timers: Vec::new(),
            promises: Vec::new(),
            combinators: Vec::new(),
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
            proxies: Vec::new(),
            instances: Vec::new(),
            maps: Vec::new(),
            sets: Vec::new(),
            walkers: Vec::new(),
            iterators: Vec::new(),
            abort_signals: Vec::new(),
            script_events: Vec::new(),
            cookies: HashMap::new(),
            cookie_bridge: HostCookieBridge(None),
            active_super_class: None,
            constructing_classes: Vec::new(),
            pending_new_target: None,
            generator_buffers: Vec::new(),
            user_fn_names: HashMap::new(),
            local_storage: HashMap::new(),
            session_storage: HashMap::new(),
            console_logs: Vec::new(),
            total_script_bytes: 0,
            heap_bytes_used: 0,
            heap_released: HeapReleaseSink::default(),
            dom_mutated: false,
            next_event_id: 1,
            next_timer_id: 1,
            timer_nesting: 0,
            next_symbol_id: 1,
            plain_objects: Vec::new(),
            node_properties: HashMap::new(),
            document_fragments: HashSet::new(),
            closed_shadow_roots: HashSet::new(),
            node_prototypes: HashMap::new(),
            shadow_root_interface,
            tag_interfaces: interfaces.tag_interfaces,
            text_interface: interfaces.text,
            comment_interface: interfaces.comment,
            stack_guard: stack_guard::StackGuard::default(),
            stack_budget: stack_guard::DEFAULT_STACK_BUDGET,
            template_contents: HashMap::new(),
            template_content_roots: HashSet::new(),
            custom_elements: HashMap::new(),
            custom_element_names: HashMap::new(),
            upgraded: HashMap::new(),
            pending_elements: Vec::new(),
            attribute_reactions: elements::AttributeReactions::default(),
            pending_definitions: HashMap::new(),
            host_fn_names,
            fn_prototypes: HashMap::from([(host_fns.node, node_type_constants())]),
            fn_prototype_objects: HashMap::new(),
            object_prototypes: HashMap::new(),
            fn_prototype_aliases: HashMap::new(),
            fn_prototype_parents: [
                (host_fns.node, host_fns.event_target),
                (host_fns.html_element, host_fns.element),
                (host_fns.element, host_fns.node),
                (host_fns.document_fragment, host_fns.node),
                (host_fns.document, host_fns.node),
                (host_fns.character_data, host_fns.node),
            ]
            .into_iter()
            .chain(interfaces.prototype_parents)
            .collect(),
            node_interfaces: interfaces.node_interfaces,
            active_origins: Vec::new(),
            script_names: Vec::new(),
            next_script_name: None,
            current_script: 0,
            current_script_url: None,
            modules: HashMap::new(),
            import_map: import_map::ImportMap::default(),
            non_enumerable: HashMap::new(),
            idle_time_remaining: None,
            module_exports_stack: Vec::new(),
            module_live_exports: HashMap::new(),
            current_script_element: None,
            started_scripts: HashSet::new(),
            pending_scripts: Vec::new(),
            running_inserted_scripts: false,
            inserted_script_count: 0,
            inserted_script_limit_logged: false,
            inserted_script_errors: Vec::new(),
            function_properties: HashMap::from([
                (host_fns.node, node_type_constants()),
                (
                    number_format,
                    vec![(
                        "supportedLocalesOf".to_string(),
                        ScriptValue::Function(supported_locales),
                    )],
                ),
                (
                    date_time_format,
                    vec![(
                        "supportedLocalesOf".to_string(),
                        ScriptValue::Function(supported_locales),
                    )],
                ),
                (
                    plural_rules,
                    vec![(
                        "supportedLocalesOf".to_string(),
                        ScriptValue::Function(supported_locales),
                    )],
                ),
                (
                    performance_observer,
                    vec![(
                        "supportedEntryTypes".to_string(),
                        ScriptValue::Array(Vec::new().into()),
                    )],
                ),
            ]),
            function_getters: HashMap::new(),
            function_setters: HashMap::new(),
            function_parents: HashMap::new(),
            accessors_defined: false,
            reported_dom_members: dom_support::ReportedDomMembers::default(),
            virtual_time_ms: 0,
            gc: gc::GcState::default(),
            string_cache: std::cell::RefCell::new(StringIndexCache::default()),
        }
    }

    /// Installs host callbacks for reading and writing `document.cookie` partitioned by origin.
    pub fn set_cookie_bridge(&mut self, read: CookieReadFn, write: CookieWriteFn) {
        self.cookie_bridge = HostCookieBridge(Some((read, write)));
    }

    /// Sets the layout viewport dimensions exposed via `window.innerWidth` and
    /// `window.innerHeight`.
    pub fn set_viewport_size(&mut self, width: u32, height: u32) {
        if self.viewport_size() != (width, height) {
            self.computed_styles.invalidate();
        }
        self.viewport_width = width;
        self.viewport_height = height;
    }

    /// Supplies local external stylesheets fetched for this document.
    pub fn set_external_stylesheets(&mut self, stylesheets: &HashMap<String, String>) {
        self.computed_styles.set_external(stylesheets);
    }

    pub(crate) fn get_computed_style(
        &mut self,
        doc: &Document,
        args: &[ScriptValue],
    ) -> Result<ScriptValue, LumenError> {
        let Some(ScriptValue::Element(node)) = args.first() else {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                "getComputedStyle expects an element",
            ));
        };
        if doc.tag_name(*node).is_none() {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                "getComputedStyle expects an element node",
            ));
        }
        let properties = self
            .computed_styles
            .for_element(doc, *node, self.viewport_size())?;
        let bytes = properties.iter().fold(24usize, |size, (key, value)| {
            size.saturating_add(key.len())
                .saturating_add(estimate_value_bytes(value))
        });
        self.alloc_heap(bytes)?;
        Ok(ScriptValue::Object(properties))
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
        self.enter_script_task(doc);
        let result = self.drain_microtasks_task(doc);
        self.leave_script_task();
        result
    }

    fn drain_microtasks_task(&mut self, doc: &mut Document) -> Result<usize, LumenError> {
        let mut fuel = BudgetCounter::new(LimitKind::ScriptSteps, self.limits.max_script_steps);
        let mut micro_budget =
            BudgetCounter::new(LimitKind::Microtasks, self.limits.max_microtasks);
        self.drain_microtasks_and_observers(doc, &mut fuel, &mut micro_budget, None)
    }

    /// Returns the number of currently queued `setInterval` / `setTimeout` / `requestAnimationFrame` callbacks.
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

    /// Advances virtual timer time by `delta_ms` and executes ready `setInterval` / `setTimeout` /
    /// `requestAnimationFrame` callbacks in due order within fuel and pending-timer limits.
    pub fn tick_timers(&mut self, doc: &mut Document, delta_ms: u64) -> Result<usize, LumenError> {
        self.enter_script_task(doc);
        let result = self.tick_timers_task(doc, delta_ms);
        self.leave_script_task();
        result
    }

    fn tick_timers_task(&mut self, doc: &mut Document, delta_ms: u64) -> Result<usize, LumenError> {
        self.poll_fetches()?;
        self.virtual_time_ms = self.virtual_time_ms.saturating_add(delta_ms);
        let mut fuel = BudgetCounter::new(LimitKind::ScriptSteps, self.limits.max_script_steps);
        let mut micro_budget =
            BudgetCounter::new(LimitKind::Microtasks, self.limits.max_microtasks);
        let mut fired = 0usize;

        loop {
            // Nothing of the previous callback is held here: a safe point to collect.
            self.collect_between_callbacks(doc);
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
            let outcome = self
                .call_user_fn(doc, timer.fn_id, call_args, &mut fuel, 0, None)
                .map_err(|abort| abort_to_lumen_error(self, abort))
                .and_then(|_| {
                    self.drain_microtasks_and_observers(doc, &mut fuel, &mut micro_budget, None)
                });
            self.timer_nesting = previous;
            outcome?;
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
    pub fn heap_bytes_used(&self) -> usize {
        self.heap_bytes_used.saturating_sub(
            self.heap_released
                .load(std::sync::atomic::Ordering::Relaxed),
        )
    }

    pub(crate) const fn host_fn_ids(&self) -> HostFnIds {
        self.host_fns
    }

    fn native_array_method(&self, name: &str) -> Option<ScriptValue> {
        self.array_methods
            .get(name)
            .copied()
            .map(ScriptValue::Function)
    }

    /// A `Map` (`set: false`) or `Set` (`set: true`) method as a function value.
    pub(crate) fn collection_method(&self, name: &str, set: bool) -> Option<ScriptValue> {
        let member = if set {
            !matches!(name, "get" | "set")
        } else {
            name != "add"
        };
        self.collection_methods
            .get(name)
            .filter(|_| member)
            .copied()
            .map(ScriptValue::Function)
    }

    pub(crate) fn native_node_method(&self, name: &str) -> Option<ScriptValue> {
        self.node_methods
            .get(name)
            .copied()
            .map(ScriptValue::Function)
    }

    /// The core DOM interface a node interface descends from, following prototype parents
    /// (`ShadowRoot` → `DocumentFragment`, `Text` → `CharacterData`, `SVGElement` → `Element`).
    fn core_node_interface(&self, fn_id: usize) -> usize {
        let core = [
            self.host_fns.element,
            self.host_fns.html_element,
            self.host_fns.document,
            self.host_fns.document_fragment,
            self.host_fns.character_data,
            self.host_fns.node,
        ];
        let mut current = fn_id;
        for _ in 0..=self.limits.max_script_call_depth {
            if core.contains(&current) {
                return current;
            }
            match self.prototype_parent(current) {
                Some(parent) => current = parent,
                None => break,
            }
        }
        // A class that does not reach a DOM interface (rare): treat it as an element.
        self.host_fns.element
    }

    /// A built-in method that instances of the node interface `fn_id` have. Element methods
    /// (`getAttribute`, `matches`, ...) belong to elements only: a polyfill that checks
    /// `fragment.getAttribute` before calling it must see `undefined` on fragments and text.
    pub(crate) fn interface_native_method(&self, fn_id: usize, name: &str) -> Option<ScriptValue> {
        if let Some(native) = self.native_node_method(name) {
            return Some(native);
        }
        let core = self.core_node_interface(fn_id);
        if core == self.host_fns.element || core == self.host_fns.html_element {
            return self.native_element_method(name);
        }
        if core == self.host_fns.document {
            return self.native_document_method(name);
        }
        let shared = matches!(
            name,
            "cloneNode"
                | "replaceChild"
                | "getRootNode"
                | "addEventListener"
                | "removeEventListener"
                | "dispatchEvent"
        );
        let allowed = shared
            || (core == self.host_fns.document_fragment
                && matches!(name, "querySelector" | "querySelectorAll"))
            || (core == self.host_fns.character_data && name == "remove");
        if allowed {
            self.native_element_method(name)
        } else {
            None
        }
    }

    /// Resolves an element-level method as a function value (`Element.prototype.x`).
    pub(crate) fn native_element_method(&self, name: &str) -> Option<ScriptValue> {
        if !crate::dom_api::ELEMENT_PROTOTYPE_METHODS.contains(&name) {
            return None;
        }
        self.dom_methods
            .get(name)
            .copied()
            .map(ScriptValue::Function)
    }

    /// Resolves a document-level method as a function value (`Document.prototype.x`).
    pub(crate) fn native_document_method(&self, name: &str) -> Option<ScriptValue> {
        if !crate::dom_api::DOCUMENT_PROTOTYPE_METHODS.contains(&name) {
            return self.native_element_method(name);
        }
        self.dom_methods
            .get(name)
            .copied()
            .map(ScriptValue::Function)
    }

    pub(crate) fn reflect_method(&self, name: &str) -> Option<ScriptValue> {
        self.reflect_methods
            .get(name)
            .copied()
            .map(ScriptValue::Function)
    }

    pub(crate) fn math_method(&self, name: &str) -> Option<ScriptValue> {
        self.math_methods
            .get(name)
            .copied()
            .map(ScriptValue::Function)
    }

    pub(crate) fn global_var(&self, name: &str) -> Option<ScriptValue> {
        self.scopes.first().and_then(|scope| scope.get(name))
    }

    pub(crate) fn set_global_var(
        &mut self,
        name: &str,
        val: ScriptValue,
    ) -> Result<(), LumenError> {
        self.alloc_heap(name.len().saturating_add(estimate_value_bytes(&val)))?;
        let replaced = self
            .scopes
            .first()
            .and_then(|global_scope| global_scope.insert(name.to_owned(), val));
        if let Some(old) = replaced {
            self.release_heap(name.len().saturating_add(estimate_value_bytes(&old)));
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
        if let Some(val) = self.fn_prototype_raw_property(inst.class_fn_id, prop) {
            return val;
        }
        if let Some(method_id) = self.find_class_method(inst.class_fn_id, prop) {
            return ScriptValue::Function(method_id);
        }
        if prop == "constructor" {
            return ScriptValue::Function(inst.class_fn_id);
        }
        ScriptValue::Undefined
    }

    /// The interface (or upgraded custom element class) a node is an instance of.
    fn node_class(&self, doc: &Document, node: NodeId) -> usize {
        if let Some(&class) = self.node_prototypes.get(&node) {
            class
        } else if let Some(state) = self.upgraded.get(&node) {
            state.class
        } else if doc.is_shadow_root(node) {
            self.shadow_root_interface
        } else if self.is_fragment(node) {
            self.host_fns.document_fragment
        } else {
            match doc.node(node).map(|n| &n.kind) {
                Some(NodeKind::Element(_)) => doc
                    .tag_name(node)
                    .and_then(|tag| {
                        if tag.bytes().any(|b| b.is_ascii_uppercase()) {
                            self.tag_interfaces
                                .get(tag.to_ascii_lowercase().as_str())
                                .copied()
                        } else {
                            self.tag_interfaces.get(tag).copied()
                        }
                    })
                    .unwrap_or(self.host_fns.html_element),
                Some(NodeKind::Text(_)) => {
                    self.text_interface.unwrap_or(self.host_fns.character_data)
                }
                Some(NodeKind::Comment(_)) => self
                    .comment_interface
                    .unwrap_or(self.host_fns.character_data),
                _ => self.host_fns.node,
            }
        }
    }

    /// `node instanceof fid`: walks the prototype chain of the node's class.
    fn node_is_instance_of(&self, doc: &Document, node: NodeId, fid: usize) -> bool {
        let fid = self.prototype_owner(fid);
        if fid == self.host_fns.object
            || fid == self.host_fns.node
            || fid == self.host_fns.event_target
        {
            return true;
        }
        let mut class = Some(self.node_class(doc, node));
        for _ in 0..=self.limits.max_script_call_depth {
            let Some(current) = class else {
                return false;
            };
            if current == fid {
                return true;
            }
            class = self
                .fn_prototype_parents
                .get(&current)
                .copied()
                .or_else(|| self.function_parent(current));
        }
        false
    }

    /// Where a function defined now at `offset` comes from: the script of the running
    /// function, or the script whose top level is running.
    fn code_origin(&self, offset: usize) -> CodeOrigin {
        CodeOrigin {
            script: self
                .active_origins
                .last()
                .map_or(self.current_script, |origin| origin.script),
            offset,
        }
    }

    fn script_name(&self, script: u32) -> &str {
        self.script_names
            .get(script as usize)
            .map_or("its script", String::as_str)
    }

    /// Where the running code is: in the function whose body starts at a byte offset of a
    /// named script (with up to two callers), or at the top level of a script.
    pub(crate) fn describe_origin(&self) -> String {
        let mut frames = self.active_origins.iter().rev();
        let Some(innermost) = frames.next() else {
            return format!(
                "at the top level of {}",
                self.script_name(self.current_script)
            );
        };
        let mut out = format!(
            "in the function whose body starts at byte {} of {}",
            innermost.offset,
            self.script_name(innermost.script)
        );
        for caller in frames.take(2) {
            if caller.script == innermost.script {
                out.push_str(&format!(
                    ", called from the function at byte {}",
                    caller.offset
                ));
            } else {
                out.push_str(&format!(
                    ", called from the function at byte {} of {}",
                    caller.offset,
                    self.script_name(caller.script)
                ));
            }
        }
        out
    }

    /// Reading a property of `null` or `undefined` throws a catchable `TypeError`, as in
    /// browsers, instead of quietly giving `undefined`. The message names the expression that
    /// was nullish and where the running function starts, in which script.
    fn reject_nullish_read(
        &self,
        obj: &ScriptValue,
        object: &Expr,
        property: &str,
    ) -> Result<(), EvalAbort> {
        let Some(kind) = nullish_kind(obj) else {
            return Ok(());
        };
        Err(EvalAbort::Lumen(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_TYPE_ERROR",
            format!(
                "cannot read properties of {kind} (reading '{}' of {}) {}",
                truncate_chars(property, 64),
                describe_expr(object, 4),
                self.describe_origin()
            ),
        )))
    }

    /// Gives a node another prototype (`node.__proto__ = proto`, `Object.setPrototypeOf`).
    /// `proto` is a function's prototype object; `null` restores the node's own interface.
    pub(crate) fn set_node_prototype(
        &mut self,
        node: NodeId,
        proto: &ScriptValue,
    ) -> Result<(), LumenError> {
        match proto {
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("fn_prototype") => {
                if let Some(class) = host_usize_field(pairs, "__lumen_fn_id") {
                    self.alloc_heap(16)?;
                    self.node_prototypes.insert(node, class);
                }
            }
            ScriptValue::ObjectRef(obj_id) => {
                if let Some(class) = self
                    .fn_prototype_objects
                    .iter()
                    .find(|&(_, &oid)| oid == *obj_id)
                    .map(|(&fid, _)| fid)
                {
                    self.alloc_heap(16)?;
                    self.node_prototypes.insert(node, class);
                }
            }
            ScriptValue::Null => {
                self.node_prototypes.remove(&node);
            }
            _ => {}
        }
        Ok(())
    }

    pub(crate) fn history_method(&self, name: &str) -> Option<ScriptValue> {
        self.history_methods
            .iter()
            .find(|(method, _)| *method == name)
            .map(|(_, id)| ScriptValue::Function(*id))
    }

    pub(crate) fn mark_closed_shadow_root(&mut self, root: NodeId) {
        self.closed_shadow_roots.insert(root);
    }

    pub(crate) fn is_closed_shadow_root(&self, root: NodeId) -> bool {
        self.closed_shadow_roots.contains(&root)
    }

    /// `Object.getPrototypeOf(value)` and `value.__proto__`.
    /// Whether `proto` is linked as a data prototype (see `object_prototypes`) rather than
    /// mapped to the function whose prototype object it is.
    fn is_data_prototype(&self, proto: &ScriptValue) -> bool {
        match proto {
            ScriptValue::ObjectRef(obj_id) => {
                !self.fn_prototype_objects.values().any(|oid| oid == obj_id)
            }
            ScriptValue::Array(_) => true,
            ScriptValue::Object(pairs) => host_object_tag(pairs).is_none(),
            _ => false,
        }
    }

    /// Finds `prop` along the data-prototype chain of plain object `id`. Returns the object
    /// that holds it and the value.
    pub(crate) fn linked_prototype_property(
        &self,
        doc: &Document,
        id: usize,
        prop: &str,
    ) -> Result<Option<(ScriptValue, ScriptValue)>, LumenError> {
        let mut current = self.object_prototypes.get(&id).cloned();
        // The chain cannot be cyclic (`setPrototypeOf` refuses), but bound the walk anyway.
        for _ in 0..64 {
            let Some(holder) = current.take() else {
                break;
            };
            match &holder {
                ScriptValue::ObjectRef(pid) => {
                    if let Some((_, value)) = self
                        .plain_objects
                        .get(*pid)
                        .and_then(|pairs| pairs.iter().find(|(name, _)| name == prop))
                    {
                        let value = value.clone();
                        return Ok(Some((holder, value)));
                    }
                    if let Some(value) = self
                        .object_class(&holder)
                        .and_then(|class| self.fn_prototype_raw_property(class, prop))
                    {
                        return Ok(Some((holder, value)));
                    }
                    current = self.object_prototypes.get(pid).cloned();
                }
                ScriptValue::Array(items) if prop.parse::<usize>().is_ok() => {
                    let element = prop
                        .parse::<usize>()
                        .ok()
                        .and_then(|index| items.items().get(index).cloned())
                        .filter(|value| !value.is_array_hole());
                    return Ok(element.map(|value| (holder.clone(), value)));
                }
                _ => {
                    let value = self.get_member_value(doc, &holder, prop)?;
                    if matches!(value, ScriptValue::Undefined) {
                        return Ok(None);
                    }
                    return Ok(Some((holder, value)));
                }
            }
        }
        Ok(None)
    }

    /// Whether `key` is inherited by object `value`: from its class prototype or along its
    /// data-prototype chain.
    fn inherited_key_exists(&self, value: &ScriptValue, key: &str) -> bool {
        let mut current = Some(value.clone());
        for _ in 0..64 {
            let Some(object) = current.take() else {
                return false;
            };
            if self
                .object_class(&object)
                .and_then(|class| self.fn_prototype_raw_property(class, key))
                .is_some()
            {
                return true;
            }
            let ScriptValue::ObjectRef(id) = object else {
                return false;
            };
            match self.object_prototypes.get(&id) {
                Some(link @ ScriptValue::ObjectRef(pid)) => {
                    if self
                        .plain_objects
                        .get(*pid)
                        .is_some_and(|pairs| pairs.iter().any(|(k, _)| k == key))
                    {
                        return true;
                    }
                    current = Some(link.clone());
                }
                Some(ScriptValue::Array(items)) => {
                    return key == "length"
                        || array_has_key(&items.items(), key)
                        || items.named_property(key).is_some()
                        || self.native_array_method(key).is_some();
                }
                Some(ScriptValue::Object(pairs)) => {
                    return pairs.iter().any(|(k, _)| k == key);
                }
                _ => return false,
            }
        }
        false
    }

    /// Whether `proto` (a data object) is on the data-prototype chain of `value`.
    fn data_prototype_chain_contains(&self, value: &ScriptValue, proto: &ScriptValue) -> bool {
        let mut current = match value {
            ScriptValue::ObjectRef(id) => self.object_prototypes.get(id),
            _ => None,
        };
        for _ in 0..64 {
            let Some(link) = current else {
                return false;
            };
            let same = match (link, proto) {
                (ScriptValue::ObjectRef(a), ScriptValue::ObjectRef(b)) => a == b,
                (ScriptValue::Array(a), ScriptValue::Array(b)) => a.same_array(b),
                _ => false,
            };
            if same {
                return true;
            }
            current = match link {
                ScriptValue::ObjectRef(id) => self.object_prototypes.get(id),
                _ => None,
            };
        }
        false
    }

    fn prototype_of(&self, doc: &Document, value: &ScriptValue) -> ScriptValue {
        if let ScriptValue::ObjectRef(id) = value {
            if let Some(proto) = self.object_prototypes.get(id) {
                return proto.clone();
            }
        }
        match Some(value) {
            Some(ScriptValue::Object(pairs)) if host_object_tag(pairs) == Some("fn_prototype") => {
                let fn_id = host_usize_field(pairs, "__lumen_fn_id");
                if fn_id == Some(self.host_fns.object) {
                    ScriptValue::Null
                } else {
                    let parent = fn_id.and_then(|id| {
                        self.fn_prototype_parents.get(&id).copied().or_else(|| {
                            match self.functions.get(id) {
                                Some(CallableFn::Class(def)) => def.super_class,
                                _ => None,
                            }
                        })
                    });
                    make_fn_prototype_object(parent.unwrap_or(self.host_fns.object))
                }
            }
            Some(ScriptValue::Object(pairs)) if host_object_tag(pairs) == Some("instance") => {
                host_usize_field(pairs, "__lumen_instance_id")
                    .and_then(|id| self.instances.get(id))
                    .map_or_else(
                        || make_fn_prototype_object(self.host_fns.object),
                        |inst| self.fn_prototype_value(inst.class_fn_id),
                    )
            }
            Some(ScriptValue::Array(_)) => make_fn_prototype_object(self.host_fns.array),
            Some(ScriptValue::Object(pairs)) if host_object_tag(pairs) == Some("iterator") => {
                make_fn_prototype_object(self.host_fns.iterator)
            }
            Some(ScriptValue::Element(node)) => {
                self.fn_prototype_value(self.node_class(doc, *node))
            }
            Some(ScriptValue::Function(id)) => self.function_parent(*id).map_or_else(
                || make_fn_prototype_object(self.host_fns.function),
                ScriptValue::Function,
            ),
            Some(obj @ (ScriptValue::ObjectRef(_) | ScriptValue::Object(_))) => {
                let parent = self
                    .object_properties(obj)
                    .and_then(|pairs| host_usize_field(pairs, "__lumen_proto_fn_id"));
                make_fn_prototype_object(parent.unwrap_or(self.host_fns.object))
            }
            _ => ScriptValue::Null,
        }
    }

    /// `Object.setPrototypeOf(target, proto)` and `target.__proto__ = proto`. `proto` is a
    /// function's prototype object (or a function, for constructors); `null` restores the
    /// default. Returns `false` when the target cannot take another prototype here.
    pub(crate) fn set_object_prototype(
        &mut self,
        target: &ScriptValue,
        proto: &ScriptValue,
    ) -> Result<bool, LumenError> {
        let proto_class = match proto {
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("fn_prototype") => {
                host_usize_field(pairs, "__lumen_fn_id")
            }
            ScriptValue::ObjectRef(obj_id) => self
                .fn_prototype_objects
                .iter()
                .find(|&(_, &oid)| oid == *obj_id)
                .map(|(&fid, _)| fid),
            ScriptValue::Null => None,
            ScriptValue::Function(_) if matches!(target, ScriptValue::Function(_)) => None,
            other => self.object_class(other),
        };
        match target {
            ScriptValue::Element(node) => {
                self.set_node_prototype(*node, proto)?;
            }
            ScriptValue::Function(child) => match proto {
                ScriptValue::Function(parent) if parent != child => {
                    self.alloc_heap(16)?;
                    self.function_parents.insert(*child, *parent);
                }
                ScriptValue::Null => {
                    self.function_parents.remove(child);
                }
                _ => return Ok(false),
            },
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("fn_prototype") => {
                let Some(owner) = host_usize_field(pairs, "__lumen_fn_id") else {
                    return Ok(false);
                };
                match proto_class {
                    Some(parent) if parent != owner => {
                        self.alloc_heap(16)?;
                        self.fn_prototype_parents.insert(owner, parent);
                    }
                    Some(_) => return Ok(false),
                    None => {
                        self.fn_prototype_parents.remove(&owner);
                    }
                }
            }
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("instance") => {
                let (Some(id), Some(class)) =
                    (host_usize_field(pairs, "__lumen_instance_id"), proto_class)
                else {
                    return Ok(false);
                };
                let Some(instance) = self.instances.get_mut(id) else {
                    return Ok(false);
                };
                instance.class_fn_id = class;
            }
            ScriptValue::ObjectRef(id) => {
                if self.is_data_prototype(proto) {
                    if self.data_prototype_chain_contains(proto, target) || proto == target {
                        return Ok(false);
                    }
                    self.alloc_heap(16)?;
                    self.object_prototypes.insert(*id, proto.clone());
                } else {
                    self.object_prototypes.remove(id);
                }
                let class = proto_class.unwrap_or(self.host_fns.object);
                self.set_plain_property(
                    *id,
                    "__lumen_proto_fn_id",
                    ScriptValue::Number(class as f64),
                )?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// The function whose prototype object is the `[[Prototype]]` of a script object: its
    /// class for an instance, or the prototype it was created with (`Object.create`,
    /// `Object.setPrototypeOf`). A function's prototype object answers with its parent.
    fn object_class(&self, obj: &ScriptValue) -> Option<usize> {
        let pairs = self.object_properties(obj)?;
        if let Some(proto) = host_usize_field(pairs, "__lumen_proto_fn_id") {
            return Some(proto);
        }
        if matches!(obj, ScriptValue::Object(_)) && host_object_tag(pairs) == Some("fn_prototype") {
            let owner = host_usize_field(pairs, "__lumen_fn_id")?;
            return self.prototype_parent(owner);
        }
        host_usize_field(pairs, "__lumen_instance_id")
            .and_then(|id| self.instances.get(id))
            .map(|inst| inst.class_fn_id)
    }

    /// The function whose prototype object is the parent of `id`'s prototype object.
    fn prototype_parent(&self, id: usize) -> Option<usize> {
        if id == self.host_fns.object {
            return None;
        }
        self.fn_prototype_parents
            .get(&id)
            .copied()
            .or_else(|| self.function_parent(id))
            .filter(|&parent| parent != id)
    }

    /// Whether `fid.prototype` is on the prototype chain that starts at `class.prototype`.
    fn class_chain_contains(&self, class: usize, fid: usize) -> bool {
        let mut current = Some(class);
        for _ in 0..=self.limits.max_script_call_depth {
            let Some(id) = current else {
                return false;
            };
            if id == fid {
                return true;
            }
            current = self.prototype_parent(id);
        }
        false
    }

    fn function_parent(&self, id: usize) -> Option<usize> {
        self.function_parents
            .get(&id)
            .copied()
            .or_else(|| match self.functions.get(id) {
                Some(CallableFn::Class(def)) => def.super_class,
                _ => None,
            })
    }

    /// A static member of a function, own or inherited through `function_parent`.
    fn static_member(&self, id: usize, key: &str) -> Option<StaticMember> {
        let mut cur = id;
        for _ in 0..=self.limits.max_script_call_depth {
            if let Some(&(getter, _, _)) = self.function_getters.get(&cur).and_then(|g| g.get(key))
            {
                return Some(StaticMember::Getter(getter));
            }
            if let Some(value) = self.function_property(cur, key) {
                return Some(StaticMember::Value(value.clone()));
            }
            cur = self.function_parent(cur).filter(|&parent| parent != cur)?;
        }
        None
    }

    /// The static setter that a write of `key` on function `id` runs: its own or one inherited
    /// through `function_parent`, unless a data property or getter comes first.
    fn static_setter(&self, id: usize, key: &str) -> Option<usize> {
        let mut cur = id;
        for _ in 0..=self.limits.max_script_call_depth {
            if let Some(&setter) = self.function_setters.get(&cur).and_then(|s| s.get(key)) {
                return Some(setter);
            }
            let has_getter = self
                .function_getters
                .get(&cur)
                .is_some_and(|getters| getters.contains_key(key));
            if has_getter || self.function_property(cur, key).is_some() {
                return None;
            }
            cur = self.function_parent(cur).filter(|&parent| parent != cur)?;
        }
        None
    }

    /// Whether function `id` has `key` as an own property: a data property, a static accessor
    /// (`Object.defineProperty(F, "x", { get })`) or one of `prototype`, `length` and `name`.
    fn function_has_own(&self, id: usize, key: &str) -> bool {
        matches!(key, "prototype" | "length" | "name")
            || self.function_property(id, key).is_some()
            || self
                .function_getters
                .get(&id)
                .is_some_and(|getters| getters.contains_key(key))
    }

    /// The `name` of a function: host functions and classes by their name, script functions
    /// by the name they were declared or defined with.
    fn function_name(&self, id: usize) -> String {
        if let Some(name) = self.host_fn_names.get(&id) {
            return (*name).to_string();
        }
        match self.functions.get(id) {
            Some(CallableFn::Class(def)) => def.name.clone(),
            Some(CallableFn::Bound { target, .. }) => {
                format!("bound {}", self.function_name(*target))
            }
            _ => self
                .user_fn_names
                .get(&id)
                .map_or_else(String::new, ToString::to_string),
        }
    }

    fn function_property(&self, id: usize, key: &str) -> Option<&ScriptValue> {
        self.function_properties
            .get(&id)
            .and_then(|pairs| pairs.iter().find(|(name, _)| name == key))
            .map(|(_, value)| value)
    }

    fn set_function_property(
        &mut self,
        id: usize,
        key: &str,
        value: ScriptValue,
    ) -> Result<(), LumenError> {
        if key == "prototype" {
            if let ScriptValue::ObjectRef(obj_id) = value {
                let parent_fn_id = self
                    .plain_objects
                    .get(obj_id)
                    .and_then(|pairs| host_usize_field(pairs, "__lumen_proto_fn_id"));
                self.fn_prototype_aliases.remove(&id);
                if let Some(parent_id) = parent_fn_id {
                    if parent_id != id {
                        self.fn_prototype_parents.insert(id, parent_id);
                    }
                } else {
                    self.fn_prototype_parents.remove(&id);
                }
                self.fn_prototypes.remove(&id);
                self.fn_prototype_objects.insert(id, obj_id);
                return Ok(());
            }
            self.fn_prototype_objects.remove(&id);
            let extracted = self.object_properties(&value).map(|pairs| {
                let parent_fn_id = host_usize_field(pairs, "__lumen_proto_fn_id").or_else(|| {
                    if matches!(value, ScriptValue::Object(_))
                        && host_object_tag(pairs) == Some("fn_prototype")
                    {
                        host_usize_field(pairs, "__lumen_fn_id")
                    } else if matches!(value, ScriptValue::Object(_))
                        && host_object_tag(pairs) == Some("instance")
                    {
                        host_usize_field(pairs, "__lumen_instance_id")
                            .and_then(|inst_id| self.instances.get(inst_id))
                            .map(|inst| inst.class_fn_id)
                    } else {
                        None
                    }
                });
                let properties = if matches!(value, ScriptValue::Object(_))
                    && host_object_tag(pairs) == Some("fn_prototype")
                {
                    host_usize_field(pairs, "__lumen_fn_id")
                        .and_then(|source| self.fn_prototypes.get(&source))
                        .cloned()
                        .unwrap_or_default()
                } else {
                    pairs
                        .iter()
                        .filter(|(k, _)| k != "__lumen_proto_fn_id")
                        .cloned()
                        .collect()
                };
                (parent_fn_id, properties)
            });
            let shared = match &value {
                ScriptValue::Object(pairs)
                    if pairs.len() == 2 && host_object_tag(pairs) == Some("fn_prototype") =>
                {
                    host_usize_field(pairs, "__lumen_fn_id")
                        .map(|source| self.prototype_owner(source))
                        .filter(|&source| source != id && self.host_fn_names.contains_key(&source))
                }
                _ => None,
            };
            if let Some(source) = shared {
                self.fn_prototype_aliases.insert(id, source);
                return Ok(());
            }
            self.fn_prototype_aliases.remove(&id);
            if let Some((parent_fn_id, properties)) = extracted {
                if let Some(parent_id) = parent_fn_id {
                    if parent_id != id {
                        self.fn_prototype_parents.insert(id, parent_id);
                    }
                } else {
                    self.fn_prototype_parents.remove(&id);
                }
                self.alloc_heap(properties.len().saturating_mul(24))?;
                self.fn_prototypes.insert(id, properties);
            }
            return Ok(());
        }
        self.alloc_heap(
            key.len()
                .saturating_add(estimate_value_bytes(&value))
                .saturating_add(24),
        )?;
        let entries = self.function_properties.entry(id).or_default();
        if let Some((_, slot)) = entries.iter_mut().find(|(name, _)| name == key) {
            *slot = value;
        } else {
            entries.push((key.to_owned(), value));
        }
        Ok(())
    }

    /// The function whose prototype object `fn_id.prototype` is: itself, or the function
    /// whose prototype was assigned to it.
    pub(crate) fn prototype_owner(&self, fn_id: usize) -> usize {
        let mut owner = fn_id;
        for _ in 0..8 {
            match self.fn_prototype_aliases.get(&owner) {
                Some(&next) if next != owner => owner = next,
                _ => break,
            }
        }
        owner
    }

    pub(crate) fn fn_prototype_value(&self, fn_id: usize) -> ScriptValue {
        let owner = self.prototype_owner(fn_id);
        if let Some(&obj_id) = self.fn_prototype_objects.get(&owner) {
            ScriptValue::ObjectRef(obj_id)
        } else {
            make_fn_prototype_object(owner)
        }
    }

    pub(crate) fn fn_prototype_raw_property(
        &self,
        fn_id: usize,
        prop: &str,
    ) -> Option<ScriptValue> {
        let mut cur = self.prototype_owner(fn_id);
        for _ in 0..=self.limits.max_script_call_depth {
            if let Some(&obj_id) = self.fn_prototype_objects.get(&cur) {
                if let Some(val) = self.plain_objects.get(obj_id).and_then(|entries| {
                    entries
                        .iter()
                        .find(|(k, _)| k == prop)
                        .map(|(_, v)| v.clone())
                }) {
                    return Some(val);
                }
            }
            if let Some(val) = self.fn_prototypes.get(&cur).and_then(|entries| {
                entries
                    .iter()
                    .find(|(k, _)| k == prop)
                    .map(|(_, v)| v.clone())
            }) {
                return Some(val);
            }
            let Some(&parent) = self.fn_prototype_parents.get(&cur) else {
                break;
            };
            if parent == cur {
                break;
            }
            cur = parent;
        }
        None
    }

    pub(crate) fn node_has_own_property(&self, node_id: NodeId, key: &str) -> bool {
        self.node_properties
            .get(&node_id)
            .is_some_and(|pairs| pairs.iter().any(|(name, _)| name == key))
    }

    fn node_script_property(
        &self,
        doc: &Document,
        node_id: NodeId,
        prop: &str,
    ) -> Option<ScriptValue> {
        doc.node(node_id)?;
        if let Some(value) = self
            .node_properties
            .get(&node_id)
            .and_then(|pairs| pairs.iter().find(|(key, _)| key == prop))
            .map(|(_, value)| value.clone())
        {
            return Some(value);
        }
        if prop == "__proto__" {
            return Some(self.fn_prototype_value(self.node_class(doc, node_id)));
        }
        if let Some(&class) = self.node_prototypes.get(&node_id) {
            if prop == "constructor" {
                return Some(ScriptValue::Function(class));
            }
            if let Some(id) = self.find_class_method(class, prop) {
                return Some(ScriptValue::Function(id));
            }
            if let Some(value) = self.fn_prototype_raw_property(class, prop) {
                return Some(value);
            }
        }
        if let Some(state) = self.upgraded.get(&node_id) {
            if prop == "constructor" {
                return Some(ScriptValue::Function(state.class));
            }
            if let Some(id) = self.find_class_method(state.class, prop) {
                return Some(ScriptValue::Function(id));
            }
            if let Some(value) = self.fn_prototype_raw_property(state.class, prop) {
                return Some(value);
            }
        }
        let prototype = if doc.is_shadow_root(node_id) {
            Some(self.shadow_root_interface)
        } else if self.document_fragments.contains(&node_id) {
            Some(self.host_fns.document_fragment)
        } else {
            match &doc.node(node_id)?.kind {
                NodeKind::Element(_) | NodeKind::Text(_) | NodeKind::Comment(_) => {
                    Some(self.node_class(doc, node_id))
                }
                _ => None,
            }
        };
        // Nodes end their chain at `EventTarget.prototype` (where polyfills such as ShadyDOM
        // install their event methods) and then `Object.prototype`.
        prototype
            .and_then(|id| self.fn_prototype_raw_property(id, prop))
            .or_else(|| self.fn_prototype_raw_property(self.host_fns.node, prop))
            .or_else(|| self.fn_prototype_raw_property(self.host_fns.object, prop))
            .or_else(|| {
                (prop == "constructor")
                    .then(|| ScriptValue::Function(self.node_class(doc, node_id)))
            })
    }

    pub(crate) fn document_script_property(&self, prop: &str) -> Option<ScriptValue> {
        self.fn_prototype_raw_property(self.host_fns.document, prop)
            .or_else(|| self.fn_prototype_raw_property(self.host_fns.node, prop))
    }

    /// Sets how many bytes of native stack script calls may use. Call it before running
    /// scripts on a thread whose stack is larger than the default budget allows for (leave a
    /// margin for the embedder's own frames); calls stop with a call depth error before that.
    pub fn set_stack_budget(&mut self, bytes: usize) {
        self.stack_budget = bytes;
    }

    /// Restores the default stack budget, for a thread of ordinary size.
    pub fn reset_stack_budget(&mut self) {
        self.stack_budget = stack_guard::DEFAULT_STACK_BUDGET;
    }

    /// Checks a call at depth `next_depth` against the call depth limit and the stack budget.
    fn check_call_depth(&mut self, next_depth: usize) -> Result<(), EvalAbort> {
        let message = match check_limit(
            LimitKind::ScriptCallDepth,
            next_depth,
            self.limits.max_script_call_depth,
        ) {
            Err(violation) => violation.to_string(),
            Ok(()) => {
                let used = self.stack_guard.used(next_depth);
                if used <= self.stack_budget {
                    return Ok(());
                }
                format!(
                    "resource limit SCRIPT_CALL_DEPTH exceeded: {next_depth} nested calls use \
                     {} KiB of native stack, more than the {} KiB this thread allows",
                    used / 1024,
                    self.stack_budget / 1024
                )
            }
        };
        Err(EvalAbort::Lumen(record(
            ErrorTier::Medium,
            Subsystem::Script,
            LimitKind::ScriptCallDepth.as_str(),
            format!("{message} {}", self.describe_origin()),
        )))
    }

    /// Whether `node` is the content of a `<template>` or lies inside one.
    pub(crate) fn in_template_content(&self, doc: &Document, node: NodeId) -> bool {
        if self.template_content_roots.is_empty() {
            return false;
        }
        let mut current = Some(node);
        for _ in 0..=usize::from(u16::MAX) {
            let Some(id) = current else {
                return false;
            };
            if self.template_content_roots.contains(&id) {
                return true;
            }
            current = doc.node(id).and_then(|n| n.parent);
        }
        false
    }

    pub(crate) fn is_fragment(&self, id: NodeId) -> bool {
        self.document_fragments.contains(&id)
    }

    pub(crate) fn register_document_fragment(&mut self, node_id: NodeId) -> Result<(), LumenError> {
        self.alloc_heap(16)?;
        self.document_fragments.insert(node_id);
        Ok(())
    }

    pub(crate) fn set_node_script_property(
        &mut self,
        node_id: NodeId,
        name: &str,
        value: ScriptValue,
    ) -> Result<(), LumenError> {
        self.alloc_heap(
            name.len()
                .saturating_add(estimate_value_bytes(&value))
                .saturating_add(24),
        )?;
        let properties = self.node_properties.entry(node_id).or_default();
        if let Some((_, slot)) = properties.iter_mut().find(|(key, _)| key == name) {
            *slot = value;
        } else {
            properties.push((name.to_owned(), value));
        }
        Ok(())
    }

    /// Whether `prototype` of function `fn_id` has `key` as its own property: one the page
    /// stored there, `constructor`, or a native method of a DOM interface (so feature checks
    /// like `Element.prototype.hasOwnProperty("matches")` see the built-in method).
    fn prototype_has_own(&self, fn_id: usize, key: &str) -> bool {
        if key == "constructor"
            || self
                .fn_prototypes
                .get(&fn_id)
                .is_some_and(|props| props.iter().any(|(name, _)| name == key))
            || self
                .fn_prototype_objects
                .get(&fn_id)
                .is_some_and(|&obj_id| {
                    self.plain_objects
                        .get(obj_id)
                        .is_some_and(|props| props.iter().any(|(name, _)| name == key))
                })
        {
            return true;
        }
        if !matches!(self.functions.get(fn_id), Some(CallableFn::Host(_))) {
            return false;
        }
        let method = if fn_id == self.host_fns.event_target {
            match key {
                "addEventListener" | "removeEventListener" | "dispatchEvent" => {
                    self.native_element_method(key)
                }
                _ => None,
            }
        } else {
            Some(self.fn_prototype_property(fn_id, key))
        };
        matches!(method, Some(ScriptValue::Function(id))
            if matches!(self.functions.get(id), Some(CallableFn::Host(_))))
    }

    pub(crate) fn fn_prototype_property(&self, fn_id: usize, prop: &str) -> ScriptValue {
        if let Some(val) = self.fn_prototype_raw_property(fn_id, prop) {
            return val;
        }
        if prop == "constructor" {
            return ScriptValue::Function(fn_id);
        }
        // Methods declared in a class body (`C.prototype.m`, also read to be copied or wrapped).
        if matches!(self.functions.get(fn_id), Some(CallableFn::Class(_))) {
            if let Some(method) = self.find_class_method(fn_id, prop) {
                return ScriptValue::Function(method);
            }
        }
        if fn_id == self.host_fns.array {
            if let Some(native) = self.native_array_method(prop) {
                return native;
            }
        }
        if fn_id == self.host_fns.string {
            if let Some(native) = self
                .string_methods
                .get(prop)
                .copied()
                .map(ScriptValue::Function)
            {
                return native;
            }
        }
        if fn_id == self.host_fns.date {
            if let Some(id) = self.date_getters.get(prop) {
                return ScriptValue::Function(*id);
            }
        }
        if (fn_id == self.host_fns.promise && matches!(prop, "then" | "catch" | "finally"))
            || (fn_id == self.host_fns.number
                && matches!(
                    prop,
                    "toFixed"
                        | "toPrecision"
                        | "toExponential"
                        | "toLocaleString"
                        | "toString"
                        | "valueOf"
                ))
        {
            if let Some(&id) = self.this_methods.get(prop) {
                return ScriptValue::Function(id);
            }
        }
        if fn_id == self.host_fns.map || fn_id == self.host_fns.set {
            if let Some(native) = self.collection_method(prop, fn_id == self.host_fns.set) {
                return native;
            }
        }
        if fn_id == self.host_fns.regexp {
            if let Some(native) = self
                .regexp_methods
                .get(prop)
                .copied()
                .map(ScriptValue::Function)
            {
                return native;
            }
        }
        if fn_id == self.host_fns.event_target
            && matches!(
                prop,
                "addEventListener" | "removeEventListener" | "dispatchEvent"
            )
        {
            if let Some(native) = self.native_element_method(prop) {
                return native;
            }
        }
        if fn_id == self.host_fns.function {
            if let Some(native) = self
                .function_methods
                .get(prop)
                .copied()
                .map(ScriptValue::Function)
            {
                return native;
            }
        }
        if [
            self.host_fns.node,
            self.host_fns.element,
            self.host_fns.html_element,
            self.host_fns.document,
            self.host_fns.document_fragment,
            self.host_fns.character_data,
        ]
        .contains(&fn_id)
            || self.node_interfaces.contains(&fn_id)
        {
            if let Some(native) = self.interface_native_method(fn_id, prop) {
                return native;
            }
            // Only element interfaces have every listed method on their prototype.
            if fn_id == self.host_fns.element {
                self.note_unsupported_prototype_member("Element", prop);
            } else if fn_id == self.host_fns.html_element {
                self.note_unsupported_prototype_member("HTMLElement", prop);
            }
        }
        match prop {
            "toString" => ScriptValue::Function(self.host_fns.obj_to_string),
            _ => self.object_prototype_member(prop),
        }
    }

    pub(crate) fn set_fn_prototype_property(
        &mut self,
        fn_id: usize,
        prop: String,
        val: ScriptValue,
    ) -> Result<(), LumenError> {
        self.alloc_heap(prop.len().saturating_add(estimate_value_bytes(&val)))?;
        let fn_id = self.prototype_owner(fn_id);
        if let Some(&obj_id) = self.fn_prototype_objects.get(&fn_id) {
            if let Some(entries) = self.plain_objects.get_mut(obj_id) {
                let replaced = if let Some((_, slot)) = entries.iter_mut().find(|(k, _)| k == &prop)
                {
                    Some(std::mem::replace(slot, val))
                } else {
                    entries.push((prop.clone(), val));
                    None
                };
                if let Some(old) = replaced {
                    self.release_heap(prop.len().saturating_add(estimate_value_bytes(&old)));
                }
                return Ok(());
            }
        }
        let entries = self.fn_prototypes.entry(fn_id).or_default();
        let replaced = if let Some((_, slot)) = entries.iter_mut().find(|(k, _)| k == &prop) {
            Some(std::mem::replace(slot, val))
        } else {
            entries.push((prop.clone(), val));
            None
        };
        if let Some(old) = replaced {
            self.release_heap(prop.len().saturating_add(estimate_value_bytes(&old)));
        }
        Ok(())
    }

    pub(crate) fn set_instance_field(
        &mut self,
        inst_id: usize,
        prop: String,
        val: ScriptValue,
    ) -> Result<(), LumenError> {
        self.alloc_heap(prop.len().saturating_add(estimate_value_bytes(&val)))?;
        let mut replaced = None;
        if let Some(inst) = self.instances.get_mut(inst_id) {
            if let Some((_, slot)) = inst.fields.iter_mut().find(|(k, _)| k == &prop) {
                replaced = Some(std::mem::replace(slot, val));
            } else {
                inst.fields.push((prop.clone(), val));
            }
        }
        if let Some(old) = replaced {
            self.release_heap(prop.len().saturating_add(estimate_value_bytes(&old)));
        }
        Ok(())
    }

    fn find_class_method(&self, mut class_fn_id: usize, method: &str) -> Option<usize> {
        for _ in 0..=self.limits.max_script_call_depth {
            // What scripts assigned on a prototype replaces the method its class body declared.
            if let Some(ScriptValue::Function(fid)) =
                self.fn_prototype_raw_property(class_fn_id, method)
            {
                return Some(fid);
            }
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

    pub(crate) fn iterator_new(&mut self, items: Vec<ScriptValue>) -> usize {
        self.iterators.push((items, 0));
        self.iterators.len() - 1
    }

    pub(crate) fn iterator_next(&mut self, iter_id: usize) -> Result<ScriptValue, LumenError> {
        let next_item = self.iterators.get_mut(iter_id).and_then(|(items, pos)| {
            let item = items.get(*pos).cloned()?;
            *pos += 1;
            Some(item)
        });
        match next_item {
            Some(v) => self.alloc_plain_object(vec![
                ("value".to_string(), v),
                ("done".to_string(), ScriptValue::Bool(false)),
            ]),
            None => self.alloc_plain_object(vec![
                ("value".to_string(), ScriptValue::Undefined),
                ("done".to_string(), ScriptValue::Bool(true)),
            ]),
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
                    .map(|(k, v)| ScriptValue::Array(JsArray::from(vec![k.clone(), v.clone()])))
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
        ev.expandos.push((prop.to_string(), value));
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
            let dropped = std::mem::take(&mut obs.records).len();
            self.release_mutation_records(dropped);
        }
    }

    pub(crate) fn take_mutation_records(&mut self, obs_id: usize) -> Vec<QueuedMutationRecord> {
        let records = self
            .mutation_observers
            .get_mut(obs_id)
            .map_or_else(Vec::new, |obs| std::mem::take(&mut obs.records));
        self.release_mutation_records(records.len());
        records
    }

    /// Returns the heap charged for `count` queued records once they leave the queue.
    fn release_mutation_records(&mut self, count: usize) {
        self.release_heap(count.saturating_mul(MUTATION_RECORD_HEAP_BYTES));
    }

    pub(crate) fn record_mutation(
        &mut self,
        doc: &Document,
        target: NodeId,
        kind: MutationKind,
    ) -> Result<(), LumenError> {
        if let MutationKind::ChildList { added_nodes, .. } = &kind {
            self.note_inserted_scripts(doc, added_nodes);
        }
        if !self.custom_elements.is_empty() {
            match &kind {
                MutationKind::ChildList {
                    added_nodes,
                    removed_nodes,
                } => {
                    self.pending_elements.extend(
                        removed_nodes
                            .iter()
                            .chain(added_nodes)
                            .map(|node| (*node, false)),
                    );
                }
                MutationKind::Attributes { attribute_name } => {
                    self.queue_attribute_reaction(doc, target, attribute_name);
                }
                _ => {}
            }
        }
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
                    format!(
                        "{violation}: too many DOM changes queued for MutationObserver callbacks before the end of the task {}",
                        self.describe_origin()
                    ),
                ));
            }
            total_queued = total_queued.saturating_add(1);
            self.alloc_heap(MUTATION_RECORD_HEAP_BYTES)?;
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
                self.release_mutation_records(records.len());
                let fn_id = self.mutation_observers[obs_idx].callback_fn_id;
                let js_records: Vec<ScriptValue> = records
                    .into_iter()
                    .map(build_mutation_record_object)
                    .collect();
                // The records array is a temporary argument: the callback is charged again
                // for whatever it stores, so its own charge ends with the call.
                let array_bytes = array_heap_bytes(&js_records);
                self.alloc_heap(array_bytes)?;
                let observer_obj = make_mutation_observer_object(obs_idx);
                let delivered = self
                    .call_user_fn(
                        doc,
                        fn_id,
                        vec![ScriptValue::Array(JsArray::from(js_records)), observer_obj],
                        fuel,
                        0,
                        event_state.as_deref_mut(),
                    )
                    .map(|_| ())
                    .map_err(|abort| abort_to_lumen_error(self, abort));
                self.release_heap(array_bytes);
                delivered?;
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
            handled: false,
            reported_unhandled: false,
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
    fn promise_for_value(&mut self, item: ScriptValue) -> Result<usize, LumenError> {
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
    fn promise_combinator(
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
    fn combinator_slot(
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
    fn resolve_promise_with(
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
        self.computed_styles.invalidate();
    }

    pub(crate) fn register_listener(&mut self, node_id: NodeId, event_type: String, fn_id: usize) {
        self.register_listener_with(node_id, event_type, fn_id, false);
    }

    /// Adds a listener unless the same one is already registered (DOM Standard).
    pub(crate) fn register_listener_with(
        &mut self,
        node_id: NodeId,
        event_type: String,
        fn_id: usize,
        once: bool,
    ) {
        if self
            .listeners
            .iter()
            .any(|l| l.node_id == node_id && l.event_type == event_type && l.fn_id == fn_id)
        {
            return;
        }
        self.listeners.push(RegisteredListener {
            node_id,
            event_type,
            fn_id,
            once,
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
    fn is_listener_binding(&self, fn_id: usize, listener: &ScriptValue) -> bool {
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
    ) {
        let matches = |ctx: &Self, l: &RegisteredListener| {
            l.node_id == node_id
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
    /// are removed before they run.
    fn take_listeners(&mut self, node_id: NodeId, event_type: &str) -> Vec<usize> {
        let fns = self
            .listeners
            .iter()
            .filter(|l| l.node_id == node_id && l.event_type == event_type)
            .map(|l| l.fn_id)
            .collect();
        self.listeners
            .retain(|l| !(l.once && l.node_id == node_id && l.event_type == event_type));
        fns
    }

    pub(crate) fn push_console_log(&mut self, line: String) -> Result<(), LumenError> {
        self.alloc_heap(line.len().saturating_add(16))?;
        self.console_logs.push(line);
        Ok(())
    }

    pub(crate) fn charge_array_bytes(&mut self, items: &[ScriptValue]) -> Result<(), LumenError> {
        self.alloc_heap(array_heap_bytes(items))
    }

    /// Returns the stored properties of an object value from this context.
    #[must_use]
    pub fn object_properties<'a>(
        &'a self,
        value: &'a ScriptValue,
    ) -> Option<&'a [(String, ScriptValue)]> {
        match value {
            ScriptValue::Object(pairs) => Some(pairs),
            ScriptValue::ObjectRef(id) => self.plain_objects.get(*id).map(Vec::as_slice),
            _ => None,
        }
    }

    pub(crate) fn alloc_plain_object(
        &mut self,
        properties: ObjectProperties,
    ) -> Result<ScriptValue, LumenError> {
        let bytes = properties
            .iter()
            .map(|(key, value)| {
                key.len()
                    .saturating_add(estimate_value_bytes(value))
                    .saturating_add(24)
            })
            .fold(24usize, usize::saturating_add);
        self.alloc_heap(bytes.saturating_sub(24))?;
        self.store_charged_object(properties)
    }

    pub(crate) fn store_charged_object(
        &mut self,
        properties: ObjectProperties,
    ) -> Result<ScriptValue, LumenError> {
        self.alloc_heap(24)?;
        let id = self.plain_objects.len();
        self.plain_objects.push(properties);
        Ok(ScriptValue::ObjectRef(id))
    }

    fn set_plain_property(
        &mut self,
        id: usize,
        key: &str,
        value: ScriptValue,
    ) -> Result<(), LumenError> {
        self.alloc_heap(
            key.len()
                .saturating_add(estimate_value_bytes(&value))
                .saturating_add(24),
        )?;
        let mut replaced = None;
        if let Some(properties) = self.plain_objects.get_mut(id) {
            if let Some((_, current)) = properties.iter_mut().find(|(name, _)| name == key) {
                replaced = Some(std::mem::replace(current, value));
            } else {
                properties.push((key.to_owned(), value));
            }
        }
        if let Some(old) = replaced {
            self.release_heap(
                key.len()
                    .saturating_add(estimate_value_bytes(&old))
                    .saturating_add(24),
            );
        }
        Ok(())
    }

    /// Checks that a temporary value of `bytes` fits in the remaining script heap without
    /// charging it. Temporary results (string concatenation, string methods, literals) are
    /// charged only when a script stores them, so a loop that discards them does not use up
    /// the budget, while a single value can still never exceed it.
    pub(crate) fn ensure_heap_room(&self, bytes: usize) -> Result<(), LumenError> {
        let next = self.heap_bytes_used().saturating_add(bytes);
        check_limit(
            LimitKind::ScriptHeapBytes,
            next,
            self.limits.max_script_heap_bytes,
        )
        .map_err(|violation| {
            record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                format!("{violation} {}", self.describe_origin()),
            )
        })
    }

    /// Returns `bytes` previously charged with [`Self::alloc_heap`] whose storage was replaced.
    pub(crate) fn release_heap(&mut self, bytes: usize) {
        self.heap_bytes_used = self.heap_bytes_used.saturating_sub(bytes);
    }

    pub(crate) fn alloc_heap(&mut self, bytes: usize) -> Result<(), LumenError> {
        let released = self
            .heap_released
            .swap(0, std::sync::atomic::Ordering::Relaxed);
        self.release_heap(released);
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
                format!("{violation} {}", self.describe_origin()),
            ));
        }
        self.heap_bytes_used = next;
        Ok(())
    }

    /// Evaluates an ES module from `source` with optional `url`, returning its namespace object.
    pub fn eval_module(
        &mut self,
        doc: &mut Document,
        source: &str,
        url: Option<&str>,
    ) -> Result<ScriptValue, LumenError> {
        // A module's URL is absolute: `src` attributes arrive as written (`/app.js`).
        let module_url = match url {
            Some(u) if u.contains("://") || u.starts_with("data:") => u.to_string(),
            Some(u) => resolve_relative_http_url(&self.location_href, u.trim())
                .unwrap_or_else(|| u.to_string()),
            None => self.location_href.clone(),
        };
        self.enter_script_task(doc);
        let mut res = self.eval_module_inner(doc, source, &module_url);
        if let Err(ref mut err) = res {
            enrich_error_line_col(&mut err.message, source);
        }
        self.leave_script_task();
        res
    }

    fn eval_module_inner(
        &mut self,
        doc: &mut Document,
        source: &str,
        module_url: &str,
    ) -> Result<ScriptValue, LumenError> {
        if let Some(cached) = self.modules.get(module_url).cloned() {
            return Ok(cached);
        }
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

        let ns_val = self.alloc_plain_object(Vec::new())?;
        let ScriptValue::ObjectRef(ns_id) = ns_val else {
            return Ok(ScriptValue::Undefined);
        };
        self.modules.insert(module_url.to_string(), ns_val.clone());

        let prev_script_name = self.current_script;
        self.current_script = u32::try_from(self.script_names.len()).unwrap_or(u32::MAX);
        self.script_names.push(module_url.to_string());
        let prev_url = self.current_script_url.replace(module_url.to_string());
        let prev_origins = std::mem::take(&mut self.active_origins);
        self.module_exports_stack.push(ns_id);
        self.scopes.push(Scope::new(HashMap::new()));

        let result = (|| -> Result<ScriptValue, LumenError> {
            let tokens = tokenize(source, &self.limits)?;
            let program = parse_program(&tokens, &self.limits)?;
            let mut fuel = BudgetCounter::new(LimitKind::ScriptSteps, self.limits.max_script_steps);
            let mut micro_budget =
                BudgetCounter::new(LimitKind::Microtasks, self.limits.max_microtasks);
            crate::ast::visit_var_names(&program.statements, |name| {
                self.declare_undefined_for_kind(name, true)
            });
            self.hoist_fn_decls(&program.statements)?;
            for stmt in &program.statements {
                if matches!(stmt, Stmt::FnDecl { .. }) {
                    continue;
                }
                let (cf, _) = self.exec_stmt(doc, stmt, &mut fuel, 0, None, false)?;
                match cf {
                    ControlFlow::None => {}
                    ControlFlow::Throw(err_val) => {
                        return Err(uncaught_throw_error(self, &err_val));
                    }
                    ControlFlow::Return(_) | ControlFlow::Break(_) | ControlFlow::Continue(_) => {
                        break
                    }
                }
            }
            // Microtasks run only once the outermost module graph has finished evaluating, so
            // a task never sees the half-initialised namespace of a module still in progress.
            if self.module_exports_stack.len() == 1 {
                let _ =
                    self.drain_microtasks_and_observers(doc, &mut fuel, &mut micro_budget, None)?;
            }
            Ok(ns_val)
        })();

        self.scopes.pop();
        self.module_exports_stack.pop();
        self.active_origins = prev_origins;
        self.current_script_url = prev_url;
        self.current_script = prev_script_name;
        if result.is_err() {
            self.modules.remove(module_url);
        }
        result
    }

    fn active_module_base_url(&self) -> &str {
        if let Some(url) = self.current_script_url.as_deref() {
            return url;
        }
        if let Some(origin) = self.active_origins.last() {
            if let Some(name) = self.script_names.get(origin.script as usize) {
                if name.starts_with("http://") || name.starts_with("https://") {
                    return name.as_str();
                }
            }
        }
        &self.location_href
    }

    /// `Function(p1, ..., body)`: compiles a function whose scope is the global one.
    fn construct_function_from_source(
        &mut self,
        doc: &mut Document,
        args: &[ScriptValue],
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<ScriptValue, EvalAbort> {
        let (body, params) = match args.split_last() {
            Some((body, params)) => (body.to_js_string(), params),
            None => (String::new(), &[][..]),
        };
        let params: Vec<String> = params.iter().map(ScriptValue::to_js_string).collect();
        let source = format!(
            "(function anonymous({}\n) {{\n{body}\n}})",
            params.join(",")
        );
        self.run_in_global_scope(doc, &source, "Function constructor", fuel, depth)
    }

    /// Global (indirect) `eval(source)`: runs `source` as a script in the global scope and
    /// returns its completion value. A non-string argument is returned as is.
    fn indirect_eval(
        &mut self,
        doc: &mut Document,
        source: Option<&ScriptValue>,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<ScriptValue, EvalAbort> {
        let Some(ScriptValue::String(source)) = source else {
            return Ok(source.cloned().unwrap_or(ScriptValue::Undefined));
        };
        let source = source.clone();
        self.run_in_global_scope(doc, &source, "eval code", fuel, depth)
    }

    fn run_in_global_scope(
        &mut self,
        doc: &mut Document,
        source: &str,
        what: &str,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<ScriptValue, EvalAbort> {
        let next_bytes = self.total_script_bytes.saturating_add(source.len());
        if let Err(violation) = check_limit(
            LimitKind::ScriptBytes,
            next_bytes,
            self.limits.max_script_bytes,
        ) {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            )));
        }
        self.total_script_bytes = next_bytes;
        let program = tokenize(source, &self.limits)
            .and_then(|tokens| parse_program(&tokens, &self.limits))
            .map_err(|mut err| {
                enrich_error_line_col(&mut err.message, source);
                err.message = format!("{} (in {what} {})", err.message, self.describe_origin());
                EvalAbort::Lumen(err)
            })?;
        let script = u32::try_from(self.script_names.len()).unwrap_or(u32::MAX);
        self.script_names
            .push(format!("{what} #{}", self.script_names.len() + 1));
        // Only the global scope is visible to the code, as for indirect eval.
        let global_only = self.scopes.first().cloned().into_iter().collect();
        let saved_scopes = std::mem::replace(&mut self.scopes, global_only);
        let saved_script = std::mem::replace(&mut self.current_script, script);
        let saved_origins = std::mem::take(&mut self.active_origins);
        let result = (|| -> Result<ScriptValue, EvalAbort> {
            crate::ast::visit_var_names(&program.statements, |name| {
                self.declare_undefined_for_kind(name, true)
            });
            self.hoist_fn_decls(&program.statements)?;
            let mut last = ScriptValue::Undefined;
            for stmt in &program.statements {
                if matches!(stmt, Stmt::FnDecl { .. }) {
                    continue;
                }
                let (cf, val) = self.exec_stmt(doc, stmt, fuel, depth, None, false)?;
                last = val;
                match cf {
                    ControlFlow::None => {}
                    ControlFlow::Throw(err_val) => return Err(EvalAbort::JsThrow(err_val)),
                    _ => break,
                }
            }
            Ok(last)
        })();
        self.scopes = saved_scopes;
        self.current_script = saved_script;
        self.active_origins = saved_origins;
        result
    }

    /// The `timeRemaining` function of `requestIdleCallback` deadlines.
    fn idle_time_remaining_fn(&mut self) -> ScriptValue {
        if let Some(id) = self.idle_time_remaining {
            return ScriptValue::Function(id);
        }
        let id = self.functions.len();
        self.functions
            .push(CallableFn::Host(HostBuiltin::GlobalFn("idleTimeRemaining")));
        self.idle_time_remaining = Some(id);
        ScriptValue::Function(id)
    }

    /// `structuredClone(value)`: a deep copy of plain data (objects, arrays, primitives,
    /// dates, maps and sets keep their identity semantics); functions and DOM nodes cannot be
    /// cloned, as in browsers.
    fn structured_clone(
        &mut self,
        value: &ScriptValue,
        depth: usize,
    ) -> Result<ScriptValue, EvalAbort> {
        if depth > 256 {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_DATA_CLONE_ERROR",
                format!(
                    "structuredClone: value nested too deeply {}",
                    self.describe_origin()
                ),
            )));
        }
        let uncloneable = |ctx: &Self, what: &str| {
            EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_DATA_CLONE_ERROR",
                format!(
                    "DataCloneError: {what} could not be cloned {}",
                    ctx.describe_origin()
                ),
            ))
        };
        match value {
            ScriptValue::Function(_) => Err(uncloneable(self, "a function")),
            ScriptValue::Element(_) => Err(uncloneable(self, "a DOM node")),
            ScriptValue::Array(items) => {
                let snapshot = items.snapshot();
                let mut out = Vec::with_capacity(snapshot.len());
                for item in &snapshot {
                    out.push(if item.is_array_hole() {
                        item.clone()
                    } else {
                        self.structured_clone(item, depth + 1)?
                    });
                }
                self.charge_array_bytes(&out)?;
                Ok(ScriptValue::Array(JsArray::from(out)))
            }
            ScriptValue::ObjectRef(id) => {
                let entries: Vec<(String, ScriptValue)> = self
                    .plain_objects
                    .get(*id)
                    .map(|pairs| {
                        pairs
                            .iter()
                            .filter(|(k, _)| !crate::object::is_hidden_key(k))
                            .filter(|(k, _)| self.is_enumerable_own(value, k))
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default();
                let mut out = Vec::with_capacity(entries.len());
                for (k, v) in entries {
                    if accessors::accessor_parts(&v).is_some() {
                        continue;
                    }
                    out.push((k, self.structured_clone(&v, depth + 1)?));
                }
                Ok(self.alloc_plain_object(out)?)
            }
            ScriptValue::Object(pairs) => match host_object_tag(pairs) {
                None | Some("date") => Ok(value.clone()),
                Some(tag) => Err(uncloneable(self, &format!("a host object ({tag})"))),
            },
            _ => Ok(value.clone()),
        }
    }

    fn mark_non_enumerable(&mut self, id: usize, key: &str) {
        self.non_enumerable
            .entry(id)
            .or_default()
            .insert(key.to_string());
    }

    fn forget_non_enumerable(&mut self, id: usize, key: &str) {
        if let Some(keys) = self.non_enumerable.get_mut(&id) {
            keys.remove(key);
            if keys.is_empty() {
                self.non_enumerable.remove(&id);
            }
        }
    }

    fn is_non_enumerable(&self, id: usize, key: &str) -> bool {
        self.non_enumerable
            .get(&id)
            .is_some_and(|keys| keys.contains(key))
    }

    /// Whether own property `key` of `object` is listed by `Object.keys`, `for...in` and
    /// `JSON.stringify`: not a symbol, and not defined non-enumerable.
    pub(crate) fn is_enumerable_own(&self, object: &ScriptValue, key: &str) -> bool {
        if key.starts_with("@@") {
            return false;
        }
        match object {
            ScriptValue::ObjectRef(id) => !self.is_non_enumerable(*id, key),
            _ => true,
        }
    }

    /// Merges the import map `json` (the text of a `<script type="importmap">`) into the
    /// document's map; its relative addresses resolve against the document URL.
    pub fn add_import_map(&mut self, json: &str) -> Result<(), LumenError> {
        let base = self.location_href.clone();
        self.import_map
            .merge_json(json, &base, resolve_relative_http_url)
            .map(|_| ())
            .map_err(|err| {
                record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "IMPORT_MAP_INVALID",
                    format!("import map ignored: {}", err.0),
                )
            })
    }

    /// Resolves a module specifier through the import map, then against the importing
    /// module's URL. A bare specifier (`react`) the import map does not name is an error.
    fn resolve_module_url(&self, specifier: &str) -> Result<String, LumenError> {
        let trimmed = specifier.trim();
        let base = self.active_module_base_url();
        let lower = trimmed.to_ascii_lowercase();
        let as_url = if lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("data:")
            || lower.starts_with("blob:")
        {
            Some(trimmed.to_string())
        } else if import_map::is_url_like(trimmed) {
            resolve_relative_http_url(base, trimmed)
        } else {
            None
        };
        if !self.import_map.is_empty() {
            if let Some(mapped) = self.import_map.resolve(trimmed, as_url.as_deref(), base) {
                return Ok(mapped);
            }
        }
        if let Some(url) = as_url {
            return Ok(url);
        }
        let why = if import_map::is_url_like(trimmed) {
            format!("relative module specifier '{trimmed}' cannot resolve against '{base}'")
        } else if self.import_map.is_empty() {
            format!(
                "bare module specifier '{trimmed}' needs an import map, and the document has none"
            )
        } else {
            format!("bare module specifier '{trimmed}' is not named by the document's import map")
        };
        Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "MODULE_RESOLVE_ERROR",
            why,
        ))
    }

    fn load_module_by_specifier(
        &mut self,
        doc: &mut Document,
        specifier: &str,
    ) -> Result<ScriptValue, LumenError> {
        let resolved_url = self.resolve_module_url(specifier)?;
        if let Some(cached) = self.modules.get(&resolved_url).cloned() {
            return Ok(cached);
        }
        if let Some((status, body)) = self.fetch_resources.get(&resolved_url).cloned() {
            if status >= 400 {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "MODULE_LOAD_ERROR",
                    format!("module '{resolved_url}' returned HTTP {status}"),
                ));
            }
            return self.eval_module_inner(doc, &body, &resolved_url);
        }
        let Some(resolver) = self.fetch_resolver.0.clone() else {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "MODULE_LOAD_ERROR",
                format!("no fetch resolver configured for module '{resolved_url}'"),
            ));
        };
        let req = ScriptFetchRequest {
            url: resolved_url.clone(),
            method: "GET".to_string(),
            headers: Vec::new(),
            body: None,
            kind: ScriptFetchKind::Script,
        };
        let resp = resolver(&resolved_url, &req)?;
        if resp.status >= 400 {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "MODULE_LOAD_ERROR",
                format!("module '{resolved_url}' returned HTTP {}", resp.status),
            ));
        }
        self.eval_module_inner(doc, &resp.body, &resolved_url)
    }

    fn set_active_module_export(
        &mut self,
        name: &str,
        value: ScriptValue,
    ) -> Result<(), LumenError> {
        if let Some(&ns_id) = self.module_exports_stack.last() {
            self.set_plain_property(ns_id, name, value)?;
        }
        Ok(())
    }

    fn set_active_module_live_export(&mut self, exported: &str, source_scope: Scope, local: &str) {
        if let Some(&ns_id) = self.module_exports_stack.last() {
            self.module_live_exports
                .entry(ns_id)
                .or_default()
                .insert(exported.to_string(), (source_scope, local.to_string()));
        }
    }

    fn lookup_module_live_export(
        &self,
        ns_val: &ScriptValue,
        name: &str,
    ) -> Option<(Scope, String)> {
        if let ScriptValue::ObjectRef(id) = ns_val {
            return self
                .module_live_exports
                .get(id)
                .and_then(|m| m.get(name))
                .cloned();
        }
        None
    }

    pub(crate) fn proxy_target_handler(
        &self,
        proxy_val: &ScriptValue,
    ) -> Option<(ScriptValue, ScriptValue)> {
        let ScriptValue::Object(pairs) = proxy_val else {
            return None;
        };
        if host_object_tag(pairs) != Some("proxy") {
            return None;
        }
        let id = host_usize_field(pairs, "__lumen_proxy_id")?;
        self.proxies.get(id).cloned()
    }

    fn proxy_get(
        &mut self,
        doc: &mut Document,
        proxy_val: &ScriptValue,
        prop: &str,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let Some((target, handler)) = self.proxy_target_handler(proxy_val) else {
            return Ok(ScriptValue::Undefined);
        };
        let trap = self.read_script_property(
            doc,
            &handler,
            &ReceiverKey::Named("get"),
            fuel,
            call_depth,
            event_state.as_deref_mut(),
        )?;
        if let ScriptValue::Function(fn_id) = trap {
            let prop_val = ScriptValue::String(prop.to_string());
            return self.call_fn_with_this(
                doc,
                fn_id,
                vec![target, prop_val, proxy_val.clone()],
                Some(handler),
                fuel,
                call_depth,
                event_state,
            );
        }
        self.read_script_property(
            doc,
            &target,
            &ReceiverKey::Named(prop),
            fuel,
            call_depth,
            event_state,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn proxy_set(
        &mut self,
        doc: &mut Document,
        proxy_val: &ScriptValue,
        prop: &str,
        value: ScriptValue,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(), EvalAbort> {
        let Some((target, handler)) = self.proxy_target_handler(proxy_val) else {
            return Ok(());
        };
        let trap = self.read_script_property(
            doc,
            &handler,
            &ReceiverKey::Named("set"),
            fuel,
            call_depth,
            event_state.as_deref_mut(),
        )?;
        if let ScriptValue::Function(fn_id) = trap {
            let prop_val = ScriptValue::String(prop.to_string());
            self.call_fn_with_this(
                doc,
                fn_id,
                vec![target, prop_val, value, proxy_val.clone()],
                Some(handler),
                fuel,
                call_depth,
                event_state,
            )?;
            return Ok(());
        }
        if let ScriptValue::ObjectRef(id) = target {
            self.set_plain_property(id, prop, value)?;
        }
        Ok(())
    }

    fn read_module_export(&self, ns_val: &ScriptValue, name: &str) -> ScriptValue {
        if let Some((scope, local)) = self.lookup_module_live_export(ns_val, name) {
            return scope.get(&local).unwrap_or(ScriptValue::Undefined);
        }
        if let ScriptValue::ObjectRef(id) = ns_val {
            if let Some(props) = self.plain_objects.get(*id) {
                if let Some((_, val)) = props.iter().find(|(k, _)| k == name) {
                    return val.clone();
                }
            }
        }
        ScriptValue::Undefined
    }

    /// Parses and evaluates `source` against `doc`, consuming fuel against `max_script_steps` and
    /// tracking cumulative script bytes and heap allocations.
    pub fn eval_script(
        &mut self,
        doc: &mut Document,
        source: &str,
    ) -> Result<ScriptValue, LumenError> {
        let mut res = self.eval_script_inner(doc, source);
        if let Err(ref mut err) = res {
            enrich_error_line_col(&mut err.message, source);
        }
        res
    }

    fn eval_script_inner(
        &mut self,
        doc: &mut Document,
        source: &str,
    ) -> Result<ScriptValue, LumenError> {
        self.enter_script_task(doc);
        let result = self.eval_script_task(doc, source);
        self.leave_script_task();
        result
    }

    fn eval_script_task(
        &mut self,
        doc: &mut Document,
        source: &str,
    ) -> Result<ScriptValue, LumenError> {
        let name = self
            .next_script_name
            .take()
            .unwrap_or_else(|| format!("script #{}", self.script_names.len() + 1));
        let previous = self.current_script;
        self.current_script = u32::try_from(self.script_names.len()).unwrap_or(u32::MAX);
        self.script_names.push(name);
        let result = self.eval_script_source(doc, source);
        self.current_script = previous;
        result
    }

    /// Sets the `<script>` element `document.currentScript` returns; `None` once it has run.
    pub fn set_current_script_element(&mut self, element: Option<NodeId>) {
        self.current_script_element = element;
    }

    pub(crate) fn current_script_element(&self) -> Option<NodeId> {
        self.current_script_element
    }

    /// Names the next script `eval_script` runs, for error messages ("external script #2").
    pub fn set_next_script_name(&mut self, name: impl Into<String>) {
        self.next_script_name = Some(name.into());
    }

    fn eval_script_source(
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
        crate::ast::visit_var_names(&program.statements, |name| {
            self.declare_undefined_for_kind(name, true)
        });
        self.hoist_fn_decls(&program.statements)?;
        let mut last = ScriptValue::Undefined;
        for stmt in &program.statements {
            if matches!(stmt, Stmt::FnDecl { .. }) {
                continue;
            }
            let (cf, val) = self.exec_stmt(doc, stmt, &mut fuel, 0, None, false)?;
            last = val;
            match cf {
                ControlFlow::None => {}
                ControlFlow::Throw(err_val) => return Err(uncaught_throw_error(self, &err_val)),
                ControlFlow::Return(_) | ControlFlow::Break(_) | ControlFlow::Continue(_) => break,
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
        self.enter_script_task(doc);
        let result = self.dispatch_event_task(doc, event);
        self.leave_script_task();
        result
    }

    fn dispatch_event_task(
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
            let matching_fns = self.take_listeners(current_target, &event_type);

            for fn_id in matching_fns {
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

    fn step_fuel(&self, fuel: &mut BudgetCounter) -> Result<(), LumenError> {
        if let Err(violation) = fuel.step() {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                format!("{violation} {}", self.describe_origin()),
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
            Stmt::VarDecl {
                pattern,
                init,
                is_var,
            } => {
                if *is_var && init.is_none() {
                    return Ok((ControlFlow::None, ScriptValue::Undefined));
                }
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
                match self.bind_pattern_in_scope(
                    doc,
                    pattern,
                    val,
                    *is_var,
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
                offset,
            } => {
                let class_scope = if !name.is_empty() {
                    let s = Scope::default();
                    s.declare_undefined(name);
                    self.scopes.push(s.clone());
                    Some(s)
                } else {
                    None
                };
                let captured = match self.capture_scopes() {
                    Ok(c) => c,
                    Err(e) => {
                        if class_scope.is_some() {
                            self.scopes.pop();
                        }
                        return Err(e);
                    }
                };
                let fn_id = self.functions.len();
                self.functions.push(CallableFn::User {
                    params: params.clone(),
                    body: body.clone(),
                    captured,
                    is_async: *is_async,
                    super_class: self.active_super_class,
                    origin: self.code_origin(*offset),
                });
                self.user_fn_names.insert(fn_id, Arc::from(name.as_str()));
                if let Some(scope) = self.scopes.last() {
                    scope.insert(name.clone(), ScriptValue::Function(fn_id));
                }
                Ok((ControlFlow::None, ScriptValue::Undefined))
            }
            Stmt::ClassDecl {
                name,
                super_class,
                constructor,
                methods,
                initializers,
            } => {
                let class_fn_id = match self.build_class_fn(
                    doc,
                    name.clone(),
                    super_class.as_ref(),
                    constructor.as_ref(),
                    methods,
                    initializers,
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
                if let Some(scope) = self.scopes.last() {
                    scope.insert(name.clone(), ScriptValue::Function(class_fn_id));
                }
                Ok((ControlFlow::None, ScriptValue::Undefined))
            }
            Stmt::Block(stmts) => {
                self.scopes.push(Scope::default());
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

                self.scopes.push(Scope::default());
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
                                ControlFlow::Break(None) => break,
                                ControlFlow::Break(Some(_))
                                | ControlFlow::Continue(_)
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
            Stmt::VarDeclList(decls) => {
                self.exec_stmt_list(doc, decls, fuel, call_depth, event_state, in_function)
            }
            Stmt::DoWhile { body, cond } => {
                let mut last;
                loop {
                    self.step_fuel(fuel)?;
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
                        ControlFlow::None | ControlFlow::Continue(None) => {}
                        ControlFlow::Break(None) => break,
                        ControlFlow::Break(Some(l)) => {
                            return Ok((ControlFlow::Break(Some(l)), last))
                        }
                        ControlFlow::Continue(Some(l)) => {
                            return Ok((ControlFlow::Continue(Some(l)), last))
                        }
                        ControlFlow::Return(rv) => {
                            return Ok((ControlFlow::Return(rv), ScriptValue::Undefined))
                        }
                        ControlFlow::Throw(tv) => {
                            return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                        }
                    }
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
                }
                Ok((ControlFlow::None, last))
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
                        ControlFlow::None | ControlFlow::Continue(None) => {}
                        ControlFlow::Break(None) => break,
                        ControlFlow::Break(Some(l)) => {
                            return Ok((ControlFlow::Break(Some(l)), last))
                        }
                        ControlFlow::Continue(Some(l)) => {
                            return Ok((ControlFlow::Continue(Some(l)), last))
                        }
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
                self.scopes.push(Scope::default());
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
                            ControlFlow::None | ControlFlow::Continue(None) => {}
                            ControlFlow::Break(None) => break,
                            ControlFlow::Break(Some(l)) => {
                                return Ok((ControlFlow::Break(Some(l)), last))
                            }
                            ControlFlow::Continue(Some(l)) => {
                                return Ok((ControlFlow::Continue(Some(l)), last))
                            }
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
            Stmt::ForIn {
                pattern,
                iterable,
                body,
            } => {
                let obj_val = match self.eval_expr(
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
                let mut keys: Vec<String> = match &obj_val {
                    ScriptValue::Object(_)
                    | ScriptValue::ObjectRef(_)
                    | ScriptValue::Function(_)
                    | ScriptValue::Element(_) => self
                        .own_property_entries(&obj_val)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|(k, _)| k)
                        .filter(|k| self.is_enumerable_own(&obj_val, k))
                        .filter(|k| {
                            k != "constructor"
                                || !matches!(&obj_val, ScriptValue::Object(p) if host_object_tag(p) == Some("fn_prototype"))
                        })
                        .collect(),
                    ScriptValue::Array(items) => items
                        .items()
                        .iter()
                        .enumerate()
                        .filter(|(_, value)| !value.is_array_hole())
                        .map(|(i, _)| i.to_string())
                        .collect(),
                    ScriptValue::String(s) => {
                        (0..s.chars().count()).map(|i| i.to_string()).collect()
                    }
                    _ => Vec::new(),
                };
                // Enumerable keys inherited along the data-prototype chain, unless shadowed.
                let mut link = match &obj_val {
                    ScriptValue::ObjectRef(id) => self.object_prototypes.get(id).cloned(),
                    _ => None,
                };
                for _ in 0..64 {
                    let Some(proto) = link.take() else {
                        break;
                    };
                    let inherited: Vec<String> = match &proto {
                        ScriptValue::Array(items) => items
                            .items()
                            .iter()
                            .enumerate()
                            .filter(|(_, value)| !value.is_array_hole())
                            .map(|(i, _)| i.to_string())
                            .collect(),
                        _ => self
                            .own_property_entries(&proto)
                            .unwrap_or_default()
                            .into_iter()
                            .map(|(k, _)| k)
                            .filter(|k| self.is_enumerable_own(&proto, k))
                            .collect(),
                    };
                    for key in inherited {
                        if !keys.contains(&key) {
                            keys.push(key);
                        }
                    }
                    link = match proto {
                        ScriptValue::ObjectRef(id) => self.object_prototypes.get(&id).cloned(),
                        _ => None,
                    };
                }
                let mut last = ScriptValue::Undefined;
                for key in keys {
                    self.step_fuel(fuel)?;
                    self.scopes.push(Scope::default());
                    let bind_res = self.bind_pattern_in_current_scope(
                        doc,
                        pattern,
                        ScriptValue::String(key),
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
                        ControlFlow::None | ControlFlow::Continue(None) => {}
                        ControlFlow::Break(None) => break,
                        ControlFlow::Break(Some(l)) => {
                            return Ok((ControlFlow::Break(Some(l)), last))
                        }
                        ControlFlow::Continue(Some(l)) => {
                            return Ok((ControlFlow::Continue(Some(l)), last))
                        }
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
                let items = match self.iterable_values(
                    doc,
                    &iter_val,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                ) {
                    Ok(items) => items,
                    Err(EvalAbort::JsThrow(tv)) => {
                        return Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                    }
                    Err(EvalAbort::Lumen(e)) => return Err(e),
                };
                let mut last = ScriptValue::Undefined;
                for item in items {
                    self.step_fuel(fuel)?;
                    self.scopes.push(Scope::default());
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
                        ControlFlow::None | ControlFlow::Continue(None) => {}
                        ControlFlow::Break(None) => break,
                        ControlFlow::Break(Some(l)) => {
                            return Ok((ControlFlow::Break(Some(l)), last))
                        }
                        ControlFlow::Continue(Some(l)) => {
                            return Ok((ControlFlow::Continue(Some(l)), last))
                        }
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
                let scope_depth = self.scopes.len();
                self.scopes.push(Scope::default());
                let try_res = self.exec_stmt_list(
                    doc,
                    try_block,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                    in_function,
                );
                // An error can leave scopes of the blocks it left behind on the stack.
                self.scopes.truncate(scope_depth);
                let (mut cf, mut last) = match try_res {
                    Err(err) => match catchable_error_value(&err) {
                        Some(value) => (ControlFlow::Throw(value), ScriptValue::Undefined),
                        None => return Err(err),
                    },
                    Ok(done) => done,
                };

                if let ControlFlow::Throw(err_val) = cf {
                    if let Some(cb) = catch_block {
                        let mut catch_scope = HashMap::new();
                        if let Some(param) = catch_param {
                            catch_scope.insert(param.clone(), err_val);
                        }
                        self.scopes.push(Scope::new(catch_scope));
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
                    self.scopes.push(Scope::default());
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
            Stmt::Labeled { label, body } => {
                let (cf, val) =
                    self.exec_stmt(doc, body, fuel, call_depth, event_state, in_function)?;
                match cf {
                    ControlFlow::Break(Some(ref l)) if l == label => Ok((ControlFlow::None, val)),
                    ControlFlow::Continue(Some(ref l)) if l == label => {
                        Ok((ControlFlow::None, val))
                    }
                    other => Ok((other, val)),
                }
            }
            Stmt::Break(label) => Ok((ControlFlow::Break(label.clone()), ScriptValue::Undefined)),
            Stmt::Continue(label) => {
                Ok((ControlFlow::Continue(label.clone()), ScriptValue::Undefined))
            }
            Stmt::Expr(expr) => match self.eval_expr(doc, expr, fuel, call_depth, event_state) {
                Ok(val) => Ok((ControlFlow::None, val)),
                Err(EvalAbort::JsThrow(tv)) => Ok((ControlFlow::Throw(tv), ScriptValue::Undefined)),
                Err(EvalAbort::Lumen(e)) => Err(e),
            },
            Stmt::ImportDecl { specifiers, source } => {
                let ns_val = self.load_module_by_specifier(doc, source)?;
                for spec in specifiers {
                    match spec {
                        ImportSpecifier::Namespace(local) => {
                            if let Some(scope) = self.scopes.last() {
                                scope.insert(local.clone(), ns_val.clone());
                            }
                        }
                        ImportSpecifier::Default(local) => {
                            if let Some((src_scope, src_name)) =
                                self.lookup_module_live_export(&ns_val, "default")
                            {
                                if let Some(scope) = self.scopes.last() {
                                    scope.insert_live_link(local.clone(), src_scope, src_name);
                                }
                            } else {
                                let val = self.read_module_export(&ns_val, "default");
                                if let Some(scope) = self.scopes.last() {
                                    scope.insert(local.clone(), val);
                                }
                            }
                        }
                        ImportSpecifier::Named { imported, local } => {
                            if let Some((src_scope, src_name)) =
                                self.lookup_module_live_export(&ns_val, imported)
                            {
                                if let Some(scope) = self.scopes.last() {
                                    scope.insert_live_link(local.clone(), src_scope, src_name);
                                }
                            } else {
                                let val = self.read_module_export(&ns_val, imported);
                                if let Some(scope) = self.scopes.last() {
                                    scope.insert(local.clone(), val);
                                }
                            }
                        }
                    }
                }
                Ok((ControlFlow::None, ScriptValue::Undefined))
            }
            Stmt::ExportDecl { stmt, names } => {
                let (cf, val) = if matches!(**stmt, Stmt::FnDecl { .. }) {
                    (ControlFlow::None, ScriptValue::Undefined)
                } else {
                    self.exec_stmt(doc, stmt, fuel, call_depth, event_state, in_function)?
                };
                if matches!(cf, ControlFlow::None) {
                    let cur_scope = self.scopes.last().cloned();
                    for name in names {
                        let exported_val = self.lookup_var(name).unwrap_or(ScriptValue::Undefined);
                        self.set_active_module_export(name, exported_val)?;
                        if let Some(ref scope) = cur_scope {
                            self.set_active_module_live_export(name, scope.clone(), name);
                        }
                    }
                }
                Ok((cf, val))
            }
            Stmt::ExportDefault(expr) => {
                match self.eval_expr(doc, expr, fuel, call_depth, event_state) {
                    Ok(val) => {
                        self.set_active_module_export("default", val)?;
                        Ok((ControlFlow::None, ScriptValue::Undefined))
                    }
                    Err(EvalAbort::JsThrow(tv)) => {
                        Ok((ControlFlow::Throw(tv), ScriptValue::Undefined))
                    }
                    Err(EvalAbort::Lumen(e)) => Err(e),
                }
            }
            Stmt::ExportNamed { specifiers, source } => {
                if let Some(src) = source {
                    let ns_val = self.load_module_by_specifier(doc, src)?;
                    for ExportSpecifier { local, exported } in specifiers {
                        let val = self.read_module_export(&ns_val, local);
                        self.set_active_module_export(exported, val)?;
                        if let Some((src_scope, src_name)) =
                            self.lookup_module_live_export(&ns_val, local)
                        {
                            self.set_active_module_live_export(exported, src_scope, &src_name);
                        }
                    }
                } else {
                    let cur_scope = self.scopes.last().cloned();
                    for ExportSpecifier { local, exported } in specifiers {
                        let val = self.lookup_var(local).unwrap_or(ScriptValue::Undefined);
                        self.set_active_module_export(exported, val)?;
                        if let Some(ref scope) = cur_scope {
                            self.set_active_module_live_export(exported, scope.clone(), local);
                        }
                    }
                }
                Ok((ControlFlow::None, ScriptValue::Undefined))
            }
            Stmt::ExportAll { source, alias } => {
                let ns_val = self.load_module_by_specifier(doc, source)?;
                if let Some(alias_name) = alias {
                    self.set_active_module_export(alias_name, ns_val)?;
                } else if let ScriptValue::ObjectRef(id) = ns_val {
                    let props = self.plain_objects.get(id).cloned().unwrap_or_default();
                    for (k, v) in props {
                        if k != "default" {
                            self.set_active_module_export(&k, v)?;
                        }
                    }
                    if let Some(live_map) = self.module_live_exports.get(&id).cloned() {
                        for (k, (src_scope, src_name)) in live_map {
                            if k != "default" {
                                self.set_active_module_live_export(&k, src_scope, &src_name);
                            }
                        }
                    }
                }
                Ok((ControlFlow::None, ScriptValue::Undefined))
            }
        }
    }

    fn hoist_fn_decls(&mut self, stmts: &[Stmt]) -> Result<(), LumenError> {
        for stmt in stmts {
            match stmt {
                Stmt::VarDecl {
                    pattern: BindingPattern::Ident(name),
                    is_var,
                    ..
                } => self.declare_undefined_for_kind(name, *is_var),
                Stmt::VarDeclList(decls) => {
                    for decl in decls {
                        if let Stmt::VarDecl {
                            pattern: BindingPattern::Ident(name),
                            is_var,
                            ..
                        } = decl
                        {
                            self.declare_undefined_for_kind(name, *is_var);
                        }
                    }
                }
                Stmt::FnDecl {
                    name,
                    params,
                    body,
                    is_async,
                    offset,
                } => {
                    let captured = self.capture_scopes()?;
                    let fn_id = self.functions.len();
                    self.functions.push(CallableFn::User {
                        params: params.clone(),
                        body: body.clone(),
                        captured,
                        is_async: *is_async,
                        super_class: self.active_super_class,
                        origin: self.code_origin(*offset),
                    });
                    self.user_fn_names.insert(fn_id, Arc::from(name.as_str()));
                    if let Some(scope) = self.scopes.last() {
                        scope.insert(name.clone(), ScriptValue::Function(fn_id));
                    }
                }
                Stmt::ExportDecl { stmt, .. } => {
                    self.hoist_fn_decls(std::slice::from_ref(stmt.as_ref()))?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn exec_stmt_list(
        &mut self,
        doc: &mut Document,
        stmts: &[Stmt],
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
        in_function: bool,
    ) -> Result<(ControlFlow, ScriptValue), LumenError> {
        self.hoist_fn_decls(stmts)?;
        let mut last = ScriptValue::Undefined;
        for stmt in stmts {
            if matches!(stmt, Stmt::FnDecl { .. }) {
                continue;
            }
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
                self.ensure_heap_room(s.len())?;
                Ok(ScriptValue::String(s.clone()))
            }
            Expr::Ident(name) => match self.lookup_var(name) {
                Some(value) => Ok(value),
                // Properties of `window` are global names too (`innerWidth`, `scrollY`, ...).
                None => Ok(self.get_member_value(doc, &make_window_object(), name)?),
            },
            Expr::This => Ok(self.lookup_var("this").unwrap_or(ScriptValue::Undefined)),
            Expr::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    match item {
                        ArrayItem::Hole => out.push(ScriptValue::ArrayHole),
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
                            out.extend(self.iterable_values(
                                doc,
                                &val,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?);
                        }
                    }
                }
                self.charge_array_bytes(&out)?;
                Ok(ScriptValue::Array(JsArray::from(out)))
            }
            Expr::Object(props) => {
                let mut out: Vec<(String, ScriptValue)> = Vec::with_capacity(props.len());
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
                            if let Some((_, slot)) = out.iter_mut().find(|(ek, _)| ek == k) {
                                *slot = val;
                            } else {
                                out.push((k.clone(), val));
                            }
                        }
                        ObjectProp::Computed(k_expr, v_expr) => {
                            let k = self
                                .eval_expr(
                                    doc,
                                    k_expr,
                                    fuel,
                                    call_depth,
                                    event_state.as_deref_mut(),
                                )?
                                .to_js_string();
                            let val = self.eval_expr(
                                doc,
                                v_expr,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?;
                            if let Some((_, slot)) = out.iter_mut().find(|(ek, _)| ek == &k) {
                                *slot = val;
                            } else {
                                out.push((k, val));
                            }
                        }
                        ObjectProp::Accessor {
                            key,
                            is_setter,
                            function,
                        } => {
                            let key = match key {
                                AccessorKey::Named(name) => name.clone(),
                                AccessorKey::Computed(expr) => self
                                    .eval_expr(
                                        doc,
                                        expr,
                                        fuel,
                                        call_depth,
                                        event_state.as_deref_mut(),
                                    )?
                                    .to_js_string(),
                            };
                            let ScriptValue::Function(fn_id) = self.eval_expr(
                                doc,
                                function,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?
                            else {
                                continue;
                            };
                            self.note_accessor_defined();
                            // A getter and a setter of the same name share one accessor.
                            let existing = out
                                .iter()
                                .find(|(k, _)| k == &key)
                                .and_then(|(_, v)| accessors::accessor_parts(v))
                                .unwrap_or((None, None));
                            let accessor = if *is_setter {
                                accessors::make_accessor(existing.0, Some(fn_id))
                            } else {
                                accessors::make_accessor(Some(fn_id), existing.1)
                            };
                            if let Some((_, slot)) = out.iter_mut().find(|(k, _)| k == &key) {
                                *slot = accessor;
                            } else {
                                out.push((key, accessor));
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
                                if let Some((_, slot)) = out.iter_mut().find(|(ek, _)| ek == &k) {
                                    *slot = v;
                                } else {
                                    out.push((k, v));
                                }
                            }
                        }
                    }
                }
                Ok(self.alloc_plain_object(out)?)
            }
            Expr::Regex { pattern, flags } => {
                let mem = 48usize
                    .saturating_add(pattern.len())
                    .saturating_add(flags.len());
                self.alloc_heap(mem)?;
                Ok(make_regexp_object(pattern.clone(), flags.clone()))
            }
            Expr::Function {
                name,
                params,
                body,
                is_async,
                offset,
            } => {
                let mut captured = self.capture_scopes()?;
                let fn_id = self.functions.len();
                // A named function expression sees its own name inside its body, in a scope
                // of its own that parameters and local variables can shadow.
                if let Some(name) = name {
                    self.alloc_heap(name.len().saturating_add(64))?;
                    captured.push(Scope::new(HashMap::from([(
                        name.clone(),
                        ScriptValue::Function(fn_id),
                    )])));
                }
                self.functions.push(CallableFn::User {
                    params: params.clone(),
                    body: body.clone(),
                    captured,
                    is_async: *is_async,
                    super_class: self.active_super_class,
                    origin: self.code_origin(*offset),
                });
                if let Some(name) = name {
                    self.user_fn_names.insert(fn_id, Arc::from(name.as_str()));
                }
                Ok(ScriptValue::Function(fn_id))
            }
            Expr::Class {
                name,
                super_class,
                constructor,
                methods,
                initializers,
            } => {
                let class_fn_id = self.build_class_fn(
                    doc,
                    name.clone().unwrap_or_default(),
                    super_class.as_deref(),
                    constructor.as_ref(),
                    methods,
                    initializers,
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
            Expr::Sequence(items) => {
                let mut last = ScriptValue::Undefined;
                for item in items {
                    last =
                        self.eval_expr(doc, item, fuel, call_depth, event_state.as_deref_mut())?;
                }
                Ok(last)
            }
            Expr::OptionalMember { object, property } => {
                let obj =
                    self.eval_expr(doc, object, fuel, call_depth, event_state.as_deref_mut())?;
                if matches!(obj, ScriptValue::Null | ScriptValue::Undefined) {
                    Ok(ScriptValue::Undefined)
                } else {
                    self.read_script_property(
                        doc,
                        &obj,
                        &ReceiverKey::Named(property),
                        fuel,
                        call_depth,
                        event_state,
                    )
                }
            }
            Expr::OptionalIndex { object, index } => {
                let obj =
                    self.eval_expr(doc, object, fuel, call_depth, event_state.as_deref_mut())?;
                if matches!(obj, ScriptValue::Null | ScriptValue::Undefined) {
                    Ok(ScriptValue::Undefined)
                } else {
                    let idx_val =
                        self.eval_expr(doc, index, fuel, call_depth, event_state.as_deref_mut())?;
                    self.read_script_property(
                        doc,
                        &obj,
                        &ReceiverKey::Indexed(idx_val),
                        fuel,
                        call_depth,
                        event_state,
                    )
                }
            }
            Expr::OptionalCall { callee, args } => {
                let member = match &**callee {
                    Expr::Member { object, property }
                    | Expr::OptionalMember { object, property } => {
                        Some((object, ReceiverKey::Named(property.as_str())))
                    }
                    Expr::Index { object, index } | Expr::OptionalIndex { object, index } => {
                        Some((object, ReceiverKey::Indexed(index.as_ref())))
                    }
                    _ => None,
                };
                if let Some((object, key)) = member {
                    let (receiver, _) = self.eval_method_receiver(
                        doc,
                        object,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?;
                    if matches!(receiver, ScriptValue::Null | ScriptValue::Undefined) {
                        return Ok(ScriptValue::Undefined);
                    }
                    return self.eval_member_call(
                        doc,
                        object,
                        key,
                        args,
                        fuel,
                        call_depth,
                        event_state,
                    );
                }
                let callee_val =
                    self.eval_expr(doc, callee, fuel, call_depth, event_state.as_deref_mut())?;
                if matches!(callee_val, ScriptValue::Null | ScriptValue::Undefined) {
                    return Ok(ScriptValue::Undefined);
                }
                let arg_vals =
                    self.eval_call_args(doc, args, fuel, call_depth, event_state.as_deref_mut())?;
                let ScriptValue::Function(fn_id) = callee_val else {
                    return Ok(ScriptValue::Undefined);
                };
                self.call_user_fn(doc, fn_id, arg_vals, fuel, call_depth, event_state)
            }
            Expr::Member { object, property } => {
                let obj =
                    self.eval_expr(doc, object, fuel, call_depth, event_state.as_deref_mut())?;
                self.reject_nullish_read(&obj, object, property)?;
                self.read_script_property(
                    doc,
                    &obj,
                    &ReceiverKey::Named(property),
                    fuel,
                    call_depth,
                    event_state,
                )
            }
            Expr::Index { object, index } => {
                let obj =
                    self.eval_expr(doc, object, fuel, call_depth, event_state.as_deref_mut())?;
                let idx_val =
                    self.eval_expr(doc, index, fuel, call_depth, event_state.as_deref_mut())?;
                self.reject_nullish_read(&obj, object, &idx_val.to_js_string())?;
                self.read_script_property(
                    doc,
                    &obj,
                    &ReceiverKey::Indexed(idx_val),
                    fuel,
                    call_depth,
                    event_state,
                )
            }
            Expr::New { callee, args } => {
                self.eval_new(doc, callee, args, fuel, call_depth, event_state)
            }
            Expr::SuperCall(args) => self.eval_super_call(doc, args, fuel, call_depth, event_state),
            Expr::NewTarget => Ok(self
                .lookup_var(NEW_TARGET_BINDING)
                .unwrap_or(ScriptValue::Undefined)),
            Expr::ImportMeta => {
                let url = self.active_module_base_url().to_string();
                Ok(self.alloc_plain_object(vec![("url".to_string(), ScriptValue::String(url))])?)
            }
            Expr::ImportCall(spec_expr) => {
                let spec_val = self.eval_expr(doc, spec_expr, fuel, call_depth, event_state)?;
                let spec = spec_val.to_js_string();
                match self.load_module_by_specifier(doc, &spec) {
                    Ok(ns_val) => {
                        if std::env::var_os("LUMEN_DUMP_BODY").is_some() {
                            if let ScriptValue::ObjectRef(id) = ns_val {
                                let keys: Vec<String> = self
                                    .plain_objects
                                    .get(id)
                                    .map(|m| m.iter().map(|(k, _)| k.clone()).collect())
                                    .unwrap_or_default();
                                eprintln!("DYN_IMPORT_OK: {} -> {:?}", spec, keys);
                            }
                        }
                        let pid = self.alloc_promise(PromiseStatus::Fulfilled(ns_val))?;
                        Ok(make_arena_promise_object(pid))
                    }
                    Err(err) => {
                        let _ = record(
                            ErrorTier::Medium,
                            Subsystem::Script,
                            "MODULE_DYNAMIC_IMPORT_ERROR",
                            format!("import('{spec}') failed: {}", err.message),
                        );
                        let err_obj = ScriptValue::Object(vec![
                            ("name".to_string(), ScriptValue::String("Error".to_string())),
                            ("message".to_string(), ScriptValue::String(err.message)),
                        ]);
                        let pid = self.alloc_promise(PromiseStatus::Rejected(err_obj))?;
                        Ok(make_arena_promise_object(pid))
                    }
                }
            }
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
                let member = match &**callee {
                    Expr::Member { object, property } => {
                        Some((object, ReceiverKey::Named(property.as_str())))
                    }
                    Expr::Index { object, index } => {
                        Some((object, ReceiverKey::Indexed(index.as_ref())))
                    }
                    _ => None,
                };
                if let Some((object, key)) = member {
                    return self.eval_member_call(
                        doc,
                        object,
                        key,
                        args,
                        fuel,
                        call_depth,
                        event_state,
                    );
                }

                match &**callee {
                    Expr::SuperMember { property } => {
                        let arg_vals = self.eval_call_args(
                            doc,
                            args,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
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
                    Expr::OptionalMember { object, property } => {
                        let obj = self.eval_expr(doc, object, fuel, call_depth, event_state)?;
                        if matches!(obj, ScriptValue::Null | ScriptValue::Undefined) {
                            Ok(ScriptValue::Undefined)
                        } else {
                            Ok(self.get_member_value(doc, &obj, property)?)
                        }
                    }
                    Expr::OptionalIndex { object, index } => {
                        let obj = self.eval_expr(
                            doc,
                            object,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
                        if matches!(obj, ScriptValue::Null | ScriptValue::Undefined) {
                            Ok(ScriptValue::Undefined)
                        } else {
                            let idx_val =
                                self.eval_expr(doc, index, fuel, call_depth, event_state)?;
                            Ok(self.get_index_value(doc, &obj, &idx_val)?)
                        }
                    }
                    Expr::OptionalCall { callee, args } => {
                        let member = match &**callee {
                            Expr::Member { object, property }
                            | Expr::OptionalMember { object, property } => {
                                Some((object, ReceiverKey::Named(property.as_str())))
                            }
                            Expr::Index { object, index }
                            | Expr::OptionalIndex { object, index } => {
                                Some((object, ReceiverKey::Indexed(index.as_ref())))
                            }
                            _ => None,
                        };
                        if let Some((object, key)) = member {
                            let (receiver, _) = self.eval_method_receiver(
                                doc,
                                object,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?;
                            if matches!(receiver, ScriptValue::Null | ScriptValue::Undefined) {
                                return Ok(ScriptValue::Undefined);
                            }
                            return self.eval_member_call(
                                doc,
                                object,
                                key,
                                args,
                                fuel,
                                call_depth,
                                event_state,
                            );
                        }
                        let callee_val = self.eval_expr(
                            doc,
                            callee,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
                        if matches!(callee_val, ScriptValue::Null | ScriptValue::Undefined) {
                            return Ok(ScriptValue::Undefined);
                        }
                        let arg_vals = self.eval_call_args(
                            doc,
                            args,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
                        let ScriptValue::Function(fn_id) = callee_val else {
                            return Ok(ScriptValue::Undefined);
                        };
                        self.call_user_fn(doc, fn_id, arg_vals, fuel, call_depth, event_state)
                    }
                    Expr::Ident(fn_name) => {
                        let arg_vals = self.eval_call_args(
                            doc,
                            args,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
                        if let Some(val) = call_global_builtin(self, fn_name, &arg_vals)? {
                            return Ok(val);
                        }
                        let callee_val = self.lookup_var(fn_name).unwrap_or(ScriptValue::Undefined);
                        let ScriptValue::Function(fn_id) = callee_val else {
                            return Err(EvalAbort::Lumen(record(
                                ErrorTier::Medium,
                                Subsystem::Script,
                                "SCRIPT_TYPE_ERROR",
                                format!(
                                    "'{fn_name}' is not a function (binding type {}) {}",
                                    callee_val.type_of(),
                                    self.describe_origin()
                                ),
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
                        let arg_vals = self.eval_call_args(
                            doc,
                            args,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
                        let ScriptValue::Function(fn_id) = callee_val else {
                            return Err(EvalAbort::Lumen(record(
                                ErrorTier::Medium,
                                Subsystem::Script,
                                "SCRIPT_TYPE_ERROR",
                                format!(
                                    "{} is not a function (it is {}) {}",
                                    describe_expr(other, 4),
                                    callee_val.type_of(),
                                    self.describe_origin()
                                ),
                            )));
                        };
                        self.call_user_fn(doc, fn_id, arg_vals, fuel, call_depth, event_state)
                    }
                }
            }
            Expr::Unary { op, expr } => {
                if matches!(op, UnaryOp::Delete) {
                    let (object, property) = match &**expr {
                        Expr::Member { object, property } => (object, property.clone()),
                        Expr::Index { object, index } => {
                            let receiver = self.eval_expr(
                                doc,
                                object,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?;
                            let key = self.eval_expr(doc, index, fuel, call_depth, event_state)?;
                            if let ScriptValue::ObjectRef(id) = receiver {
                                if let Some(pairs) = self.plain_objects.get_mut(id) {
                                    let key = key.to_js_string();
                                    pairs.retain(|(name, _)| name != &key);
                                    self.forget_non_enumerable(id, &key);
                                }
                            }
                            return Ok(ScriptValue::Bool(true));
                        }
                        _ => {
                            let _ = self.eval_expr(doc, expr, fuel, call_depth, event_state)?;
                            return Ok(ScriptValue::Bool(true));
                        }
                    };
                    let receiver = self.eval_expr(doc, object, fuel, call_depth, event_state)?;
                    match receiver {
                        ScriptValue::ObjectRef(id) => {
                            if let Some(pairs) = self.plain_objects.get_mut(id) {
                                pairs.retain(|(name, _)| name != &property);
                            }
                            self.forget_non_enumerable(id, &property);
                        }
                        ScriptValue::Object(mut pairs) => {
                            pairs.retain(|(name, _)| name != &property);
                            if let Expr::Ident(name) = &**object {
                                self.assign_existing_or_global(name, ScriptValue::Object(pairs))?;
                            }
                        }
                        _ => {}
                    }
                    return Ok(ScriptValue::Bool(true));
                }
                let v = self.eval_expr(doc, expr, fuel, call_depth, event_state)?;
                Ok(match op {
                    UnaryOp::Not => ScriptValue::Bool(!v.is_truthy()),
                    UnaryOp::Neg => ScriptValue::Number(-v.to_number()),
                    UnaryOp::Pos => ScriptValue::Number(v.to_number()),
                    UnaryOp::BitNot => ScriptValue::Number(f64::from(!js_to_i32(&v))),
                    UnaryOp::Typeof => ScriptValue::String(v.type_of().to_string()),
                    UnaryOp::Void => ScriptValue::Undefined,
                    UnaryOp::Delete => ScriptValue::Bool(true),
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
                if *op == BinaryOp::In {
                    return Ok(ScriptValue::Bool(self.has_property(
                        doc,
                        &rv,
                        &lv.to_js_string(),
                    )));
                }
                if let (
                    BinaryOp::Instanceof,
                    ScriptValue::Element(node),
                    ScriptValue::Function(fid),
                ) = (*op, &lv, &rv)
                {
                    return Ok(ScriptValue::Bool(
                        self.node_is_instance_of(doc, *node, *fid),
                    ));
                }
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
                    LogicalOp::Nullish => {
                        if matches!(lv, ScriptValue::Null | ScriptValue::Undefined) {
                            self.eval_expr(doc, right, fuel, call_depth, event_state)
                        } else {
                            Ok(lv)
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

    /// The `in` operator: own and inherited properties, static accessors of functions and
    /// classes, and the members the engine provides for elements and host objects.
    fn has_property(&self, doc: &Document, obj: &ScriptValue, key: &str) -> bool {
        let has_member = || {
            !matches!(
                self.get_member_value(doc, obj, key),
                Ok(ScriptValue::Undefined) | Err(_)
            )
        };
        // Every object inherits these from `Object.prototype`.
        let object_prototype_member = matches!(
            key,
            "constructor"
                | "toString"
                | "toLocaleString"
                | "valueOf"
                | "hasOwnProperty"
                | "isPrototypeOf"
                | "propertyIsEnumerable"
                | "__proto__"
        );
        if object_prototype_member
            && matches!(
                obj,
                ScriptValue::Object(_)
                    | ScriptValue::ObjectRef(_)
                    | ScriptValue::Array(_)
                    | ScriptValue::Function(_)
                    | ScriptValue::Element(_)
            )
        {
            return true;
        }
        match obj {
            // A class instance has a field even while its value is `undefined` (`field;`).
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("instance") => {
                host_usize_field(pairs, "__lumen_instance_id")
                    .and_then(|id| self.instances.get(id))
                    .is_some_and(|inst| inst.fields.iter().any(|(k, _)| k == key))
                    || has_member()
            }
            ScriptValue::Object(_) | ScriptValue::ObjectRef(_) => {
                self.object_properties(obj)
                    .is_some_and(|entries| entries.iter().any(|(k, _)| k == key))
                    || self.inherited_key_exists(obj, key)
                    || has_member()
            }
            ScriptValue::Array(items) => {
                key == "length"
                    || array_has_key(&items.items(), key)
                    || items.named_property(key).is_some()
                    || self.native_array_method(key).is_some()
            }
            ScriptValue::Function(id) => {
                matches!(key, "prototype" | "name" | "length")
                    || self.static_member(*id, key).is_some()
                    || has_member()
            }
            ScriptValue::Element(_) => has_member(),
            _ => false,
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
                    self.ensure_heap_room(combined.len().saturating_add(r.len()))?;
                    combined.push_str(&r);
                    Ok(ScriptValue::String(combined))
                } else {
                    Ok(ScriptValue::Number(left.to_number() + right.to_number()))
                }
            }
            BinaryOp::Pow => Ok(ScriptValue::Number(
                left.to_number().powf(right.to_number()),
            )),
            BinaryOp::Sub => Ok(ScriptValue::Number(left.to_number() - right.to_number())),
            BinaryOp::Mul => Ok(ScriptValue::Number(left.to_number() * right.to_number())),
            BinaryOp::Div => Ok(ScriptValue::Number(left.to_number() / right.to_number())),
            BinaryOp::Mod => Ok(ScriptValue::Number(left.to_number() % right.to_number())),
            BinaryOp::Shl => {
                let l = js_to_i32(&left);
                let r = js_to_u32(&right) & 0x1f;
                Ok(ScriptValue::Number(f64::from(l.wrapping_shl(r))))
            }
            BinaryOp::Shr => {
                let l = js_to_i32(&left);
                let r = js_to_u32(&right) & 0x1f;
                Ok(ScriptValue::Number(f64::from(l.wrapping_shr(r))))
            }
            BinaryOp::UShr => {
                let l = js_to_u32(&left);
                let r = js_to_u32(&right) & 0x1f;
                Ok(ScriptValue::Number(f64::from(l.wrapping_shr(r))))
            }
            BinaryOp::Lt => Ok(ScriptValue::Bool(compare_lt(&left, &right))),
            BinaryOp::Le => Ok(ScriptValue::Bool(compare_le(&left, &right))),
            BinaryOp::Gt => Ok(ScriptValue::Bool(compare_lt(&right, &left))),
            BinaryOp::Ge => Ok(ScriptValue::Bool(compare_le(&right, &left))),
            BinaryOp::In => {
                let key = left.to_js_string();
                let found = match &right {
                    ScriptValue::Object(_) | ScriptValue::ObjectRef(_) => {
                        self.object_properties(&right)
                            .is_some_and(|entries| entries.iter().any(|(k, _)| k == &key))
                            || self.inherited_key_exists(&right, &key)
                    }
                    ScriptValue::Array(items) => array_has_key(&items.items(), &key),
                    _ => false,
                };
                Ok(ScriptValue::Bool(found))
            }
            BinaryOp::StrictEq => Ok(ScriptValue::Bool(strict_eq(&left, &right))),
            BinaryOp::StrictNe => Ok(ScriptValue::Bool(!strict_eq(&left, &right))),
            BinaryOp::Eq => Ok(ScriptValue::Bool(loose_eq(&left, &right))),
            BinaryOp::Ne => Ok(ScriptValue::Bool(!loose_eq(&left, &right))),
            BinaryOp::BitAnd => Ok(ScriptValue::Number(f64::from(
                js_to_i32(&left) & js_to_i32(&right),
            ))),
            BinaryOp::BitXor => Ok(ScriptValue::Number(f64::from(
                js_to_i32(&left) ^ js_to_i32(&right),
            ))),
            BinaryOp::BitOr => Ok(ScriptValue::Number(f64::from(
                js_to_i32(&left) | js_to_i32(&right),
            ))),
            BinaryOp::Instanceof => {
                let matched = match (&left, &right) {
                    (ScriptValue::Array(_), ScriptValue::Function(fid))
                        if *fid == self.host_fns.array =>
                    {
                        true
                    }
                    (ScriptValue::Element(_), ScriptValue::Function(fid)) => {
                        // Expr::Binary answers with the node's prototype chain before this.
                        *fid == self.host_fns.node
                            || *fid == self.host_fns.object
                            || *fid == self.host_fns.event_target
                    }
                    (ScriptValue::Function(_), ScriptValue::Function(fid)) => {
                        *fid == self.host_fns.function || *fid == self.host_fns.object
                    }
                    (
                        obj @ (ScriptValue::ObjectRef(_) | ScriptValue::Object(_)),
                        ScriptValue::Function(fid),
                    ) if *fid == self.host_fns.object
                        || self.object_class(obj).is_some_and(|class| {
                            self.class_chain_contains(class, *fid)
                                || self
                                    .fn_prototype_objects
                                    .get(&self.prototype_owner(class))
                                    .is_some_and(|a| {
                                        self.fn_prototype_objects.get(&self.prototype_owner(*fid))
                                            == Some(a)
                                    })
                        }) =>
                    {
                        true
                    }
                    (ScriptValue::ObjectRef(id), ScriptValue::Function(fid)) => {
                        let tag = self
                            .plain_objects
                            .get(*id)
                            .and_then(|pairs| host_object_tag(pairs));
                        match (self.functions.get(*fid), tag) {
                            (Some(CallableFn::Host(builtin)), Some(tag)) => matches!(
                                (builtin, tag),
                                (HostBuiltin::Request, "request")
                                    | (HostBuiltin::Headers, "headers")
                                    | (HostBuiltin::FormData, "form_data")
                                    | (HostBuiltin::Url, "url")
                                    | (HostBuiltin::UrlSearchParams, "search_params")
                                    | (HostBuiltin::Promise, "promise" | "arena_promise")
                                    | (HostBuiltin::Event, "event" | "custom_event")
                                    | (HostBuiltin::CustomEvent, "custom_event")
                                    | (HostBuiltin::AbortController, "abort_controller")
                                    | (HostBuiltin::MutationObserver, "mutation_observer")
                                    | (HostBuiltin::Error | HostBuiltin::NamedError(_), "error")
                            ),
                            _ => false,
                        }
                    }
                    (ScriptValue::Object(pairs), ScriptValue::Function(fid)) => {
                        if *fid == self.host_fns.event_target {
                            matches!(
                                host_object_tag(pairs),
                                Some("window" | "document" | "abort_signal" | "media_query_list")
                            )
                        } else if *fid == self.host_fns.regexp {
                            host_object_tag(pairs) == Some("regexp")
                        } else if *fid == self.host_fns.date {
                            host_object_tag(pairs) == Some("date")
                        } else if *fid == self.host_fns.map {
                            host_object_tag(pairs) == Some("map")
                        } else if *fid == self.host_fns.set {
                            host_object_tag(pairs) == Some("set")
                        } else if let Some(CallableFn::Host(builtin)) = self.functions.get(*fid) {
                            matches!(
                                (builtin, host_object_tag(pairs)),
                                (HostBuiltin::Request, Some("request"))
                                    | (HostBuiltin::Headers, Some("headers"))
                                    | (HostBuiltin::FormData, Some("form_data"))
                                    | (HostBuiltin::Url, Some("url"))
                                    | (HostBuiltin::UrlSearchParams, Some("search_params"))
                                    | (HostBuiltin::Promise, Some("promise" | "arena_promise"))
                                    | (HostBuiltin::Event, Some("event" | "custom_event"))
                                    | (HostBuiltin::CustomEvent, Some("custom_event"))
                                    | (HostBuiltin::AbortController, Some("abort_controller"))
                                    | (HostBuiltin::MutationObserver, Some("mutation_observer"))
                                    | (
                                        HostBuiltin::Error | HostBuiltin::NamedError(_),
                                        Some("error"),
                                    )
                            )
                        } else if let Some(inst_id) = host_usize_field(pairs, "__lumen_instance_id")
                        {
                            self.instances
                                .get(inst_id)
                                .is_some_and(|st| st.class_fn_id == *fid)
                        } else {
                            false
                        }
                    }
                    _ => false,
                };
                Ok(ScriptValue::Bool(matched))
            }
        }
    }

    fn apply_compound_assign(
        &mut self,
        op: AssignOp,
        cur: ScriptValue,
        rhs: ScriptValue,
    ) -> Result<ScriptValue, LumenError> {
        match op {
            AssignOp::AndAssign => Ok(if cur.is_truthy() { rhs } else { cur }),
            AssignOp::OrAssign => Ok(if cur.is_truthy() { cur } else { rhs }),
            AssignOp::NullishAssign => Ok(
                if matches!(cur, ScriptValue::Null | ScriptValue::Undefined) {
                    rhs
                } else {
                    cur
                },
            ),
            _ => self.eval_binary(assign_op_to_binary(op), cur, rhs),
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
            AssignTarget::Pattern(_) => {
                return Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_SYNTAX_ERROR",
                    "invalid destructuring target for '++' or '--'",
                )))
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
        if let AssignTarget::Pattern(pattern) = target {
            if op != AssignOp::Assign {
                return Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_SYNTAX_ERROR",
                    "destructuring assignment must use '='",
                )));
            }
            self.bind_pattern_in_scope(
                doc,
                pattern,
                rhs.clone(),
                false,
                fuel,
                call_depth,
                event_state,
                0,
            )?;
            return Ok(rhs);
        }
        match target {
            // Handled above.
            AssignTarget::Pattern(_) => Ok(rhs),
            AssignTarget::Ident(name) => {
                let final_val = if op == AssignOp::Assign {
                    rhs
                } else {
                    let cur = self.lookup_var(name).unwrap_or(ScriptValue::Undefined);
                    self.apply_compound_assign(op, cur, rhs)?
                };
                self.assign_existing_or_global(name, final_val.clone())?;
                Ok(final_val)
            }
            AssignTarget::Member { object, property } => {
                let obj =
                    self.eval_expr(doc, object, fuel, call_depth, event_state.as_deref_mut())?;
                let final_val = if op == AssignOp::Assign {
                    rhs
                } else {
                    let cur = self.read_script_property(
                        doc,
                        &obj,
                        &ReceiverKey::Named(property),
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?;
                    self.apply_compound_assign(op, cur, rhs)?
                };
                if let ScriptValue::Object(ref pairs) = obj {
                    if host_object_tag(pairs) == Some("proxy") {
                        self.proxy_set(
                            doc,
                            &obj,
                            property,
                            final_val.clone(),
                            fuel,
                            call_depth,
                            event_state,
                        )?;
                        return Ok(final_val);
                    }
                }
                if property == "__proto__"
                    && matches!(
                        obj,
                        ScriptValue::Object(_)
                            | ScriptValue::ObjectRef(_)
                            | ScriptValue::Function(_)
                    )
                    && self.set_object_prototype(&obj, &final_val)?
                {
                    return Ok(final_val);
                }
                if self.write_through_accessor(
                    doc,
                    &obj,
                    property,
                    &final_val,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                )? {
                    return Ok(final_val);
                }
                if let (ScriptValue::Array(array), "length") = (&obj, property.as_str()) {
                    // Writing `length` truncates the array or pads it with holes.
                    let wanted = final_val.to_number();
                    if wanted >= 0.0 && wanted.fract() == 0.0 && wanted < f64::from(u32::MAX) {
                        let wanted = wanted as usize;
                        let len = array.len();
                        if wanted > len {
                            self.alloc_heap(
                                (wanted - len).saturating_mul(std::mem::size_of::<ScriptValue>()),
                            )?;
                        }
                        array.items().resize(wanted, ScriptValue::ArrayHole);
                    }
                } else if let ScriptValue::Array(array) = &obj {
                    self.set_array_named_property(array, property, final_val.clone())?;
                } else if let ScriptValue::Element(node_id) = obj {
                    set_element_property(self, doc, node_id, property, final_val.clone())?;
                    if self.has_pending_reactions() {
                        self.flush_elements(doc, fuel, call_depth)?;
                    }
                } else if let ScriptValue::ObjectRef(id) = obj {
                    self.set_plain_property(id, property, final_val.clone())?;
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
                        self.write_back_expr(
                            doc,
                            object,
                            ScriptValue::Object(pairs),
                            fuel,
                            call_depth,
                            event_state,
                        )?;
                    }
                } else if let ScriptValue::Function(fn_id) = obj {
                    if let Some(setter) = self.static_setter(fn_id, property) {
                        self.call_user_fn_with_this(
                            doc,
                            setter,
                            vec![final_val.clone()],
                            Some(ScriptValue::Function(fn_id)),
                            fuel,
                            call_depth,
                            event_state,
                        )?;
                    } else {
                        self.set_function_property(fn_id, property, final_val.clone())?;
                    }
                }
                Ok(final_val)
            }
            AssignTarget::Index { object, index } => {
                let (obj, location) = self.eval_method_receiver(
                    doc,
                    object,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                )?;
                let idx_val =
                    self.eval_expr(doc, index, fuel, call_depth, event_state.as_deref_mut())?;
                let final_val = if op == AssignOp::Assign {
                    rhs
                } else {
                    let cur = self.read_script_property(
                        doc,
                        &obj,
                        &ReceiverKey::Indexed(idx_val.clone()),
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?;
                    self.apply_compound_assign(op, cur, rhs)?
                };
                if !matches!(obj, ScriptValue::Array(_))
                    && self.write_through_accessor(
                        doc,
                        &obj,
                        &idx_val.to_js_string(),
                        &final_val,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?
                {
                    return Ok(final_val);
                }
                if let ScriptValue::Array(array) = &obj {
                    let idx_f = idx_val.to_number();
                    if idx_f >= 0.0 && idx_f < u32::MAX as f64 && idx_f.fract() == 0.0 {
                        let idx = idx_f as usize;
                        let len = array.len();
                        if idx >= len {
                            let gap_bytes =
                                (idx - len).saturating_mul(std::mem::size_of::<ScriptValue>());
                            self.alloc_heap(
                                gap_bytes.saturating_add(estimate_value_bytes(&final_val)),
                            )?;
                            let mut items = array.items();
                            items.resize(idx, ScriptValue::ArrayHole);
                            items.push(final_val.clone());
                        } else {
                            array.items()[idx] = final_val.clone();
                        }
                    } else {
                        let key = idx_val.to_js_string();
                        if key != "length" {
                            self.set_array_named_property(array, &key, final_val.clone())?;
                        }
                    }
                } else if let ScriptValue::Function(fn_id) = obj {
                    let key = idx_val.to_js_string();
                    if let Some(setter) = self.static_setter(fn_id, &key) {
                        self.call_user_fn_with_this(
                            doc,
                            setter,
                            vec![final_val.clone()],
                            Some(ScriptValue::Function(fn_id)),
                            fuel,
                            call_depth,
                            event_state,
                        )?;
                    } else {
                        self.set_function_property(fn_id, &key, final_val.clone())?;
                    }
                } else if let ScriptValue::Element(node_id) = obj {
                    set_element_property(
                        self,
                        doc,
                        node_id,
                        &idx_val.to_js_string(),
                        final_val.clone(),
                    )?;
                    if self.has_pending_reactions() {
                        self.flush_elements(doc, fuel, call_depth)?;
                    }
                } else if let ScriptValue::ObjectRef(id) = obj {
                    self.set_plain_property(id, &idx_val.to_js_string(), final_val.clone())?;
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
                        self.store_method_receiver(doc, location, ScriptValue::Object(pairs))?;
                    }
                }
                Ok(final_val)
            }
        }
    }

    pub(crate) fn get_member_value(
        &self,
        doc: &Document,
        obj: &ScriptValue,
        prop: &str,
    ) -> Result<ScriptValue, LumenError> {
        if prop == "__proto__"
            && matches!(
                obj,
                ScriptValue::Object(_)
                    | ScriptValue::ObjectRef(_)
                    | ScriptValue::Function(_)
                    | ScriptValue::Array(_)
            )
        {
            return Ok(self.prototype_of(doc, obj));
        }
        let value = self.own_or_builtin_member(doc, obj, prop)?;
        if matches!(value, ScriptValue::Undefined) && matches!(obj, ScriptValue::Function(_)) {
            // Functions inherit from `Function.prototype`, then from `Object.prototype`
            // (`Object.hasOwnProperty.call(o, k)`), including what scripts installed there.
            return Ok(self.inherited_function_member(prop));
        }
        Ok(value)
    }

    /// `array.name = value` for a name that is not an index (`array["7"]` is an element).
    pub(crate) fn set_array_named_property(
        &mut self,
        array: &JsArray,
        key: &str,
        value: ScriptValue,
    ) -> Result<(), LumenError> {
        if let Ok(index) = key.parse::<u32>() {
            if index.to_string() == key {
                let index = index as usize;
                let len = array.len();
                if index >= len {
                    self.alloc_heap(
                        (index - len)
                            .saturating_mul(std::mem::size_of::<ScriptValue>())
                            .saturating_add(estimate_value_bytes(&value)),
                    )?;
                    let mut items = array.items();
                    items.resize(index, ScriptValue::ArrayHole);
                    items.push(value);
                } else {
                    array.items()[index] = value;
                }
                return Ok(());
            }
        }
        let bytes = key
            .len()
            .saturating_add(estimate_value_bytes(&value))
            .saturating_add(24);
        if array.set_named_property(key, value) {
            self.alloc_heap(bytes)?;
        }
        Ok(())
    }

    /// The built-in `Object.prototype` methods other than `toString`.
    pub(crate) fn object_prototype_member(&self, prop: &str) -> ScriptValue {
        let id = match prop {
            "hasOwnProperty" => self.host_fns.obj_has_own_property,
            "propertyIsEnumerable" => self.host_fns.obj_property_is_enumerable,
            "isPrototypeOf" => self.host_fns.obj_is_prototype_of,
            "valueOf" => self.host_fns.obj_value_of,
            "toLocaleString" => self.host_fns.obj_to_locale_string,
            _ => return ScriptValue::Undefined,
        };
        ScriptValue::Function(id)
    }

    fn inherited_function_member(&self, prop: &str) -> ScriptValue {
        if let Some(value) = self
            .fn_prototype_raw_property(self.host_fns.function, prop)
            .or_else(|| self.fn_prototype_raw_property(self.host_fns.object, prop))
        {
            return value;
        }
        match prop {
            "toString" => ScriptValue::Function(self.host_fns.obj_to_string),
            _ => self.object_prototype_member(prop),
        }
    }

    fn own_or_builtin_member(
        &self,
        doc: &Document,
        obj: &ScriptValue,
        prop: &str,
    ) -> Result<ScriptValue, LumenError> {
        if let ScriptValue::Function(id) = obj {
            if let Some(value) = self.function_property(*id, prop) {
                return Ok(value.clone());
            }
            // Inherited static data members (getters need a call: see `read_script_property`).
            if !matches!(prop, "prototype" | "name" | "length") {
                if let Some(parent) = self.function_parents.get(id) {
                    if let Some(StaticMember::Value(value)) = self.static_member(*parent, prop) {
                        return Ok(value);
                    }
                }
            }
        }
        match obj {
            ScriptValue::Element(node_id) => {
                let value = get_element_property(self, doc, *node_id, prop)?;
                if matches!(value, ScriptValue::Undefined) {
                    let resolved = self
                        .node_script_property(doc, *node_id, prop)
                        .or_else(|| {
                            let class = self.node_class(doc, *node_id);
                            self.interface_native_method(class, prop)
                        })
                        .or_else(|| self.media_property(doc, *node_id, prop))
                        .unwrap_or(ScriptValue::Undefined);
                    if matches!(resolved, ScriptValue::Undefined) {
                        self.note_unsupported_element_member(doc, *node_id, prop);
                    }
                    Ok(resolved)
                } else {
                    Ok(value)
                }
            }
            ScriptValue::Array(items)
                if prop != "length" && items.named_property(prop).is_some() =>
            {
                Ok(items.named_property(prop).unwrap_or(ScriptValue::Undefined))
            }
            ScriptValue::Array(items) => match prop {
                "length" => Ok(ScriptValue::Number(items.len() as f64)),
                "raw" => Ok(ScriptValue::Array(items.clone())),
                "@@iterator" => Ok(ScriptValue::Function(self.host_fns.make_iterator)),
                _ => Ok(self
                    .native_array_method(prop)
                    .unwrap_or(ScriptValue::Undefined)),
            },
            ScriptValue::String(s) => match prop {
                "length" => Ok(ScriptValue::Number(self.str_char_len_cached(s) as f64)),
                "@@iterator" => Ok(ScriptValue::Function(self.host_fns.make_iterator)),
                _ => Ok(self
                    .string_methods
                    .get(prop)
                    .copied()
                    .map_or(ScriptValue::Undefined, ScriptValue::Function)),
            },
            ScriptValue::ObjectRef(id) => {
                if let Some((src_scope, src_name)) =
                    self.module_live_exports.get(id).and_then(|m| m.get(prop))
                {
                    return Ok(src_scope.get(src_name).unwrap_or(ScriptValue::Undefined));
                }
                if let Some((_, value)) = self
                    .plain_objects
                    .get(*id)
                    .and_then(|pairs| pairs.iter().find(|(name, _)| name == prop))
                {
                    return Ok(value.clone());
                }
                if let Some(value) = self
                    .object_class(obj)
                    .and_then(|class| self.fn_prototype_raw_property(class, prop))
                {
                    return Ok(value);
                }
                if let Some((_, value)) = self.linked_prototype_property(doc, *id, prop)? {
                    return Ok(value);
                }
                Ok(match prop {
                    "toString" => ScriptValue::Function(self.host_fns.obj_to_string),
                    "constructor" => ScriptValue::Function(self.host_fns.object),
                    _ => self.object_prototype_member(prop),
                })
            }
            ScriptValue::Object(pairs) => {
                if host_object_tag(pairs) == Some("date") {
                    if let Some(id) = self.date_getters.get(prop) {
                        return Ok(ScriptValue::Function(*id));
                    }
                }
                if host_object_tag(pairs) == Some("performance") {
                    if let Some(&id) = self.this_methods.get(prop) {
                        return Ok(ScriptValue::Function(id));
                    }
                }
                if matches!(prop, "then" | "catch" | "finally")
                    && matches!(host_object_tag(pairs), Some("promise" | "arena_promise"))
                {
                    if let Some(&id) = self.this_methods.get(prop) {
                        return Ok(ScriptValue::Function(id));
                    }
                }
                if let Some(host_val) = get_host_object_property(self, doc, pairs, prop)? {
                    return Ok(host_val);
                }
                if let Some((_, v)) = pairs.iter().find(|(k, _)| k == prop) {
                    return Ok(v.clone());
                }
                Ok(match prop {
                    "toString" => ScriptValue::Function(self.host_fns.obj_to_string),
                    "constructor" => ScriptValue::Function(self.host_fns.object),
                    _ => self.object_prototype_member(prop),
                })
            }
            ScriptValue::Function(fn_id) if *fn_id == self.host_fns.string => match prop {
                "prototype" => Ok(self.fn_prototype_value(*fn_id)),
                "length" => Ok(ScriptValue::Number(1.0)),
                "name" => Ok(ScriptValue::String("String".to_string())),
                "fromCharCode" => Ok(ScriptValue::Function(self.host_fns.string_from_char_code)),
                "fromCodePoint" => Ok(ScriptValue::Function(self.host_fns.string_from_code_point)),
                _ => Ok(ScriptValue::Undefined),
            },
            ScriptValue::Function(fn_id)
                if *fn_id == self.host_fns.promise && self.promise_statics.contains_key(prop) =>
            {
                Ok(ScriptValue::Function(self.promise_statics[prop]))
            }
            ScriptValue::Number(_) | ScriptValue::Bool(_) => Ok(match prop {
                "toFixed" | "toPrecision" | "toExponential" | "toLocaleString"
                    if matches!(obj, ScriptValue::Number(_)) =>
                {
                    self.this_methods
                        .get(prop)
                        .map_or(ScriptValue::Undefined, |&id| ScriptValue::Function(id))
                }
                "toString" | "valueOf" => self
                    .this_methods
                    .get(prop)
                    .map_or(ScriptValue::Undefined, |&id| ScriptValue::Function(id)),
                "constructor" if matches!(obj, ScriptValue::Number(_)) => {
                    ScriptValue::Function(self.host_fns.number)
                }
                _ => ScriptValue::Undefined,
            }),
            ScriptValue::Function(fn_id) if *fn_id == self.host_fns.object => match prop {
                "prototype" => Ok(make_fn_prototype_object(*fn_id)),
                "length" => Ok(ScriptValue::Number(1.0)),
                "name" => Ok(ScriptValue::String("Object".to_string())),
                _ => Ok(self
                    .object_methods
                    .get(prop)
                    .copied()
                    .map_or(ScriptValue::Undefined, ScriptValue::Function)),
            },
            ScriptValue::Function(fn_id) if *fn_id == self.host_fns.array => match prop {
                "prototype" => Ok(make_fn_prototype_object(*fn_id)),
                "length" => Ok(ScriptValue::Number(1.0)),
                "name" => Ok(ScriptValue::String("Array".to_string())),
                _ => Ok(self
                    .array_static_methods
                    .get(prop)
                    .copied()
                    .map_or(ScriptValue::Undefined, ScriptValue::Function)),
            },
            ScriptValue::Function(fn_id) if *fn_id == self.host_fns.number => match prop {
                "MAX_SAFE_INTEGER" => Ok(ScriptValue::Number(9_007_199_254_740_991.0)),
                "MIN_SAFE_INTEGER" => Ok(ScriptValue::Number(-9_007_199_254_740_991.0)),
                "MAX_VALUE" => Ok(ScriptValue::Number(f64::MAX)),
                "MIN_VALUE" => Ok(ScriptValue::Number(5e-324)),
                "EPSILON" => Ok(ScriptValue::Number(f64::EPSILON)),
                "POSITIVE_INFINITY" => Ok(ScriptValue::Number(f64::INFINITY)),
                "NEGATIVE_INFINITY" => Ok(ScriptValue::Number(f64::NEG_INFINITY)),
                "NaN" => Ok(ScriptValue::Number(f64::NAN)),
                "prototype" => Ok(make_fn_prototype_object(*fn_id)),
                "length" => Ok(ScriptValue::Number(1.0)),
                "name" => Ok(ScriptValue::String("Number".to_string())),
                _ => Ok(self
                    .number_methods
                    .get(prop)
                    .copied()
                    .map_or(ScriptValue::Undefined, ScriptValue::Function)),
            },
            ScriptValue::Function(fn_id) if *fn_id == self.host_fns.symbol => match prop {
                "iterator" => Ok(ScriptValue::String("@@iterator".to_string())),
                "asyncIterator" => Ok(ScriptValue::String("@@asyncIterator".to_string())),
                "toStringTag" => Ok(ScriptValue::String("@@toStringTag".to_string())),
                "hasInstance" => Ok(ScriptValue::String("@@hasInstance".to_string())),
                "toPrimitive" => Ok(ScriptValue::String("@@toPrimitive".to_string())),
                "species" => Ok(ScriptValue::String("@@species".to_string())),
                "prototype" => Ok(make_fn_prototype_object(*fn_id)),
                _ => Ok(ScriptValue::Undefined),
            },
            ScriptValue::Function(fn_id) => match prop {
                "prototype" => Ok(self.fn_prototype_value(*fn_id)),
                "length" => Ok(ScriptValue::Number(match self.functions.get(*fn_id) {
                    // Parameters before a rest parameter; defaults are not told apart.
                    Some(CallableFn::User { params, .. }) => {
                        params.iter().take_while(|p| !p.starts_with("...")).count() as f64
                    }
                    _ => 0.0,
                })),
                "name" => Ok(ScriptValue::String(self.function_name(*fn_id))),
                _ => Ok(self
                    .function_methods
                    .get(prop)
                    .copied()
                    .map_or(ScriptValue::Undefined, ScriptValue::Function)),
            },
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
            ScriptValue::Array(_)
                if matches!(idx_val, ScriptValue::String(key)
                    if key.parse::<u32>().map_or(true, |index| index.to_string() != *key)) =>
            {
                self.get_member_value(doc, obj, &idx_val.to_js_string())
            }
            ScriptValue::Array(items) => {
                let n = idx_val.to_number();
                if n >= 0.0 && n.is_finite() {
                    Ok(items
                        .items()
                        .get(n as usize)
                        .map_or(ScriptValue::Undefined, |value| {
                            value.array_item_value().clone()
                        }))
                } else {
                    Ok(ScriptValue::Undefined)
                }
            }
            ScriptValue::String(s) => {
                let n = idx_val.to_number();
                if n >= 0.0 && n.is_finite() {
                    Ok(self
                        .str_char_at_cached(s, n as usize)
                        .map_or(ScriptValue::Undefined, |c| {
                            ScriptValue::String(c.to_string())
                        }))
                } else {
                    Ok(ScriptValue::Undefined)
                }
            }
            ScriptValue::Object(_)
            | ScriptValue::ObjectRef(_)
            | ScriptValue::Element(_)
            | ScriptValue::Function(_) => self.get_member_value(doc, obj, &idx_val.to_js_string()),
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
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        let own_method = match &receiver {
            ScriptValue::Function(id) => {
                self.function_property(*id, method).cloned().or_else(|| {
                    self.function_parents.get(id).and_then(|parent| {
                        match self.static_member(*parent, method) {
                            Some(StaticMember::Value(value)) => Some(value),
                            _ => None,
                        }
                    })
                })
            }
            ScriptValue::Element(node_id) => self.node_script_property(doc, *node_id, method),
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("document") => {
                self.document_script_property(method)
            }
            // A page may wrap `customElements.define` (and the other registry methods);
            // the wrapper must run instead of the native method it replaced.
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("custom_elements") => {
                pairs
                    .iter()
                    .find(|(key, _)| key == method)
                    .and_then(|(_, value)| match value {
                        ScriptValue::Function(id)
                            if !matches!(
                                self.functions.get(*id),
                                Some(CallableFn::Host(HostBuiltin::RegistryMethod(_)))
                            ) =>
                        {
                            Some(value.clone())
                        }
                        _ => None,
                    })
            }
            _ => None,
        };
        if let Some(property) = own_method {
            let ScriptValue::Function(fn_id) = property else {
                return Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    format!(
                        "property '{method}' is not a function {}",
                        self.describe_origin()
                    ),
                )));
            };
            let result = self.call_user_fn_with_this(
                doc,
                fn_id,
                args,
                Some(receiver),
                fuel,
                call_depth,
                event_state,
            )?;
            return Ok((result, None));
        }

        // ShadyDOM aliases the browser's original method as `__shady_native_<name>` before it
        // patches the DOM; without that patching the alias is the unmodified native method.
        if let Some(native_name) = method.strip_prefix("__shady_native_") {
            if !native_name.is_empty() {
                return self.call_method(
                    doc,
                    receiver,
                    native_name,
                    args,
                    fuel,
                    call_depth,
                    event_state,
                );
            }
        }

        let result =
            self.call_builtin_method(doc, receiver, method, args, fuel, call_depth, event_state)?;
        if self.has_pending_reactions() {
            self.flush_elements(doc, fuel, call_depth)?;
        }
        Ok(result)
    }

    // A saved intrinsic must not look itself up again through a script's replacement.
    #[allow(clippy::too_many_arguments)]
    fn call_builtin_method(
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
            ScriptValue::Function(fn_id) if fn_id == self.host_fns.date => match method {
                "now" => Ok((ScriptValue::Number(current_epoch_ms()), None)),
                "parse" => {
                    let s = args
                        .first()
                        .map(ScriptValue::to_js_string)
                        .unwrap_or_default();
                    let n = s.trim().parse::<f64>().unwrap_or(f64::NAN);
                    Ok((ScriptValue::Number(n), None))
                }
                _ => Ok((ScriptValue::Undefined, None)),
            },
            ScriptValue::Function(fn_id) if fn_id == self.host_fns.array => match method {
                "isArray" => Ok((
                    ScriptValue::Bool(matches!(args.first(), Some(ScriptValue::Array(_)))),
                    None,
                )),
                "from" => {
                    let source = args.first().unwrap_or(&ScriptValue::Undefined);
                    let mapper = match args.get(1) {
                        None | Some(ScriptValue::Undefined) => None,
                        Some(ScriptValue::Function(id)) => Some(*id),
                        _ => {
                            return Err(EvalAbort::Lumen(record(
                                ErrorTier::Medium,
                                Subsystem::Script,
                                "SCRIPT_TYPE_ERROR",
                                "Array.from mapper must be callable",
                            )))
                        }
                    };
                    let mut items = Vec::new();
                    self.alloc_heap(16)?;
                    let iterable = match source {
                        ScriptValue::Array(_) | ScriptValue::String(_) => true,
                        ScriptValue::Object(pairs)
                            if matches!(
                                host_object_tag(pairs),
                                Some("map" | "set" | "iterator")
                            ) =>
                        {
                            true
                        }
                        ScriptValue::Object(_) | ScriptValue::ObjectRef(_) => {
                            self.has_property(doc, source, "@@iterator")
                        }
                        ScriptValue::Undefined | ScriptValue::Null => {
                            return Err(EvalAbort::Lumen(record(
                                ErrorTier::Medium,
                                Subsystem::Script,
                                "SCRIPT_TYPE_ERROR",
                                "Array.from requires a source",
                            )))
                        }
                        _ => false,
                    };
                    let values = if iterable {
                        Some(self.iterable_values(
                            doc,
                            source,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?)
                    } else {
                        None
                    };
                    let length = match &values {
                        Some(values) => values.len(),
                        None => self.get_member_value(doc, source, "length")?.to_number() as usize,
                    };
                    // Read array-like properties lazily. A callback can change later indices,
                    // and an untrusted length must never drive an unchecked allocation.
                    for index in 0..length {
                        self.step_fuel(fuel)?;
                        let mut value = match &values {
                            Some(values) => values[index].clone(),
                            None => self.get_member_value(doc, source, &index.to_string())?,
                        };
                        if let Some(id) = mapper {
                            value = self.call_user_fn_with_this(
                                doc,
                                id,
                                vec![value, ScriptValue::Number(index as f64)],
                                args.get(2).cloned(),
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?;
                        }
                        self.alloc_heap(estimate_value_bytes(&value))?;
                        items.push(value);
                    }
                    Ok((ScriptValue::Array(JsArray::from(items)), None))
                }
                "of" => {
                    self.charge_array_bytes(&args)?;
                    Ok((ScriptValue::Array(JsArray::from(args)), None))
                }
                _ => Ok((ScriptValue::Undefined, None)),
            },
            ScriptValue::Function(fn_id) if fn_id == self.host_fns.object => match method {
                "keys" | "getOwnPropertyNames" => {
                    let keys: Vec<ScriptValue> = match args.first() {
                        Some(
                            object @ (ScriptValue::Object(_)
                            | ScriptValue::ObjectRef(_)
                            | ScriptValue::Function(_)
                            | ScriptValue::Element(_)),
                        ) => self
                            .own_property_entries(object)
                            .unwrap_or_default()
                            .into_iter()
                            // `constructor` of a prototype is not enumerable.
                            .filter(|(k, _)| method == "getOwnPropertyNames" || k != "constructor"
                                || !matches!(object, ScriptValue::Object(p) if host_object_tag(p) == Some("fn_prototype")))
                            .filter(|(k, _)| if method == "getOwnPropertyNames" {
                                !k.starts_with("@@")
                            } else {
                                self.is_enumerable_own(object, k)
                            })
                            .map(|(k, _)| ScriptValue::String(k))
                            .collect(),
                        Some(ScriptValue::Array(items)) => {
                            let mut keys: Vec<ScriptValue> = items
                                .items()
                                .iter()
                                .enumerate()
                                .filter(|(_, value)| !value.is_array_hole())
                                .map(|(i, _)| ScriptValue::String(i.to_string()))
                                .collect();
                            if method == "getOwnPropertyNames" {
                                keys.push(ScriptValue::String("length".to_string()));
                            }
                            keys.extend(items.named_keys().into_iter().map(ScriptValue::String));
                            keys
                        }
                        _ => Vec::new(),
                    };
                    self.charge_array_bytes(&keys)?;
                    Ok((ScriptValue::Array(JsArray::from(keys)), None))
                }
                "values" => {
                    let vals: Vec<ScriptValue> = match args.first() {
                        Some(object @ (ScriptValue::Object(_) | ScriptValue::ObjectRef(_))) => {
                            let object = object.clone();
                            let entries: Vec<ScriptValue> = self
                                .own_property_entries(&object)
                                .unwrap_or_default()
                                .into_iter()
                                .filter(|(k, _)| self.is_enumerable_own(&object, k))
                                .map(|(_, v)| v)
                                .collect();
                            let mut out = Vec::with_capacity(entries.len());
                            for v in entries {
                                out.push(self.resolve_accessor_read(
                                    doc,
                                    &object,
                                    v,
                                    fuel,
                                    call_depth,
                                    event_state.as_deref_mut(),
                                )?);
                            }
                            out
                        }
                        Some(ScriptValue::Array(items)) => items
                            .items()
                            .iter()
                            .filter(|value| !value.is_array_hole())
                            .cloned()
                            .collect(),
                        _ => Vec::new(),
                    };
                    self.charge_array_bytes(&vals)?;
                    Ok((ScriptValue::Array(JsArray::from(vals)), None))
                }
                "entries" => {
                    let entries: Vec<ScriptValue> = match args.first() {
                        Some(object @ (ScriptValue::Object(_) | ScriptValue::ObjectRef(_))) => {
                            let object = object.clone();
                            let entries: Vec<(String, ScriptValue)> = self
                                .own_property_entries(&object)
                                .unwrap_or_default()
                                .into_iter()
                                .filter(|(k, _)| self.is_enumerable_own(&object, k))
                                .collect();
                            let mut out = Vec::with_capacity(entries.len());
                            for (k, v) in entries {
                                let v = self.resolve_accessor_read(
                                    doc,
                                    &object,
                                    v,
                                    fuel,
                                    call_depth,
                                    event_state.as_deref_mut(),
                                )?;
                                out.push(ScriptValue::Array(JsArray::from(vec![
                                    ScriptValue::String(k),
                                    v,
                                ])));
                            }
                            out
                        }
                        Some(ScriptValue::Array(items)) => items
                            .items()
                            .iter()
                            .enumerate()
                            .filter(|(_, value)| !value.is_array_hole())
                            .map(|(i, v)| {
                                ScriptValue::Array(JsArray::from(vec![
                                    ScriptValue::String(i.to_string()),
                                    v.clone(),
                                ]))
                            })
                            .collect(),
                        _ => Vec::new(),
                    };
                    self.charge_array_bytes(&entries)?;
                    Ok((ScriptValue::Array(JsArray::from(entries)), None))
                }
                "fromEntries" => {
                    let mut out: Vec<(String, ScriptValue)> = Vec::new();
                    if let Some(first) = args.first() {
                        for entry in self.iterable_values(
                            doc,
                            first,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )? {
                            if let ScriptValue::Array(pair) = entry {
                                let k = pair
                                    .items()
                                    .first()
                                    .map(ScriptValue::to_js_string)
                                    .unwrap_or_default();
                                let v = pair
                                    .items()
                                    .get(1)
                                    .cloned()
                                    .unwrap_or(ScriptValue::Undefined);
                                if let Some((_, slot)) = out.iter_mut().find(|(ek, _)| ek == &k) {
                                    *slot = v;
                                } else {
                                    out.push((k, v));
                                }
                            }
                        }
                    }
                    Ok((self.alloc_plain_object(out)?, None))
                }
                "assign" => {
                    let target = args.first();
                    if let Some(ScriptValue::Array(array)) = target {
                        for src in args.iter().skip(1) {
                            for (key, value) in self.extract_object_spread_pairs(src) {
                                self.set_array_named_property(array, &key, value)?;
                            }
                        }
                        return Ok((ScriptValue::Array(array.clone()), None));
                    }
                    if let Some(ScriptValue::ObjectRef(id)) = target {
                        for src in args.iter().skip(1) {
                            for (key, value) in self.extract_object_spread_pairs(src) {
                                self.set_plain_property(*id, &key, value)?;
                            }
                        }
                        return Ok((ScriptValue::ObjectRef(*id), None));
                    }

                    let mut out = match target {
                        Some(ScriptValue::Object(pairs)) => pairs.clone(),
                        _ => Vec::new(),
                    };
                    for src in args.iter().skip(1) {
                        for (key, value) in self.extract_object_spread_pairs(src) {
                            if let Some((_, slot)) = out.iter_mut().find(|(k, _)| k == &key) {
                                *slot = value;
                            } else {
                                out.push((key, value));
                            }
                        }
                    }
                    if matches!(target, Some(ScriptValue::Object(_))) {
                        self.alloc_heap(out.len().saturating_mul(24).saturating_add(16))?;
                        Ok((ScriptValue::Object(out), None))
                    } else {
                        Ok((self.alloc_plain_object(out)?, None))
                    }
                }
                "create" => {
                    let out = match args.first() {
                        Some(ScriptValue::Object(pairs))
                            if host_object_tag(pairs) == Some("fn_prototype") =>
                        {
                            let mut props = host_usize_field(pairs, "__lumen_fn_id")
                                .and_then(|id| self.fn_prototypes.get(&id))
                                .cloned()
                                .unwrap_or_default();
                            if let Some(parent_id) = host_usize_field(pairs, "__lumen_fn_id") {
                                props.push((
                                    "__lumen_proto_fn_id".to_string(),
                                    ScriptValue::Number(parent_id as f64),
                                ));
                            }
                            props
                        }
                        // A function's live prototype object: the new object is its instance.
                        Some(proto @ ScriptValue::ObjectRef(obj_id))
                            if !self.is_data_prototype(proto) =>
                        {
                            let mut props = self.extract_object_spread_pairs(proto);
                            if let Some(parent_id) = self
                                .fn_prototype_objects
                                .iter()
                                .find(|&(_, &oid)| oid == *obj_id)
                                .map(|(&fid, _)| fid)
                            {
                                props.push((
                                    "__lumen_proto_fn_id".to_string(),
                                    ScriptValue::Number(parent_id as f64),
                                ));
                            }
                            props
                        }
                        // Data prototypes are linked below and read through, not copied.
                        _ => Vec::new(),
                    };
                    let created = self.alloc_plain_object(out)?;
                    if let (ScriptValue::ObjectRef(id), Some(proto)) = (&created, args.first()) {
                        if self.is_data_prototype(proto) {
                            self.alloc_heap(16)?;
                            self.object_prototypes.insert(*id, proto.clone());
                        }
                    }
                    Ok((created, None))
                }
                "defineProperty" => {
                    let mut target = args
                        .first()
                        .cloned()
                        .unwrap_or(ScriptValue::Object(Vec::new()));
                    if let (Some(key), Some(descriptor)) = (args.get(1), args.get(2)) {
                        let key = key.to_js_string();
                        self.apply_property_descriptor(doc, &mut target, &key, descriptor)?;
                    }
                    Ok((target, None))
                }
                "defineProperties" => {
                    let mut target = args
                        .first()
                        .cloned()
                        .unwrap_or(ScriptValue::Object(Vec::new()));
                    if let Some(props_obj) = args.get(1) {
                        let prop_list: Vec<(String, ScriptValue)> = self
                            .object_properties(props_obj)
                            .unwrap_or_default()
                            .iter()
                            .filter(|(k, _)| !k.starts_with("__lumen_"))
                            .cloned()
                            .collect();
                        for (key, descriptor) in prop_list {
                            self.apply_property_descriptor(doc, &mut target, &key, &descriptor)?;
                        }
                    }
                    Ok((target, None))
                }
                "setPrototypeOf" => {
                    if let (Some(target), Some(proto)) = (args.first(), args.get(1)) {
                        self.set_object_prototype(target, proto)?;
                    }
                    Ok((
                        args.first().cloned().unwrap_or(ScriptValue::Undefined),
                        None,
                    ))
                }
                "freeze" | "seal" | "preventExtensions" => Ok((
                    args.first().cloned().unwrap_or(ScriptValue::Undefined),
                    None,
                )),
                "getOwnPropertyDescriptor" => {
                    if let (Some(object), Some(key)) = (args.first(), args.get(1)) {
                        let key = key.to_js_string();
                        if let ScriptValue::Function(id) = object {
                            if let Some(&(getter, enumerable, configurable)) = self
                                .function_getters
                                .get(id)
                                .and_then(|props| props.get(&key))
                            {
                                let descriptor = self.alloc_plain_object(vec![
                                    ("get".into(), ScriptValue::Function(getter)),
                                    ("set".into(), ScriptValue::Undefined),
                                    ("enumerable".into(), ScriptValue::Bool(enumerable)),
                                    ("configurable".into(), ScriptValue::Bool(configurable)),
                                ])?;
                                return Ok((descriptor, None));
                            }
                        }
                        if let Some(descriptor) = self.own_property_descriptor(object, &key)? {
                            return Ok((descriptor, None));
                        }
                    }
                    Ok((ScriptValue::Undefined, None))
                }
                "getOwnPropertyDescriptors" => {
                    let object = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                    let keys: Vec<String> = self
                        .own_property_entries(&object)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|(k, _)| k)
                        .collect();
                    let mut out = Vec::with_capacity(keys.len());
                    for key in keys {
                        self.step_fuel(fuel)?;
                        if let Some(descriptor) = self.own_property_descriptor(&object, &key)? {
                            out.push((key, descriptor));
                        }
                    }
                    Ok((self.alloc_plain_object(out)?, None))
                }
                "hasOwn" => {
                    let found = match (args.first(), args.get(1)) {
                        (Some(object), Some(key)) => {
                            let key = key.to_js_string();
                            self.own_property_entries(object)
                                .is_some_and(|pairs| pairs.iter().any(|(name, _)| name == &key))
                        }
                        _ => false,
                    };
                    Ok((ScriptValue::Bool(found), None))
                }
                "is" => {
                    let a = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                    let b = args.get(1).cloned().unwrap_or(ScriptValue::Undefined);
                    let same = match (&a, &b) {
                        (ScriptValue::Number(x), ScriptValue::Number(y)) => {
                            if x.is_nan() && y.is_nan() {
                                true
                            } else {
                                x.to_bits() == y.to_bits()
                            }
                        }
                        _ => strict_eq(&a, &b),
                    };
                    Ok((ScriptValue::Bool(same), None))
                }
                "getPrototypeOf" => Ok((
                    args.first()
                        .map_or(ScriptValue::Null, |value| self.prototype_of(doc, value)),
                    None,
                )),
                "isExtensible" => {
                    let is_ext = args.first().is_some_and(|v| {
                        !matches!(
                            v,
                            ScriptValue::Undefined
                                | ScriptValue::Null
                                | ScriptValue::Bool(_)
                                | ScriptValue::Number(_)
                                | ScriptValue::String(_)
                        )
                    });
                    Ok((ScriptValue::Bool(is_ext), None))
                }
                "isFrozen" | "isSealed" => {
                    let is_prim = args.first().is_none_or(|v| {
                        matches!(
                            v,
                            ScriptValue::Undefined
                                | ScriptValue::Null
                                | ScriptValue::Bool(_)
                                | ScriptValue::Number(_)
                                | ScriptValue::String(_)
                        )
                    });
                    Ok((ScriptValue::Bool(is_prim), None))
                }
                "getOwnPropertySymbols" => {
                    Ok((ScriptValue::Array(JsArray::from(Vec::new())), None))
                }
                _ => Ok((ScriptValue::Undefined, None)),
            },
            ScriptValue::Function(fn_id) if fn_id == self.host_fns.string => match method {
                "fromCharCode" => {
                    let s: String = args
                        .iter()
                        .filter_map(|v| {
                            let code = (v.to_number() as i64 as u16) as u32;
                            char::from_u32(code).or(Some('\u{FFFD}'))
                        })
                        .collect();
                    self.ensure_heap_room(s.len())?;
                    Ok((ScriptValue::String(s), None))
                }
                "fromCodePoint" => {
                    let s: String = args
                        .iter()
                        .filter_map(|v| {
                            let code = v.to_number().max(0.0).trunc() as u32;
                            char::from_u32(code)
                        })
                        .collect();
                    self.ensure_heap_room(s.len())?;
                    Ok((ScriptValue::String(s), None))
                }
                _ => Ok((ScriptValue::Undefined, None)),
            },
            ScriptValue::Function(fn_id) if fn_id == self.host_fns.number => match method {
                "isNaN" => Ok((
                    ScriptValue::Bool(
                        matches!(args.first(), Some(ScriptValue::Number(n)) if n.is_nan()),
                    ),
                    None,
                )),
                "isFinite" => Ok((
                    ScriptValue::Bool(
                        matches!(args.first(), Some(ScriptValue::Number(n)) if n.is_finite()),
                    ),
                    None,
                )),
                "isInteger" => Ok((
                    ScriptValue::Bool(
                        matches!(args.first(), Some(ScriptValue::Number(n)) if n.is_finite() && n.trunc() == *n),
                    ),
                    None,
                )),
                "isSafeInteger" => Ok((
                    ScriptValue::Bool(
                        matches!(args.first(), Some(ScriptValue::Number(n)) if n.is_finite() && n.trunc() == *n && n.abs() <= 9_007_199_254_740_991.0),
                    ),
                    None,
                )),
                "parseInt" | "parseFloat" => Ok((
                    call_global_builtin(self, method, &args)?
                        .unwrap_or(ScriptValue::Number(f64::NAN)),
                    None,
                )),
                _ => Ok((ScriptValue::Undefined, None)),
            },
            ScriptValue::Function(fn_id) if fn_id == self.host_fns.symbol => match method {
                "for" => {
                    let key = args
                        .first()
                        .map(ScriptValue::to_js_string)
                        .unwrap_or_default();
                    Ok((ScriptValue::String(format!("Symbol.for({key})")), None))
                }
                "keyFor" => Ok((ScriptValue::Undefined, None)),
                "toString" => Ok((
                    ScriptValue::String("function Symbol() { [native code] }".to_string()),
                    None,
                )),
                _ => Ok((ScriptValue::Undefined, None)),
            },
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
                "all" | "allSettled" | "race" | "any" => {
                    let items = match args.first() {
                        Some(v) => self.iterable_values(
                            doc,
                            v,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?,
                        None => Vec::new(),
                    };
                    let pid = self.promise_combinator(method, items)?;
                    Ok((make_arena_promise_object(pid), None))
                }
                "toString" => Ok((
                    ScriptValue::String("function Promise() { [native code] }".to_string()),
                    None,
                )),
                _ => Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    format!("unknown Promise method '{method}'"),
                ))),
            },
            ScriptValue::Function(fn_id) => match method {
                "call" => {
                    let this_arg = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                    let call_args: Vec<ScriptValue> = args.into_iter().skip(1).collect();
                    let res = self.call_user_fn_with_this(
                        doc,
                        fn_id,
                        call_args,
                        Some(this_arg),
                        fuel,
                        call_depth,
                        event_state,
                    )?;
                    Ok((res, None))
                }
                "apply" => {
                    let this_arg = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                    let call_args = match args.get(1) {
                        Some(ScriptValue::Array(items)) => items.snapshot(),
                        _ => Vec::new(),
                    };
                    let res = self.call_user_fn_with_this(
                        doc,
                        fn_id,
                        call_args,
                        Some(this_arg),
                        fuel,
                        call_depth,
                        event_state,
                    )?;
                    Ok((res, None))
                }
                "bind" => {
                    let this_arg = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                    let bound_args: Vec<ScriptValue> = args.into_iter().skip(1).collect();
                    let bound_id = self.functions.len();
                    self.functions.push(CallableFn::Bound {
                        target: fn_id,
                        this_arg,
                        bound_args,
                    });
                    Ok((ScriptValue::Function(bound_id), None))
                }
                "hasOwnProperty" | "propertyIsEnumerable" => {
                    let key = args
                        .first()
                        .map(ScriptValue::to_js_string)
                        .unwrap_or_default();
                    let found = self.function_has_own(fn_id, &key);
                    Ok((ScriptValue::Bool(found), None))
                }
                "toString" => Ok((
                    ScriptValue::String("function () { [native code] }".to_string()),
                    None,
                )),
                // Methods scripts installed on `Function.prototype` or `Object.prototype`.
                _ => match self.inherited_function_member(method) {
                    ScriptValue::Function(inherited) => {
                        let result = self.call_user_fn_with_this(
                            doc,
                            inherited,
                            args,
                            Some(receiver),
                            fuel,
                            call_depth,
                            event_state,
                        )?;
                        Ok((result, None))
                    }
                    _ => Ok((ScriptValue::Undefined, None)),
                },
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
            ScriptValue::ObjectRef(id) => {
                let property = self
                    .plain_objects
                    .get(id)
                    .and_then(|pairs| pairs.iter().find(|(name, _)| name == method));
                if let Some((_, ScriptValue::Function(fn_id))) = property {
                    let result = self.call_user_fn_with_this(
                        doc,
                        *fn_id,
                        args,
                        Some(receiver),
                        fuel,
                        call_depth,
                        event_state,
                    )?;
                    return Ok((result, None));
                }
                // A getter that returns the method (webpack's `__webpack_require__.d` exports).
                if let Some((_, stored)) = property {
                    if accessors::accessor_parts(stored).is_some() {
                        let stored = stored.clone();
                        let value = self.resolve_accessor_read(
                            doc,
                            &receiver,
                            stored,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
                        if let ScriptValue::Function(fn_id) = value {
                            let result = self.call_user_fn_with_this(
                                doc,
                                fn_id,
                                args,
                                Some(receiver),
                                fuel,
                                call_depth,
                                event_state,
                            )?;
                            return Ok((result, None));
                        }
                        return Err(EvalAbort::Lumen(record(
                            ErrorTier::Medium,
                            Subsystem::Script,
                            "SCRIPT_TYPE_ERROR",
                            format!(
                                "method '{method}' is not a function (its getter returned {}) {}",
                                value.type_of(),
                                self.describe_origin()
                            ),
                        )));
                    }
                }
                if (method == "hasOwnProperty" || method == "propertyIsEnumerable")
                    && property.is_none()
                {
                    let key = args
                        .first()
                        .map(ScriptValue::to_js_string)
                        .unwrap_or_default();
                    let found = self
                        .plain_objects
                        .get(id)
                        .is_some_and(|pairs| pairs.iter().any(|(name, _)| name == &key));
                    return Ok((ScriptValue::Bool(found), None));
                }
                // A data prototype (`Object.create(obj)`): an array prototype's methods act
                // on the array itself, which holds every element the object can see.
                if property.is_none() {
                    if let Some((holder, ScriptValue::Function(fn_id))) =
                        self.linked_prototype_property(doc, id, method)?
                    {
                        let this = if matches!(holder, ScriptValue::Array(_)) {
                            holder
                        } else {
                            receiver
                        };
                        let result = self.call_user_fn_with_this(
                            doc,
                            fn_id,
                            args,
                            Some(this),
                            fuel,
                            call_depth,
                            event_state,
                        )?;
                        return Ok((result, None));
                    }
                }
                // A prototype given later (`o.__proto__ = P.prototype`, `setPrototypeOf`).
                if property.is_none() {
                    if let Some(ScriptValue::Function(fn_id)) = self
                        .object_class(&receiver)
                        .and_then(|class| self.fn_prototype_raw_property(class, method))
                    {
                        let result = self.call_user_fn_with_this(
                            doc,
                            fn_id,
                            args,
                            Some(receiver),
                            fuel,
                            call_depth,
                            event_state,
                        )?;
                        return Ok((result, None));
                    }
                }
                if property.is_none() {
                    if let ScriptValue::Function(fn_id) = self.object_prototype_member(method) {
                        let result = self.call_user_fn_with_this(
                            doc,
                            fn_id,
                            args,
                            Some(receiver),
                            fuel,
                            call_depth,
                            event_state,
                        )?;
                        return Ok((result, None));
                    }
                }
                let own_type = property.map_or("missing", |(_, value)| value.type_of());
                let keys_preview = if property.is_none() {
                    let keys: Vec<&str> = self
                        .plain_objects
                        .get(id)
                        .map(|props| props.iter().take(5).map(|(k, _)| k.as_str()).collect())
                        .unwrap_or_default();
                    format!("; own keys: [{}]", keys.join(", "))
                } else {
                    String::new()
                };
                Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    format!(
                        "method '{method}' not found on object (receiver plain object; host or prototype property missing; stored property {own_type}{keys_preview}) {}",
                        self.describe_origin()
                    ),
                )))
            }
            ScriptValue::Object(pairs) => {
                if host_object_tag(&pairs) == Some("proxy") {
                    let proxy_val = ScriptValue::Object(pairs);
                    let prop_val = self.proxy_get(
                        doc,
                        &proxy_val,
                        method,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?;
                    if let ScriptValue::Function(fn_id) = prop_val {
                        let result = self.call_fn_with_this(
                            doc,
                            fn_id,
                            args,
                            Some(proxy_val),
                            fuel,
                            call_depth,
                            event_state,
                        )?;
                        return Ok((result, None));
                    }
                    return Err(EvalAbort::Lumen(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_TYPE_ERROR",
                        format!(
                            "proxy method '{method}' is not a function {}",
                            self.describe_origin()
                        ),
                    )));
                }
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
                if host_object_tag(&pairs) == Some("regexp") {
                    let (pattern, flags) = extract_regexp_parts(&pairs);
                    match method {
                        "test" | "exec" if flags.contains(['g', 'y']) => {
                            let input = args
                                .first()
                                .map(ScriptValue::to_js_string)
                                .unwrap_or_default();
                            return Ok(self.exec_from_last_index(
                                pairs,
                                &pattern,
                                &flags,
                                &input,
                                method == "test",
                            )?);
                        }
                        "test" => {
                            let input = args
                                .first()
                                .map(ScriptValue::to_js_string)
                                .unwrap_or_default();
                            let matched = regex_test(&pattern, &flags, &input, DEFAULT_REGEX_STEPS)
                                .unwrap_or(false);
                            return Ok((ScriptValue::Bool(matched), None));
                        }
                        "exec" => {
                            let input = args
                                .first()
                                .map(ScriptValue::to_js_string)
                                .unwrap_or_default();
                            return Ok((self.match_with_groups(&pattern, &flags, &input)?, None));
                        }
                        "toString" => {
                            return Ok((ScriptValue::String(format!("/{pattern}/{flags}")), None));
                        }
                        _ => return Ok((ScriptValue::Undefined, None)),
                    }
                }
                if host_object_tag(&pairs) == Some("date") {
                    let ms = pairs
                        .iter()
                        .find(|(k, _)| k == "__lumen_epoch_ms")
                        .map_or(0.0, |(_, v)| v.to_number());
                    return match method {
                        name if self.date_getters.contains_key(name) => {
                            Ok((ScriptValue::Number(crate::date::read(ms, name)), None))
                        }
                        "toISOString" | "toUTCString" | "toString" | "toJSON" => {
                            Ok((ScriptValue::String(format!("Date({ms})")), None))
                        }
                        _ => Ok((ScriptValue::Undefined, None)),
                    };
                }
                if host_object_tag(&pairs) == Some("performance") {
                    return match method {
                        "now" => {
                            let origin = pairs
                                .iter()
                                .find(|(k, _)| k == "timeOrigin")
                                .map_or(0.0, |(_, v)| v.to_number());
                            Ok((
                                ScriptValue::Number((current_epoch_ms() - origin).max(0.0)),
                                None,
                            ))
                        }
                        "toJSON" => Ok((ScriptValue::Object(Vec::new()), None)),
                        "getEntriesByName" | "getEntriesByType" | "getEntries" => {
                            Ok((ScriptValue::Array(JsArray::from(Vec::new())), None))
                        }
                        "mark" | "measure" | "clearMarks" | "clearMeasures" => {
                            Ok((ScriptValue::Undefined, None))
                        }
                        _ => Ok((ScriptValue::Undefined, None)),
                    };
                }
                if host_object_tag(&pairs) == Some("text_encoder") && method == "encode" {
                    let text = args
                        .first()
                        .map(ScriptValue::to_js_string)
                        .unwrap_or_default();
                    let bytes: Vec<ScriptValue> = text
                        .as_bytes()
                        .iter()
                        .map(|&b| ScriptValue::Number(f64::from(b)))
                        .collect();
                    self.charge_array_bytes(&bytes)?;
                    return Ok((ScriptValue::Array(JsArray::from(bytes)), None));
                }
                if host_object_tag(&pairs) == Some("text_decoder") && method == "decode" {
                    let bytes: Vec<u8> = match args.first() {
                        Some(ScriptValue::Array(items)) => items
                            .items()
                            .iter()
                            .map(|v| (js_to_u32(v) & 0xff) as u8)
                            .collect(),
                        _ => Vec::new(),
                    };
                    let decoded = String::from_utf8_lossy(&bytes).into_owned();
                    self.ensure_heap_room(decoded.len())?;
                    return Ok((ScriptValue::String(decoded), None));
                }
                if host_object_tag(&pairs) == Some("noop_observer") {
                    return match method {
                        "takeRecords" => Ok((ScriptValue::Array(JsArray::from(Vec::new())), None)),
                        _ => Ok((ScriptValue::Undefined, None)),
                    };
                }
                if host_object_tag(&pairs) == Some("custom_elements") {
                    return match method {
                        "define" => {
                            let name = args
                                .first()
                                .map(ScriptValue::to_js_string)
                                .unwrap_or_default();
                            if let Some(ctor) = args.get(1).cloned() {
                                if !name.is_empty() {
                                    if self.custom_elements.contains_key(&name) {
                                        return Err(not_supported_error(format!(
                                            "customElements.define: \"{name}\" has already been defined"
                                        )));
                                    }
                                    if self.custom_elements.len() >= MAX_CUSTOM_ELEMENT_DEFINITIONS
                                    {
                                        return Err(not_supported_error(format!(
                                            "customElements.define: \"{name}\" was refused because \
                                             the page already defined \
                                             {MAX_CUSTOM_ELEMENT_DEFINITIONS} custom elements"
                                        )));
                                    }
                                    if let ScriptValue::Function(class) = ctor {
                                        self.read_observed_attributes(
                                            doc, class, fuel, call_depth,
                                        )?;
                                    }
                                    let pending = self.pending_definitions.remove(&name);
                                    self.alloc_heap(name.len().saturating_add(32))?;
                                    self.custom_elements.insert(name.clone(), ctor.clone());
                                    if let ScriptValue::Function(class) = ctor {
                                        self.custom_element_names
                                            .entry(class)
                                            .or_insert_with(|| name.clone());
                                    }
                                    for id in doc.elements_by_tag_name(&name) {
                                        self.step_fuel(fuel)?;
                                        self.react_element(doc, id, false, fuel, call_depth)?;
                                    }
                                    if let Some(id) = pending {
                                        self.settle_promise(id, true, ctor)?;
                                    }
                                }
                            }
                            Ok((ScriptValue::Undefined, None))
                        }
                        "get" => {
                            let name = args
                                .first()
                                .map(ScriptValue::to_js_string)
                                .unwrap_or_default();
                            Ok((
                                self.custom_elements
                                    .get(&name)
                                    .cloned()
                                    .unwrap_or(ScriptValue::Undefined),
                                None,
                            ))
                        }
                        "whenDefined" => {
                            let name = args
                                .first()
                                .map(ScriptValue::to_js_string)
                                .unwrap_or_default();
                            let pid = if let Some(ctor) = self.custom_elements.get(&name).cloned() {
                                self.alloc_promise(PromiseStatus::Fulfilled(ctor))?
                            } else if let Some(id) = self.pending_definitions.get(&name) {
                                *id
                            } else {
                                self.alloc_heap(name.len())?;
                                let id = self.alloc_promise(PromiseStatus::Pending)?;
                                self.pending_definitions.insert(name, id);
                                id
                            };
                            Ok((make_arena_promise_object(pid), None))
                        }
                        "upgrade" => {
                            if let Some(ScriptValue::Element(root)) = args.first() {
                                self.pending_elements.push((*root, true));
                            }
                            Ok((ScriptValue::Undefined, None))
                        }
                        _ => Ok((ScriptValue::Undefined, None)),
                    };
                }
                if method == "hasOwnProperty" || method == "propertyIsEnumerable" {
                    let key = args
                        .first()
                        .map(ScriptValue::to_js_string)
                        .unwrap_or_default();
                    let found = if host_object_tag(&pairs) == Some("fn_prototype") {
                        host_usize_field(&pairs, "__lumen_fn_id").is_some_and(|id| {
                            self.fn_prototype_raw_property(id, &key).is_some()
                                || self.prototype_has_own(id, &key)
                        })
                    } else if host_object_tag(&pairs) == Some("instance") {
                        host_usize_field(&pairs, "__lumen_instance_id")
                            .and_then(|id| self.instances.get(id))
                            .is_some_and(|st| st.fields.iter().any(|(k, _)| k == &key))
                    } else {
                        pairs
                            .iter()
                            .any(|(k, _)| !k.starts_with("__lumen_") && k == &key)
                    };
                    return Ok((ScriptValue::Bool(found), None));
                }
                if let Some(value) = intl::call_method(&pairs, method, &args) {
                    return Ok((value, None));
                }
                if method == "dispatchEvent" && dispatches_at_document_root(&pairs) {
                    let root = doc.root();
                    let res = self.dispatch_script_event(
                        doc,
                        root,
                        &args,
                        fuel,
                        call_depth,
                        event_state,
                    )?;
                    return Ok((res, None));
                }
                let mut args = args;
                if method == "stringify" && host_object_tag(&pairs) == Some("json") {
                    if let Some(first) = args.first_mut() {
                        *first = self.json_ready(doc, first, fuel, call_depth, 0)?;
                    }
                }
                if let Some(res) = call_host_object_method(
                    self,
                    doc,
                    &pairs,
                    method,
                    args.clone(),
                    event_state.as_deref_mut(),
                )
                .map_err(json_error_to_abort)?
                {
                    return Ok((res, None));
                }
                let host_property = get_host_object_property(self, doc, &pairs, method)?;
                let own_property = pairs
                    .iter()
                    .find(|(key, _)| key == method)
                    .map(|(_, value)| value);
                if let Some(ScriptValue::Function(fn_id)) = host_property
                    .as_ref()
                    .filter(|value| matches!(value, ScriptValue::Function(_)))
                    .or(own_property)
                {
                    let res = self.call_user_fn_with_this(
                        doc,
                        *fn_id,
                        args,
                        Some(ScriptValue::Object(pairs)),
                        fuel,
                        call_depth,
                        event_state,
                    )?;
                    return Ok((res, None));
                }
                // An accessor on the prototype or the object that returns the method (zod
                // installs lazily bound methods as getters on the class prototype).
                if let Some(stored) = host_property
                    .as_ref()
                    .or(own_property)
                    .filter(|value| accessors::accessor_parts(value).is_some())
                    .cloned()
                {
                    let receiver = ScriptValue::Object(pairs);
                    let value = self.resolve_accessor_read(
                        doc,
                        &receiver,
                        stored,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?;
                    if let ScriptValue::Function(fn_id) = value {
                        let res = self.call_user_fn_with_this(
                            doc,
                            fn_id,
                            args,
                            Some(receiver),
                            fuel,
                            call_depth,
                            event_state,
                        )?;
                        return Ok((res, None));
                    }
                    return Err(EvalAbort::Lumen(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_TYPE_ERROR",
                        format!(
                            "method '{method}' is not a function (its getter returned {}) {}",
                            value.type_of(),
                            self.describe_origin()
                        ),
                    )));
                }
                if host_property.is_none() && own_property.is_none() {
                    if let ScriptValue::Function(fn_id) = self.object_prototype_member(method) {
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
                }
                let receiver_kind = match host_object_tag(&pairs) {
                    Some("instance") => "instance".to_string(),
                    Some("fn_prototype") => "function prototype".to_string(),
                    Some(tag) => format!("host object '{tag}'"),
                    None => "plain object".to_string(),
                };
                let host_type = host_property
                    .as_ref()
                    .map_or("missing", ScriptValue::type_of);
                let own_type = own_property.map_or("missing", ScriptValue::type_of);
                Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    format!(
                        "method '{method}' not found on object (receiver {receiver_kind}; host or prototype property {host_type}; stored property {own_type}) {}",
                        self.describe_origin()
                    ),
                )))
            }
            ScriptValue::Array(array) => {
                // An own property (`chunks.push = callback`, as webpack's chunk loading does)
                // or a method scripts added to `Array.prototype` comes before the native one.
                let custom = array
                    .named_property(method)
                    .or_else(|| {
                        self.fn_prototype_raw_property(self.host_fns.array, method)
                            .filter(|v| matches!(v, ScriptValue::Function(id) if !matches!(self.functions.get(*id), Some(CallableFn::Host(HostBuiltin::ArrayMethod(_))))))
                    });
                if let Some(ScriptValue::Function(fn_id)) = custom {
                    let result = self.call_fn_with_this(
                        doc,
                        fn_id,
                        args,
                        Some(ScriptValue::Array(array)),
                        fuel,
                        call_depth,
                        event_state,
                    )?;
                    return Ok((result, None));
                }
                self.call_array_method(doc, array, method, args, fuel, call_depth, event_state)
            }
            ScriptValue::String(s) => match method {
                "hasOwnProperty" | "propertyIsEnumerable" => {
                    let key = args
                        .first()
                        .map(ScriptValue::to_js_string)
                        .unwrap_or_default();
                    let found = key == "length"
                        || key
                            .parse::<usize>()
                            .is_ok_and(|idx| idx < s.chars().count());
                    Ok((ScriptValue::Bool(found), None))
                }
                "trim" => {
                    let res = s.trim().to_string();
                    self.ensure_heap_room(res.len())?;
                    Ok((ScriptValue::String(res), None))
                }
                "toUpperCase" => {
                    let res = s.to_uppercase();
                    self.ensure_heap_room(res.len())?;
                    Ok((ScriptValue::String(res), None))
                }
                "toLowerCase" => {
                    let res = s.to_lowercase();
                    self.ensure_heap_room(res.len())?;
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
                    let parts: Vec<ScriptValue> =
                        if let Some(ScriptValue::Object(re_pairs)) = args.first() {
                            if host_object_tag(re_pairs) == Some("regexp") {
                                let (pat, flags) = extract_regexp_parts(re_pairs);
                                regex_split(&pat, &flags, &s, DEFAULT_REGEX_STEPS)
                                    .unwrap_or_else(|()| vec![Some(s.clone())])
                                    .into_iter()
                                    .map(|part| {
                                        part.map_or(ScriptValue::Undefined, ScriptValue::String)
                                    })
                                    .collect()
                            } else {
                                let sep = ScriptValue::Object(re_pairs.clone()).to_js_string();
                                s.split(&sep)
                                    .map(|part| ScriptValue::String(part.to_string()))
                                    .collect()
                            }
                        } else {
                            let sep = args
                                .first()
                                .map(ScriptValue::to_js_string)
                                .unwrap_or_default();
                            if sep.is_empty() {
                                s.chars()
                                    .map(|c| ScriptValue::String(c.to_string()))
                                    .collect()
                            } else {
                                s.split(&sep)
                                    .map(|part| ScriptValue::String(part.to_string()))
                                    .collect()
                            }
                        };
                    self.charge_array_bytes(&parts)?;
                    Ok((ScriptValue::Array(JsArray::from(parts)), None))
                }
                "replace" | "replaceAll" => {
                    let out = self.string_replace(
                        doc,
                        &s,
                        &args,
                        method == "replaceAll",
                        fuel,
                        call_depth,
                        event_state,
                    )?;
                    Ok((ScriptValue::String(out), None))
                }
                "match" => {
                    let (pat, flags) = match args.first() {
                        Some(ScriptValue::Object(re_pairs))
                            if host_object_tag(re_pairs) == Some("regexp") =>
                        {
                            extract_regexp_parts(re_pairs)
                        }
                        Some(v) => (v.to_js_string(), String::new()),
                        None => (String::new(), String::new()),
                    };
                    if !flags.contains('g') {
                        return Ok((self.match_with_groups(&pat, &flags, &s)?, None));
                    }
                    let hits =
                        regex_match_all(&pat, &flags, &s, DEFAULT_REGEX_STEPS).unwrap_or_default();
                    if hits.is_empty() {
                        Ok((ScriptValue::Null, None))
                    } else {
                        let arr: Vec<ScriptValue> =
                            hits.into_iter().map(ScriptValue::String).collect();
                        self.charge_array_bytes(&arr)?;
                        Ok((ScriptValue::Array(JsArray::from(arr)), None))
                    }
                }
                "search" => {
                    let (pat, flags) = match args.first() {
                        Some(ScriptValue::Object(re_pairs))
                            if host_object_tag(re_pairs) == Some("regexp") =>
                        {
                            extract_regexp_parts(re_pairs)
                        }
                        Some(v) => (v.to_js_string(), String::new()),
                        None => (String::new(), String::new()),
                    };
                    let idx = regex_find_chars(&pat, &flags, &s, 0, DEFAULT_REGEX_STEPS)
                        .unwrap_or(None)
                        .map_or(-1.0, |(start, _)| start as f64);
                    Ok((ScriptValue::Number(idx), None))
                }
                "indexOf" => {
                    let needle = args
                        .first()
                        .map(ScriptValue::to_js_string)
                        .unwrap_or_default();
                    let from = args
                        .get(1)
                        .map_or(0usize, |v| v.to_number().max(0.0) as usize);
                    Ok((ScriptValue::Number(str_index_of(&s, &needle, from)), None))
                }
                "lastIndexOf" => {
                    let needle = args
                        .first()
                        .map(ScriptValue::to_js_string)
                        .unwrap_or_default();
                    Ok((ScriptValue::Number(str_last_index_of(&s, &needle)), None))
                }
                "charAt" => {
                    let idx = args
                        .first()
                        .map_or(0usize, |v| v.to_number().max(0.0) as usize);
                    let ch = self
                        .str_char_at_cached(&s, idx)
                        .map_or_else(String::new, |c| c.to_string());
                    Ok((ScriptValue::String(ch), None))
                }
                "charCodeAt" => {
                    let idx = args
                        .first()
                        .map_or(0usize, |v| v.to_number().max(0.0) as usize);
                    let code = self
                        .str_char_at_cached(&s, idx)
                        .map_or(f64::NAN, |c| f64::from(c as u32));
                    Ok((ScriptValue::Number(code), None))
                }
                "substring" => {
                    let len = self.str_char_len_cached(&s);
                    let a = args
                        .first()
                        .map_or(0usize, |v| v.to_number().max(0.0) as usize)
                        .min(len);
                    let b = args
                        .get(1)
                        .map_or(len, |v| v.to_number().max(0.0) as usize)
                        .min(len);
                    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                    let res = self.str_slice_chars_cached(&s, lo, hi);
                    self.ensure_heap_room(res.len())?;
                    Ok((ScriptValue::String(res), None))
                }
                "substr" => {
                    let char_len = self.str_char_len_cached(&s);
                    let len = char_len as isize;
                    let raw_start = args.first().map_or(0, |v| v.to_number() as isize);
                    let start = resolve_slice_index(raw_start, len);
                    let count = args
                        .get(1)
                        .map_or(char_len, |v| v.to_number().max(0.0) as usize);
                    let end = start.saturating_add(count).min(char_len);
                    let res = self.str_slice_chars_cached(&s, start, end);
                    self.ensure_heap_room(res.len())?;
                    Ok((ScriptValue::String(res), None))
                }
                "repeat" => {
                    let n = args
                        .first()
                        .map_or(0usize, |v| v.to_number().max(0.0) as usize)
                        .min(10_000);
                    let res = s.repeat(n);
                    self.ensure_heap_room(res.len())?;
                    Ok((ScriptValue::String(res), None))
                }
                "slice" => {
                    let len = self.str_char_len_cached(&s) as isize;
                    let raw_start = args.first().map_or(0, |v| v.to_number() as isize);
                    let raw_end = args.get(1).map_or(len, |v| v.to_number() as isize);
                    let start = resolve_slice_index(raw_start, len);
                    let end = resolve_slice_index(raw_end, len);
                    let res = self.str_slice_chars_cached(&s, start, end);
                    self.ensure_heap_room(res.len())?;
                    Ok((ScriptValue::String(res), None))
                }
                "codePointAt" => {
                    let idx = args.first().map_or(0.0, ScriptValue::to_number);
                    if idx.is_nan() || idx < 0.0 {
                        Ok((ScriptValue::Undefined, None))
                    } else {
                        let out = self
                            .str_char_at_cached(&s, idx.trunc() as usize)
                            .map_or(ScriptValue::Undefined, |c| {
                                ScriptValue::Number(f64::from(c as u32))
                            });
                        Ok((out, None))
                    }
                }
                "trimStart" | "trimLeft" => {
                    let res = s.trim_start().to_string();
                    self.ensure_heap_room(res.len())?;
                    Ok((ScriptValue::String(res), None))
                }
                "trimEnd" | "trimRight" => {
                    let res = s.trim_end().to_string();
                    self.ensure_heap_room(res.len())?;
                    Ok((ScriptValue::String(res), None))
                }
                "padStart" | "padEnd" => {
                    let target_len = args
                        .first()
                        .map_or(0usize, |v| v.to_number().max(0.0) as usize)
                        .min(65_536);
                    let cur_len = self.str_char_len_cached(&s);
                    if target_len <= cur_len {
                        Ok((ScriptValue::String(s), None))
                    } else {
                        let pad_str = args
                            .get(1)
                            .filter(|v| !matches!(v, ScriptValue::Undefined))
                            .map_or_else(|| " ".to_string(), ScriptValue::to_js_string);
                        if pad_str.is_empty() {
                            Ok((ScriptValue::String(s), None))
                        } else {
                            let needed = target_len - cur_len;
                            let pad: String = pad_str.chars().cycle().take(needed).collect();
                            let res = if method == "padStart" {
                                format!("{pad}{s}")
                            } else {
                                format!("{s}{pad}")
                            };
                            self.ensure_heap_room(res.len())?;
                            Ok((ScriptValue::String(res), None))
                        }
                    }
                }
                "concat" => {
                    let mut res = s;
                    for a in &args {
                        res.push_str(&a.to_js_string());
                    }
                    self.ensure_heap_room(res.len())?;
                    Ok((ScriptValue::String(res), None))
                }
                "localeCompare" => {
                    let other = args
                        .first()
                        .map_or_else(String::new, ScriptValue::to_js_string);
                    let cmp = match s.cmp(&other) {
                        std::cmp::Ordering::Less => -1.0,
                        std::cmp::Ordering::Equal => 0.0,
                        std::cmp::Ordering::Greater => 1.0,
                    };
                    Ok((ScriptValue::Number(cmp), None))
                }
                "normalize" | "toString" | "valueOf" => Ok((ScriptValue::String(s), None)),
                "at" => {
                    let len = self.str_char_len_cached(&s) as isize;
                    let idx = args.first().map_or(0isize, |v| v.to_number() as isize);
                    let resolved = if idx < 0 { len + idx } else { idx };
                    if resolved >= 0 && resolved < len {
                        Ok((
                            self.str_char_at_cached(&s, resolved as usize)
                                .map_or(ScriptValue::Undefined, |c| {
                                    ScriptValue::String(c.to_string())
                                }),
                            None,
                        ))
                    } else {
                        Ok((ScriptValue::Undefined, None))
                    }
                }
                _ => Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    format!(
                        "unknown string method '{method}' (str len {}) {}",
                        s.len(),
                        self.describe_origin()
                    ),
                ))),
            },
            ScriptValue::Number(n) => match method {
                "toString" => {
                    let radix = args
                        .first()
                        .map_or(10u32, |v| (v.to_number() as u32).clamp(2, 36));
                    let s = if radix == 10 {
                        ScriptValue::Number(n).to_js_string()
                    } else if n.is_finite() {
                        format_int_radix(n.trunc() as i64, radix)
                    } else {
                        ScriptValue::Number(n).to_js_string()
                    };
                    self.ensure_heap_room(s.len())?;
                    Ok((ScriptValue::String(s), None))
                }
                "toFixed" => {
                    let digits = args
                        .first()
                        .map_or(0usize, |v| (v.to_number().max(0.0) as usize).min(100));
                    let s = crate::numconv::to_fixed(n, digits);
                    self.ensure_heap_room(s.len())?;
                    Ok((ScriptValue::String(s), None))
                }
                "valueOf" => Ok((ScriptValue::Number(n), None)),
                "toPrecision" | "toExponential" => {
                    let arg = args
                        .first()
                        .filter(|v| !matches!(v, ScriptValue::Undefined))
                        .map(ScriptValue::to_number);
                    let out = if method == "toPrecision" {
                        crate::numconv::to_precision(n, arg)
                    } else {
                        crate::numconv::to_exponential(n, arg)
                    };
                    match out {
                        Some(text) => Ok((ScriptValue::String(text), None)),
                        None => Err(EvalAbort::Lumen(record(
                            ErrorTier::Medium,
                            Subsystem::Script,
                            "SCRIPT_RANGE_ERROR",
                            format!(
                                "{method}() argument must be between 0 and 100 {}",
                                self.describe_origin()
                            ),
                        ))),
                    }
                }
                "toLocaleString" => {
                    let s = ScriptValue::Number(n).to_js_string();
                    Ok((ScriptValue::String(s), None))
                }
                _ => Ok((ScriptValue::Undefined, None)),
            },
            ScriptValue::Bool(b) => match method {
                "toString" => Ok((
                    ScriptValue::String(if b { "true" } else { "false" }.to_string()),
                    None,
                )),
                "valueOf" => Ok((ScriptValue::Bool(b), None)),
                _ => Ok((ScriptValue::Undefined, None)),
            },
            other => Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                format!(
                    "cannot call method '{}' on non-object value ({}) {}",
                    truncate_chars(method, 64),
                    other.type_of(),
                    self.describe_origin()
                ),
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

    /// Calls a function. While a script function runs, the offset of its body stays on
    /// `active_origins`, so errors can say where they happened.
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
        let active = self.active_origins.len();
        let result =
            self.call_fn_with_this(doc, fn_id, args, this_val, fuel, call_depth, event_state);
        self.active_origins.truncate(active);
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn call_fn_with_this(
        &mut self,
        doc: &mut Document,
        fn_id: usize,
        args: Vec<ScriptValue>,
        this_val: Option<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let next_depth = call_depth.saturating_add(1);
        self.check_call_depth(next_depth)?;

        let Some(func) = self.functions.get(fn_id).cloned() else {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                "referenced function does not exist",
            )));
        };
        if matches!(func, CallableFn::Host(HostBuiltin::Collected)) {
            return Err(EvalAbort::Lumen(self.collected_function_error(fn_id)));
        }

        let (params, body, captured, is_async, fn_super_class) = match func {
            CallableFn::Host(builtin) => {
                return match builtin {
                    HostBuiltin::Collected => {
                        Err(EvalAbort::Lumen(self.collected_function_error(fn_id)))
                    }
                    HostBuiltin::Url => {
                        let mut resolved_args = args;
                        for arg in &mut resolved_args {
                            if matches!(arg, ScriptValue::Object(_) | ScriptValue::ObjectRef(_)) {
                                let is_url_or_loc = matches!(
                                    arg,
                                    ScriptValue::Object(pairs)
                                        if matches!(host_object_tag(pairs), Some("url" | "location"))
                                );
                                if !is_url_or_loc {
                                    if let Ok(ScriptValue::Function(fn_id)) = self
                                        .read_script_property(
                                            doc,
                                            arg,
                                            &ReceiverKey::Named("toString"),
                                            fuel,
                                            call_depth,
                                            event_state.as_deref_mut(),
                                        )
                                    {
                                        if fn_id != self.host_fns.obj_to_string {
                                            if let Ok(str_val) = self.call_fn_with_this(
                                                doc,
                                                fn_id,
                                                Vec::new(),
                                                Some(arg.clone()),
                                                fuel,
                                                call_depth,
                                                event_state.as_deref_mut(),
                                            ) {
                                                *arg = str_val;
                                            }
                                        } else if let Ok(ScriptValue::String(href)) = self
                                            .read_script_property(
                                                doc,
                                                arg,
                                                &ReceiverKey::Named("href"),
                                                fuel,
                                                call_depth,
                                                event_state.as_deref_mut(),
                                            )
                                        {
                                            *arg = ScriptValue::String(href);
                                        }
                                    }
                                }
                            }
                        }
                        match construct_url(self, &resolved_args) {
                            Ok(v) => Ok(v),
                            Err(mut err) => {
                                err.message =
                                    format!("{} ({})", err.message, self.describe_origin());
                                Err(EvalAbort::Lumen(err))
                            }
                        }
                    }
                    HostBuiltin::UrlSearchParams => Ok(construct_url_search_params(self, &args)?),
                    HostBuiltin::MutationObserver => Ok(construct_mutation_observer(self, &args)?),
                    HostBuiltin::Proxy => {
                        let target = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                        let handler = args.get(1).cloned().unwrap_or(ScriptValue::Undefined);
                        let is_obj = |v: &ScriptValue| {
                            matches!(
                                v,
                                ScriptValue::Object(_)
                                    | ScriptValue::ObjectRef(_)
                                    | ScriptValue::Array(_)
                                    | ScriptValue::Function(_)
                            )
                        };
                        if !is_obj(&target) || !is_obj(&handler) {
                            return Err(EvalAbort::Lumen(record(
                                ErrorTier::Medium,
                                Subsystem::Script,
                                "SCRIPT_TYPE_ERROR",
                                "Cannot create proxy with a non-object as target or handler",
                            )));
                        }
                        self.alloc_heap(48)?;
                        let id = self.proxies.len();
                        self.proxies.push((target, handler));
                        Ok(ScriptValue::Object(vec![
                            (
                                "__lumen_kind".to_string(),
                                ScriptValue::String("proxy".to_string()),
                            ),
                            (
                                "__lumen_proxy_id".to_string(),
                                ScriptValue::Number(id as f64),
                            ),
                        ]))
                    }
                    HostBuiltin::Promise => {
                        self.builtin_promise(doc, &args, fuel, next_depth, event_state)
                    }
                    HostBuiltin::PromiseResolve(pid) => {
                        let val = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                        self.resolve_promise_with(pid, val)?;
                        Ok(ScriptValue::Undefined)
                    }
                    HostBuiltin::CombinatorSlot(state, index, mode) => {
                        let val = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                        self.combinator_slot(state, index, mode, val)?;
                        Ok(ScriptValue::Undefined)
                    }
                    HostBuiltin::PromiseReject(pid) => {
                        let err = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                        self.settle_promise(pid, false, err)?;
                        Ok(ScriptValue::Undefined)
                    }
                    HostBuiltin::SetTimeout => Ok(self.schedule_timer(&args, false)?),
                    HostBuiltin::SetInterval => Ok(self.schedule_timer(&args, true)?),
                    HostBuiltin::ClearTimeout | HostBuiltin::CancelAnimationFrame => {
                        Ok(self.builtin_clear_timer(&args))
                    }
                    HostBuiltin::QueueMicrotask => {
                        let Some(ScriptValue::Function(cb_id)) = args.first() else {
                            return Err(EvalAbort::Lumen(record(
                                ErrorTier::Medium,
                                Subsystem::Script,
                                "SCRIPT_TYPE_ERROR",
                                "queueMicrotask requires a function callback",
                            )));
                        };
                        let child_id = self.alloc_promise(PromiseStatus::Pending)?;
                        self.enqueue_microtask(Microtask {
                            reaction: PromiseReaction {
                                on_fulfilled: Some(*cb_id),
                                on_rejected: None,
                                on_finally: None,
                                child_promise_id: child_id,
                            },
                            settled_ok: true,
                            settled_value: ScriptValue::Undefined,
                        })?;
                        Ok(ScriptValue::Undefined)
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
                    HostBuiltin::MathMethod(name) => Ok(call_math_method(name, &args)),
                    HostBuiltin::JsonParse => {
                        let raw = args
                            .first()
                            .map(ScriptValue::to_js_string)
                            .unwrap_or_default();
                        crate::dom_api::parse_json_value(self, &raw).map_err(json_error_to_abort)
                    }
                    HostBuiltin::JsonStringify => {
                        let target = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                        let target = self.json_ready(doc, &target, fuel, next_depth, 0)?;
                        Ok(crate::dom_api::stringify_json_value(self, &target)?)
                    }
                    HostBuiltin::GetComputedStyle => Ok(self.get_computed_style(doc, &args)?),
                    test @ (HostBuiltin::IsNaN | HostBuiltin::IsFinite) => {
                        let number = args.first().map_or(f64::NAN, |value| match value {
                            ScriptValue::Array(_) => {
                                ScriptValue::String(value.to_js_string()).to_number()
                            }
                            _ => value.to_number(),
                        });
                        let result = if matches!(test, HostBuiltin::IsNaN) {
                            number.is_nan()
                        } else {
                            number.is_finite()
                        };
                        Ok(ScriptValue::Bool(result))
                    }
                    HostBuiltin::GlobalFn("eval") => {
                        self.indirect_eval(doc, args.first(), fuel, next_depth)
                    }
                    HostBuiltin::GlobalFn("requestIdleCallback") => {
                        // Runs as a short timer, told it has a full idle period.
                        let callback = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                        let time_remaining = self.idle_time_remaining_fn();
                        let deadline = self.alloc_plain_object(vec![
                            ("didTimeout".to_string(), ScriptValue::Bool(false)),
                            ("timeRemaining".to_string(), time_remaining),
                        ])?;
                        Ok(self.schedule_timer(
                            &[callback, ScriptValue::Number(1.0), deadline],
                            false,
                        )?)
                    }
                    HostBuiltin::GlobalFn("cancelIdleCallback") => {
                        Ok(self.builtin_clear_timer(&args))
                    }
                    HostBuiltin::GlobalFn("structuredClone") => {
                        let value = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                        Ok(self.structured_clone(&value, 0)?)
                    }
                    HostBuiltin::GlobalFn(name) => {
                        Ok(call_global_builtin(self, name, &args)?
                            .unwrap_or(ScriptValue::Undefined))
                    }
                    HostBuiltin::ArrayMethod(name) => self
                        .invoke_array_method(
                            doc,
                            name,
                            this_val,
                            args,
                            fuel,
                            next_depth,
                            event_state,
                        )
                        .map(|(value, _)| value),
                    HostBuiltin::ThisMethod(name) => self
                        .call_method(
                            doc,
                            this_val.unwrap_or(ScriptValue::Undefined),
                            name,
                            args,
                            fuel,
                            next_depth,
                            event_state,
                        )
                        .map(|(value, _)| value),
                    HostBuiltin::PromiseStaticMethod(name) => self
                        .call_method(
                            doc,
                            ScriptValue::Function(self.host_fns.promise),
                            name,
                            args,
                            fuel,
                            next_depth,
                            event_state,
                        )
                        .map(|(value, _)| value),
                    HostBuiltin::CollectionMethod(name) => self
                        .call_method(
                            doc,
                            this_val.unwrap_or(ScriptValue::Undefined),
                            name,
                            args,
                            fuel,
                            next_depth,
                            event_state,
                        )
                        .map(|(value, _)| value),
                    HostBuiltin::StringStaticMethod(name) => self
                        .call_method(
                            doc,
                            ScriptValue::Function(self.host_fns.string),
                            name,
                            args,
                            fuel,
                            next_depth,
                            event_state,
                        )
                        .map(|(value, _)| value),
                    HostBuiltin::StringMethod(name) => {
                        let s = this_val.map_or_else(String::new, |v| v.to_js_string());
                        self.call_method(
                            doc,
                            ScriptValue::String(s),
                            name,
                            args,
                            fuel,
                            next_depth,
                            event_state,
                        )
                        .map(|(value, _)| value)
                    }
                    HostBuiltin::DateGetter(name) => {
                        if !matches!(&this_val, Some(ScriptValue::Object(pairs)) if host_object_tag(pairs) == Some("date"))
                        {
                            return Err(EvalAbort::Lumen(record(
                                ErrorTier::Medium,
                                Subsystem::Script,
                                "SCRIPT_TYPE_ERROR",
                                "Date getter requires a Date receiver",
                            )));
                        }
                        self.call_builtin_method(
                            doc,
                            this_val.unwrap_or(ScriptValue::Undefined),
                            name,
                            args,
                            fuel,
                            next_depth,
                            event_state,
                        )
                        .map(|(value, _)| value)
                    }
                    HostBuiltin::RegExpMethod(name) => {
                        let recv = this_val.unwrap_or(ScriptValue::Undefined);
                        self.call_method(doc, recv, name, args, fuel, next_depth, event_state)
                            .map(|(value, _)| value)
                    }
                    HostBuiltin::FunctionMethod(name) => {
                        let recv = this_val.unwrap_or(ScriptValue::Undefined);
                        self.call_method(doc, recv, name, args, fuel, next_depth, event_state)
                            .map(|(value, _)| value)
                    }
                    HostBuiltin::NumberStaticMethod(name) => self
                        .call_builtin_method(
                            doc,
                            ScriptValue::Function(self.host_fns.number),
                            name,
                            args,
                            fuel,
                            next_depth,
                            event_state,
                        )
                        .map(|(value, _)| value),
                    HostBuiltin::ArrayStaticMethod(name) => self
                        .call_builtin_method(
                            doc,
                            ScriptValue::Function(self.host_fns.array),
                            name,
                            args,
                            fuel,
                            next_depth,
                            event_state,
                        )
                        .map(|(value, _)| value),
                    HostBuiltin::ReflectMethod(name) => {
                        self.call_reflect_method(doc, name, args, fuel, next_depth, event_state)
                    }
                    HostBuiltin::ObjectStaticMethod(name) => self
                        .call_builtin_method(
                            doc,
                            ScriptValue::Function(self.host_fns.object),
                            name,
                            args,
                            fuel,
                            next_depth,
                            event_state,
                        )
                        .map(|(value, _)| value),
                    HostBuiltin::HistoryMethod(name) => {
                        Ok(crate::dom_api::call_history_method(self, name, &args)?)
                    }
                    HostBuiltin::RegistryMethod(name) => {
                        let Some(receiver @ ScriptValue::Object(_)) = this_val else {
                            return Err(EvalAbort::Lumen(record(
                                ErrorTier::Medium,
                                Subsystem::Script,
                                "SCRIPT_TYPE_ERROR",
                                "custom element method needs a registry",
                            )));
                        };
                        if !matches!(&receiver,ScriptValue::Object(p) if host_object_tag(p)==Some("custom_elements"))
                        {
                            return Err(EvalAbort::Lumen(record(
                                ErrorTier::Medium,
                                Subsystem::Script,
                                "SCRIPT_TYPE_ERROR",
                                "invalid custom element registry",
                            )));
                        }
                        // Straight to the native method: `call_method` would find a page
                        // wrapper stored under the same name and call it again.
                        let (value, _) = self.call_builtin_method(
                            doc,
                            receiver,
                            name,
                            args,
                            fuel,
                            next_depth,
                            event_state,
                        )?;
                        if self.has_pending_reactions() {
                            self.flush_elements(doc, fuel, next_depth)?;
                        }
                        Ok(value)
                    }
                    HostBuiltin::DomGetter(name) => {
                        let value = match this_val {
                            Some(ScriptValue::Element(node)) => {
                                get_element_property(self, doc, node, name)?
                            }
                            Some(ScriptValue::Object(pairs))
                                if host_object_tag(&pairs) == Some("document") =>
                            {
                                let root = doc.root();
                                get_element_property(self, doc, root, name)?
                            }
                            _ => ScriptValue::Undefined,
                        };
                        Ok(value)
                    }
                    HostBuiltin::DomSetter(name) => {
                        let val = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                        match this_val {
                            Some(ScriptValue::Element(node)) => {
                                set_element_property(self, doc, node, name, val)?;
                            }
                            Some(ScriptValue::Object(pairs))
                                if host_object_tag(&pairs) == Some("document") =>
                            {
                                let root = doc.root();
                                set_element_property(self, doc, root, name, val)?;
                            }
                            _ => {}
                        }
                        Ok(ScriptValue::Undefined)
                    }
                    HostBuiltin::DomMethod(name) => {
                        let value = match this_val {
                            // `EventTarget.prototype.dispatchEvent.call(window, event)`.
                            Some(ScriptValue::Object(pairs))
                                if name == "dispatchEvent"
                                    && dispatches_at_document_root(&pairs) =>
                            {
                                let root = doc.root();
                                return self.dispatch_script_event(
                                    doc,
                                    root,
                                    &args,
                                    fuel,
                                    call_depth,
                                    event_state,
                                );
                            }
                            Some(ScriptValue::Element(node)) if name == "dispatchEvent" => {
                                return self.dispatch_script_event(
                                    doc,
                                    node,
                                    &args,
                                    fuel,
                                    call_depth,
                                    event_state,
                                );
                            }
                            Some(ScriptValue::Object(pairs))
                                if host_object_tag(&pairs) == Some("document")
                                    && crate::dom_api::DOCUMENT_PROTOTYPE_METHODS
                                        .contains(&name) =>
                            {
                                crate::dom_api::call_document_method(self, doc, name, args)?
                            }
                            Some(ScriptValue::Object(pairs))
                                if host_object_tag(&pairs) == Some("document") =>
                            {
                                let root = doc.root();
                                call_element_method(self, doc, root, name, args)?
                            }
                            Some(ScriptValue::Element(node)) => {
                                call_element_method(self, doc, node, name, args)?
                            }
                            // `EventTarget.prototype.addEventListener.call(window, ...)`.
                            Some(ScriptValue::Object(pairs))
                                if matches!(
                                    name,
                                    "addEventListener" | "removeEventListener" | "dispatchEvent"
                                ) && matches!(
                                    host_object_tag(&pairs),
                                    Some("window" | "abort_signal" | "media_query_list")
                                ) =>
                            {
                                call_host_object_method(self, doc, &pairs, name, args, event_state)?
                                    .unwrap_or(ScriptValue::Undefined)
                            }
                            other => {
                                let receiver = match &other {
                                    None => "no receiver".to_string(),
                                    Some(ScriptValue::Object(pairs)) => host_object_tag(pairs)
                                        .map_or_else(
                                            || "a plain object".to_string(),
                                            |tag| format!("a {tag} host object"),
                                        ),
                                    Some(ScriptValue::Null) => "null".to_string(),
                                    Some(ScriptValue::ObjectRef(_)) => {
                                        "a script object that is not a node".to_string()
                                    }
                                    Some(value) => format!("a value of type {}", value.type_of()),
                                };
                                return Err(EvalAbort::Lumen(record(
                                    ErrorTier::Medium,
                                    Subsystem::Script,
                                    "SCRIPT_TYPE_ERROR",
                                    format!(
                                        "{name} called on an incompatible receiver ({receiver}) {}",
                                        self.describe_origin()
                                    ),
                                )));
                            }
                        };
                        // Custom element reactions run when a DOM method returns, however
                        // it was called (`Element.prototype.setAttribute.call(el, ...)`).
                        if self.has_pending_reactions() {
                            self.flush_elements(doc, fuel, next_depth)?;
                        }
                        Ok(value)
                    }
                    HostBuiltin::NodeMethod(name) => {
                        let node = match this_val {
                            Some(ScriptValue::Element(node)) => node,
                            Some(ScriptValue::Object(pairs))
                                if host_object_tag(&pairs) == Some("document") =>
                            {
                                doc.root()
                            }
                            _ => {
                                return Err(EvalAbort::Lumen(record(
                                    ErrorTier::Medium,
                                    Subsystem::Script,
                                    "SCRIPT_TYPE_ERROR",
                                    format!("{name} requires a DOM node receiver"),
                                )))
                            }
                        };
                        let value = call_element_method(self, doc, node, name, args)?;
                        if self.has_pending_reactions() {
                            self.flush_elements(doc, fuel, next_depth)?;
                        }
                        Ok(value)
                    }
                    HostBuiltin::NamedError(name) => Ok(ScriptValue::Object(vec![
                        ("name".to_string(), ScriptValue::String(name.to_string())),
                        (
                            "message".to_string(),
                            ScriptValue::String(
                                args.first()
                                    .map_or_else(String::new, ScriptValue::to_js_string),
                            ),
                        ),
                    ])),
                    HostBuiltin::MakeIterator => {
                        if let Some(ScriptValue::Object(ref pairs)) = this_val {
                            if host_object_tag(pairs) == Some("iterator") {
                                return Ok(this_val.unwrap_or(ScriptValue::Undefined));
                            }
                        }
                        let items = match &this_val {
                            Some(val) => self.extract_iterable_items(val)?,
                            None => Vec::new(),
                        };
                        let iter_id = self.iterator_new(items);
                        Ok(ScriptValue::Object(vec![
                            (
                                "__lumen_kind".to_string(),
                                ScriptValue::String("iterator".to_string()),
                            ),
                            (
                                "__lumen_iter_id".to_string(),
                                ScriptValue::Number(iter_id as f64),
                            ),
                        ]))
                    }
                    HostBuiltin::Number => {
                        let n = args.first().map_or(0.0, ScriptValue::to_number);
                        Ok(ScriptValue::Number(n))
                    }
                    HostBuiltin::Date => {
                        let ms = match args.first() {
                            None => current_epoch_ms(),
                            Some(v) => v.to_number(),
                        };
                        Ok(make_date_object(ms))
                    }
                    HostBuiltin::RegExp => {
                        let (pat, flags) = match args.first() {
                            Some(ScriptValue::Object(re_pairs))
                                if host_object_tag(re_pairs) == Some("regexp") =>
                            {
                                let (p, f) = extract_regexp_parts(re_pairs);
                                let override_f = args.get(1).map(ScriptValue::to_js_string);
                                (p, override_f.unwrap_or(f))
                            }
                            Some(v) => (
                                v.to_js_string(),
                                args.get(1)
                                    .map(ScriptValue::to_js_string)
                                    .unwrap_or_default(),
                            ),
                            None => (String::new(), String::new()),
                        };
                        self.alloc_heap(pat.len().saturating_add(flags.len()).saturating_add(48))?;
                        Ok(make_regexp_object(pat, flags))
                    }
                    HostBuiltin::Object
                        if fn_id == self.host_fns.html_element
                            && matches!(this_val, Some(ScriptValue::Element(_))) =>
                    {
                        Ok(this_val.unwrap_or(ScriptValue::Undefined))
                    }
                    HostBuiltin::Object if fn_id == self.host_fns.function => {
                        self.construct_function_from_source(doc, &args, fuel, next_depth)
                    }
                    HostBuiltin::Object if fn_id == self.host_fns.object => match args.first() {
                        // `Object(value)` returns objects and functions themselves.
                        Some(
                            v @ (ScriptValue::Object(_)
                            | ScriptValue::ObjectRef(_)
                            | ScriptValue::Function(_)
                            | ScriptValue::Array(_)
                            | ScriptValue::Element(_)),
                        ) => Ok(v.clone()),
                        _ => Ok(self.alloc_plain_object(Vec::new())?),
                    },
                    HostBuiltin::Object => match args.first() {
                        Some(v @ (ScriptValue::Object(_) | ScriptValue::ObjectRef(_))) => {
                            Ok(v.clone())
                        }
                        _ => Ok(self.alloc_plain_object(Vec::new())?),
                    },

                    HostBuiltin::Array => {
                        let items = if args.len() == 1 {
                            if let ScriptValue::Number(n) = args[0] {
                                let len = (n.max(0.0) as usize).min(65_536);
                                vec![ScriptValue::ArrayHole; len]
                            } else {
                                args
                            }
                        } else {
                            args
                        };
                        self.charge_array_bytes(&items)?;
                        Ok(ScriptValue::Array(JsArray::from(items)))
                    }
                    HostBuiltin::Symbol => {
                        let desc = args
                            .first()
                            .map(ScriptValue::to_js_string)
                            .unwrap_or_default();
                        let id = self.next_symbol_id;
                        self.next_symbol_id = self.next_symbol_id.saturating_add(1);
                        Ok(ScriptValue::String(format!("Symbol({desc}#{id})")))
                    }
                    HostBuiltin::Map | HostBuiltin::WeakMap => Ok(self.construct_map(&args)?),
                    HostBuiltin::Set | HostBuiltin::WeakSet => Ok(self.construct_set(&args)?),
                    HostBuiltin::Event => Ok(construct_event(self, &args, false)?),
                    HostBuiltin::CustomEvent => Ok(construct_event(self, &args, true)?),
                    HostBuiltin::AbortController => Ok(construct_abort_controller(self)?),
                    HostBuiltin::Image => Ok(ScriptValue::Object(vec![
                        (
                            "tagName".to_string(),
                            ScriptValue::String("IMG".to_string()),
                        ),
                        ("src".to_string(), ScriptValue::String(String::new())),
                        (
                            "width".to_string(),
                            args.first().cloned().unwrap_or(ScriptValue::Number(0.0)),
                        ),
                        (
                            "height".to_string(),
                            args.get(1).cloned().unwrap_or(ScriptValue::Number(0.0)),
                        ),
                        ("complete".to_string(), ScriptValue::Bool(false)),
                    ])),
                    HostBuiltin::XmlHttpRequest => Ok(self.construct_xhr()?),
                    HostBuiltin::Request => Ok(self.construct_request(&args)?),
                    HostBuiltin::Intl(kind) => {
                        let options = args
                            .get(1)
                            .and_then(|value| self.object_properties(value))
                            .map(<[(String, ScriptValue)]>::to_vec)
                            .unwrap_or_default();
                        Ok(intl::construct(kind, args.first(), &options))
                    }
                    HostBuiltin::Headers | HostBuiltin::FormData => Ok(self.construct_map(&[])?),
                    HostBuiltin::NoopObserver => Ok(ScriptValue::Object(vec![(
                        "__lumen_kind".to_string(),
                        ScriptValue::String("noop_observer".to_string()),
                    )])),
                    HostBuiltin::MessageChannel => Ok(self.construct_message_channel()?),
                    HostBuiltin::DomParser => Ok(ScriptValue::Object(vec![(
                        "__lumen_kind".to_string(),
                        ScriptValue::String("dom_parser".to_string()),
                    )])),
                    HostBuiltin::TextEncoder => Ok(ScriptValue::Object(vec![
                        (
                            "__lumen_kind".to_string(),
                            ScriptValue::String("text_encoder".to_string()),
                        ),
                        (
                            "encoding".to_string(),
                            ScriptValue::String("utf-8".to_string()),
                        ),
                    ])),
                    HostBuiltin::TextDecoder => Ok(ScriptValue::Object(vec![
                        (
                            "__lumen_kind".to_string(),
                            ScriptValue::String("text_decoder".to_string()),
                        ),
                        (
                            "encoding".to_string(),
                            ScriptValue::String(
                                args.first()
                                    .map(ScriptValue::to_js_string)
                                    .unwrap_or_else(|| "utf-8".to_string()),
                            ),
                        ),
                    ])),
                    HostBuiltin::ArrayBuffer => {
                        let byte_len = args
                            .first()
                            .map_or(0usize, |v| v.to_number().max(0.0) as usize)
                            .min(65_536);
                        Ok(ScriptValue::Object(vec![(
                            "byteLength".to_string(),
                            ScriptValue::Number(byte_len as f64),
                        )]))
                    }
                    HostBuiltin::ObjHasOwnProperty | HostBuiltin::ObjPropertyIsEnumerable => {
                        let key = args
                            .first()
                            .map(ScriptValue::to_js_string)
                            .unwrap_or_default();
                        // Built-in own properties that are not enumerable.
                        let hidden = matches!(builtin, HostBuiltin::ObjPropertyIsEnumerable)
                            && match this_val.as_ref() {
                                Some(ScriptValue::Array(_)) => key == "length",
                                Some(ScriptValue::Function(_)) => {
                                    matches!(key.as_str(), "length" | "name" | "prototype")
                                }
                                _ => false,
                            };
                        let found = !hidden
                            && match this_val.as_ref() {
                                Some(ScriptValue::Object(pairs)) => {
                                    if host_object_tag(pairs) == Some("instance") {
                                        host_usize_field(pairs, "__lumen_instance_id")
                                            .and_then(|id| self.instances.get(id))
                                            .is_some_and(|st| {
                                                st.fields.iter().any(|(k, _)| k == &key)
                                            })
                                    } else if host_object_tag(pairs) == Some("fn_prototype") {
                                        host_usize_field(pairs, "__lumen_fn_id")
                                            .is_some_and(|fid| self.prototype_has_own(fid, &key))
                                    } else {
                                        pairs
                                            .iter()
                                            .any(|(k, _)| !k.starts_with("__lumen_") && k == &key)
                                    }
                                }
                                Some(value @ ScriptValue::ObjectRef(_)) => {
                                    self.object_properties(value).is_some_and(|pairs| {
                                        pairs.iter().any(|(name, _)| name == &key)
                                    })
                                }
                                Some(ScriptValue::Array(items)) => {
                                    array_has_key(&items.items(), &key)
                                        || items.named_property(&key).is_some()
                                }
                                Some(ScriptValue::Function(id)) => self.function_has_own(*id, &key),
                                _ => false,
                            };
                        Ok(ScriptValue::Bool(found))
                    }
                    HostBuiltin::ObjIsPrototypeOf => {
                        let owner = match this_val.as_ref() {
                            Some(ScriptValue::Object(pairs))
                                if host_object_tag(pairs) == Some("fn_prototype") =>
                            {
                                host_usize_field(pairs, "__lumen_fn_id")
                            }
                            Some(ScriptValue::ObjectRef(obj_id)) => self
                                .fn_prototype_objects
                                .iter()
                                .find(|&(_, &oid)| oid == *obj_id)
                                .map(|(&fid, _)| fid),
                            _ => None,
                        };
                        let target = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                        if let Some(proto) = this_val.as_ref().filter(|p| self.is_data_prototype(p))
                        {
                            return Ok(ScriptValue::Bool(
                                self.data_prototype_chain_contains(&target, proto),
                            ));
                        }
                        let is_object = matches!(
                            target,
                            ScriptValue::Object(_)
                                | ScriptValue::ObjectRef(_)
                                | ScriptValue::Array(_)
                                | ScriptValue::Function(_)
                                | ScriptValue::Element(_)
                        );
                        match owner {
                            Some(fid) if is_object => Ok(self.eval_binary(
                                BinaryOp::Instanceof,
                                target,
                                ScriptValue::Function(fid),
                            )?),
                            _ => Ok(ScriptValue::Bool(false)),
                        }
                    }
                    HostBuiltin::ObjValueOf => {
                        Ok(this_val.clone().unwrap_or(ScriptValue::Undefined))
                    }
                    HostBuiltin::ObjToString | HostBuiltin::ObjToLocaleString => {
                        let tag = match this_val.as_ref() {
                            None | Some(ScriptValue::Undefined | ScriptValue::ArrayHole) => {
                                "[object Undefined]"
                            }
                            Some(ScriptValue::Null) => "[object Null]",
                            Some(ScriptValue::Bool(_)) => "[object Boolean]",
                            Some(ScriptValue::Number(_)) => "[object Number]",
                            Some(ScriptValue::String(_)) => "[object String]",
                            Some(ScriptValue::Array(_)) => "[object Array]",
                            Some(ScriptValue::Function(_)) => "[object Function]",
                            Some(ScriptValue::Object(pairs)) => match host_object_tag(pairs) {
                                Some("regexp") => "[object RegExp]",
                                Some("date") => "[object Date]",
                                Some("map") => "[object Map]",
                                Some("set") => "[object Set]",
                                Some("promise" | "arena_promise") => "[object Promise]",
                                _ => "[object Object]",
                            },
                            Some(ScriptValue::ObjectRef(_)) => "[object Object]",
                            Some(ScriptValue::Element(_)) => "[object HTMLElement]",
                        };
                        Ok(ScriptValue::String(tag.to_string()))
                    }
                    HostBuiltin::TypedArray(bits) => {
                        let items = match args.first() {
                            Some(ScriptValue::Number(n)) => {
                                let len = (n.max(0.0) as usize).min(65_536);
                                vec![ScriptValue::Number(0.0); len]
                            }
                            Some(ScriptValue::Array(arr)) => arr.snapshot(),
                            _ => Vec::new(),
                        };
                        self.charge_array_bytes(&items)?;
                        let arr: crate::array::JsArray = items.into();
                        arr.set_named_property(
                            crate::vm::random::TYPED_ARRAY_BITS_KEY,
                            ScriptValue::Number(f64::from(bits)),
                        );
                        Ok(ScriptValue::Array(arr))
                    }
                    HostBuiltin::CryptoGetRandomValues => {
                        crate::vm::random::get_random_values(args.first())
                    }
                    HostBuiltin::PortPostMessage => Ok(self.port_post_message(
                        this_val,
                        args.first().cloned().unwrap_or(ScriptValue::Undefined),
                    )?),
                    HostBuiltin::PortListener(remove) => {
                        Ok(self.port_listener(this_val, &args, remove))
                    }
                    HostBuiltin::PortNoop => Ok(ScriptValue::Undefined),
                    HostBuiltin::WindowListener(remove) => {
                        self.document_listener(doc, true, remove, &args)?;
                        Ok(ScriptValue::Undefined)
                    }
                    HostBuiltin::CssSupports => Ok(ScriptValue::Bool(css_supports(&args))),
                    HostBuiltin::IntlSupportedLocales => {
                        Ok(intl::supported_locales_of(args.first()))
                    }
                    HostBuiltin::PortDeliver => self.port_deliver(doc, &args, fuel, call_depth),
                    HostBuiltin::Xhr(method) => {
                        self.call_xhr_method(doc, method, this_val, &args, fuel, call_depth)
                    }
                    HostBuiltin::GeneratorRun => {
                        let body = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                        self.run_generator(doc, body, fuel, call_depth, event_state)
                    }
                    HostBuiltin::GeneratorYield(all) => {
                        let value = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                        let values = if all {
                            self.iterable_values(doc, &value, fuel, call_depth, event_state)?
                        } else {
                            vec![value]
                        };
                        self.generator_yield(values)
                    }
                    HostBuiltin::CryptoRandomUuid => {
                        Ok(ScriptValue::String(crate::vm::random::random_uuid()))
                    }
                    HostBuiltin::BigInt => crate::vm::random::approximate_bigint(args.first()),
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
            CallableFn::Bound {
                target,
                this_arg,
                bound_args,
            } => {
                let mut combined = bound_args;
                combined.extend(args);
                return self.call_user_fn_with_this(
                    doc,
                    target,
                    combined,
                    Some(this_arg),
                    fuel,
                    next_depth,
                    event_state,
                );
            }
            CallableFn::User {
                params,
                body,
                captured,
                is_async,
                super_class,
                origin,
            } => {
                self.active_origins.push(origin);
                (params, body, captured, is_async, super_class)
            }
        };

        let mut frame = HashMap::new();
        if let Some(tv) = this_val {
            frame.insert("this".to_string(), tv);
        }
        if let Some(target) = self.pending_new_target.take() {
            frame.insert(
                NEW_TARGET_BINDING.to_string(),
                ScriptValue::Function(target),
            );
        }
        frame.insert(
            "arguments".to_string(),
            ScriptValue::Array(JsArray::from(args.clone())),
        );
        for (idx, param) in params.iter().enumerate() {
            if let Some(rest) = param.strip_prefix("...") {
                let remaining = args
                    .get(idx..)
                    .map(<[ScriptValue]>::to_vec)
                    .unwrap_or_default();
                frame.insert(
                    rest.to_string(),
                    ScriptValue::Array(JsArray::from(remaining)),
                );
                break;
            }
            frame.insert(
                param.clone(),
                args.get(idx).cloned().unwrap_or(ScriptValue::Undefined),
            );
        }

        let prev_super = self.active_super_class;
        self.active_super_class = fn_super_class;
        let caller_scopes = self.scopes.split_off(1);
        self.scopes.extend(captured);
        crate::ast::visit_var_names(&body, |name| {
            frame
                .entry(name.to_owned())
                .or_insert(ScriptValue::Undefined);
        });
        self.scopes.push(Scope::new(frame));
        let exec_res = self.exec_stmt_list(doc, &body, fuel, next_depth, event_state, true);
        self.scopes.truncate(1);
        self.scopes.extend(caller_scopes);
        self.active_super_class = prev_super;

        let (cf, _) = match exec_res {
            // Inside an async function the error rejects its promise, as a throw would.
            Err(err) if is_async => match catchable_error_value(&err) {
                Some(value) => (ControlFlow::Throw(value), ScriptValue::Undefined),
                None => return Err(EvalAbort::Lumen(err)),
            },
            other => other?,
        };
        if is_async {
            let pid = match cf {
                ControlFlow::Return(val) => {
                    let pid = self.alloc_promise(PromiseStatus::Pending)?;
                    self.resolve_promise_with(pid, val)?;
                    pid
                }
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
            Err(EvalAbort::Lumen(e)) => match catchable_error_value(&e) {
                Some(value) => self.settle_promise(pid, false, value)?,
                None => return Err(EvalAbort::Lumen(e)),
            },
        }
        Ok(make_arena_promise_object(pid))
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_member_call(
        &mut self,
        doc: &mut Document,
        object: &Expr,
        key: ReceiverKey<'_, &Expr>,
        args: &[CallArg],
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let (receiver, location) =
            self.eval_method_receiver(doc, object, fuel, call_depth, event_state.as_deref_mut())?;

        let computed;
        let property = match key {
            ReceiverKey::Named(name) => name,
            ReceiverKey::Indexed(index) => {
                let value =
                    self.eval_expr(doc, index, fuel, call_depth, event_state.as_deref_mut())?;
                computed = value.to_js_string();
                if let ScriptValue::Array(items) = &receiver {
                    if let Ok(i) = computed.parse::<usize>() {
                        let function = items.items().get(i).cloned();
                        let values = self.eval_call_args(
                            doc,
                            args,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
                        if let Some(ScriptValue::Function(id)) = function {
                            return self.call_user_fn_with_this(
                                doc,
                                id,
                                values,
                                Some(receiver),
                                fuel,
                                call_depth,
                                event_state,
                            );
                        }
                        return Err(EvalAbort::Lumen(record(
                            ErrorTier::Medium,
                            Subsystem::Script,
                            "SCRIPT_TYPE_ERROR",
                            "array item is not callable",
                        )));
                    }
                }
                computed.as_str()
            }
        };

        // An extracted array method still updates the array used as its explicit receiver.
        if let Some((name, this_expr, remaining)) =
            self.explicit_array_call(&receiver, property, args)
        {
            let (target, location) = self.eval_method_receiver(
                doc,
                this_expr,
                fuel,
                call_depth,
                event_state.as_deref_mut(),
            )?;
            let mut args =
                self.eval_call_args(doc, remaining, fuel, call_depth, event_state.as_deref_mut())?;
            if property == "apply" {
                args = match args.first() {
                    Some(ScriptValue::Array(items)) => items
                        .items()
                        .iter()
                        .map(|value| value.array_item_value().clone())
                        .collect(),
                    None | Some(ScriptValue::Null | ScriptValue::Undefined) => Vec::new(),
                    _ => {
                        return Err(EvalAbort::Lumen(record(
                            ErrorTier::Medium,
                            Subsystem::Script,
                            "SCRIPT_TYPE_ERROR",
                            "Array method apply expects an array of arguments",
                        )))
                    }
                };
            }
            let (result, updated) = self.invoke_array_method(
                doc,
                name,
                Some(target),
                args,
                fuel,
                call_depth,
                event_state,
            )?;
            if let Some(updated) = updated {
                self.store_method_receiver(doc, location, updated)?;
            }
            return Ok(result);
        }

        let args = self.eval_call_args(doc, args, fuel, call_depth, event_state.as_deref_mut())?;
        let (result, updated) =
            match self.call_method(doc, receiver, property, args, fuel, call_depth, event_state) {
                Ok(res) => res,
                Err(EvalAbort::Lumen(mut err)) if err.code == "SCRIPT_TYPE_ERROR" => {
                    err.message = format!(
                        "{} (calling {}.{})",
                        err.message,
                        describe_expr(object, 4),
                        truncate_chars(property, 64)
                    );
                    return Err(EvalAbort::Lumen(err));
                }
                Err(err) => return Err(err),
            };
        if let Some(updated) = updated {
            self.store_method_receiver(doc, location, updated)?;
        }
        Ok(result)
    }

    fn explicit_array_call<'a>(
        &self,
        receiver: &ScriptValue,
        property: &str,
        args: &'a [CallArg],
    ) -> Option<(&'static str, &'a Expr, &'a [CallArg])> {
        let ScriptValue::Function(id) = receiver else {
            return None;
        };
        if !matches!(property, "call" | "apply") || self.function_property(*id, property).is_some()
        {
            return None;
        }
        let CallableFn::Host(HostBuiltin::ArrayMethod(name)) = self.functions.get(*id)? else {
            return None;
        };
        let (CallArg::Expr(this_expr), rest) = args.split_first()? else {
            return None;
        };
        Some((name, this_expr, rest))
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_property_descriptor(
        &mut self,
        doc: &mut Document,
        target: &mut ScriptValue,
        key: &str,
        descriptor: &ScriptValue,
    ) -> Result<(), EvalAbort> {
        if let ScriptValue::ObjectRef(id) = *target {
            // `enumerable` defaults to false for a new property and is kept for an old one.
            let flag = self
                .object_properties(descriptor)
                .and_then(|pairs| pairs.iter().find(|(k, _)| k == "enumerable"))
                .map(|(_, v)| v.is_truthy());
            let existed = self
                .plain_objects
                .get(id)
                .is_some_and(|pairs| pairs.iter().any(|(k, _)| k == key));
            match flag {
                Some(true) => self.forget_non_enumerable(id, key),
                Some(false) => self.mark_non_enumerable(id, key),
                None if !existed => self.mark_non_enumerable(id, key),
                None => {}
            }
        }
        let maybe_value = self
            .object_properties(descriptor)
            .and_then(|pairs| pairs.iter().find(|(name, _)| name == "value"))
            .map(|(_, value)| value.clone());
        let accessor_slot = |name: &str| {
            self.object_properties(descriptor)
                .and_then(|pairs| pairs.iter().find(|(k, _)| k == name))
                .and_then(|(_, v)| match v {
                    ScriptValue::Function(fid) => Some(*fid),
                    _ => None,
                })
        };
        let (getter, setter) = (accessor_slot("get"), accessor_slot("set"));
        // A `get` or `set` field makes an accessor descriptor even when it is `undefined`
        // (`{ get: undefined }` removes the getter); a field left out keeps the current one.
        let has_field = |name: &str| {
            self.object_properties(descriptor)
                .is_some_and(|pairs| pairs.iter().any(|(k, _)| k == name))
        };
        let (has_get, has_set) = (has_field("get"), has_field("set"));
        let value = if let Some(v) = maybe_value {
            Some(v)
        } else if !matches!(target, ScriptValue::Function(_)) && (has_get || has_set) {
            let (old_getter, old_setter) = self
                .own_property_entries(target)
                .and_then(|entries| entries.into_iter().find(|(k, _)| k == key))
                .and_then(|(_, current)| accessors::accessor_parts(&current))
                .unwrap_or((None, None));
            let getter = if has_get { getter } else { old_getter };
            let setter = if has_set { setter } else { old_setter };
            self.note_accessor_defined();
            Some(accessors::make_accessor(getter, setter))
        } else if matches!(target, ScriptValue::Function(_)) {
            let maybe_getter = self
                .object_properties(descriptor)
                .and_then(|pairs| pairs.iter().find(|(name, _)| name == "get"))
                .and_then(|(_, v)| match v {
                    ScriptValue::Function(fid) => Some(*fid),
                    _ => None,
                });
            let maybe_setter = self
                .object_properties(descriptor)
                .and_then(|pairs| pairs.iter().find(|(name, _)| name == "set"))
                .and_then(|(_, v)| match v {
                    ScriptValue::Function(fid) => Some(*fid),
                    _ => None,
                });
            if let (ScriptValue::Function(id), Some(setter)) = (&*target, maybe_setter) {
                self.alloc_heap(key.len().saturating_add(32))?;
                self.function_setters
                    .entry(*id)
                    .or_default()
                    .insert(key.to_owned(), setter);
                if let Some(data) = self.function_properties.get_mut(id) {
                    data.retain(|(name, _)| name != key);
                }
            }
            if let (ScriptValue::Function(id), Some(getter)) = (&*target, maybe_getter) {
                let flags = |name: &str| {
                    self.object_properties(descriptor)
                        .is_some_and(|pairs| pairs.iter().any(|(k, v)| k == name && v.is_truthy()))
                };
                let attrs = (getter, flags("enumerable"), flags("configurable"));
                self.alloc_heap(key.len().saturating_add(48))?;
                self.function_getters
                    .entry(*id)
                    .or_default()
                    .insert(key.to_owned(), attrs);
                if let Some(data) = self.function_properties.get_mut(id) {
                    data.retain(|(name, _)| name != key);
                }
            }
            None
        } else {
            None
        };
        let Some(value) = value else {
            return Ok(());
        };
        match target {
            ScriptValue::Function(id) => {
                if let Some(props) = self.function_getters.get_mut(id) {
                    props.remove(key);
                }
                self.set_function_property(*id, key, value)?;
            }
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("fn_prototype") => {
                set_host_object_property(self, doc, pairs, key, value)?;
            }
            ScriptValue::ObjectRef(id) => self.set_plain_property(*id, key, value)?,
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("instance") => {
                set_host_object_property(self, doc, pairs, key, value)?;
            }
            ScriptValue::Object(pairs)
                if host_object_tag(pairs) == Some("document")
                    && !crate::dom_api::is_inert_document(pairs) =>
            {
                self.set_document_own_property(doc, key, value)?;
            }
            ScriptValue::Object(pairs) => {
                if let Some((_, slot)) = pairs.iter_mut().find(|(name, _)| name == key) {
                    *slot = value;
                } else {
                    self.alloc_heap(key.len().saturating_add(estimate_value_bytes(&value)))?;
                    pairs.push((key.to_owned(), value));
                }
            }
            ScriptValue::Element(node) => self.define_node_property(doc, *node, key, value)?,
            _ => {}
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn invoke_array_method(
        &mut self,
        doc: &mut Document,
        name: &str,
        receiver: Option<ScriptValue>,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        let receiver = match receiver {
            Some(arr @ ScriptValue::Array(_)) => arr,
            Some(ScriptValue::String(s)) => {
                let items: Vec<ScriptValue> = s
                    .chars()
                    .map(|c| ScriptValue::String(c.to_string()))
                    .collect();
                self.charge_array_bytes(&items)?;
                ScriptValue::Array(JsArray::from(items))
            }
            Some(ref obj @ (ScriptValue::Object(_) | ScriptValue::ObjectRef(_))) => {
                let len = self
                    .get_member_value(doc, obj, "length")
                    .ok()
                    .map_or(0usize, |v| {
                        let n = v.to_number();
                        if n.is_finite() && n > 0.0 {
                            (n.trunc() as usize).min(65_536)
                        } else {
                            0
                        }
                    });
                let mut items = Vec::with_capacity(len);
                for idx in 0..len {
                    let key = idx.to_string();
                    let val = self
                        .get_member_value(doc, obj, &key)
                        .unwrap_or(ScriptValue::Undefined);
                    items.push(val);
                }
                self.charge_array_bytes(&items)?;
                ScriptValue::Array(JsArray::from(items))
            }
            _ => {
                return Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    format!("Array method '{name}' requires an array receiver"),
                )));
            }
        };
        // The native method itself (`Array.prototype.push.call(a)`, a bound `a.push`): never
        // an override stored on the array.
        if let ScriptValue::Array(array) = receiver {
            return self.call_array_method(doc, array, name, args, fuel, call_depth, event_state);
        }
        self.call_method(doc, receiver, name, args, fuel, call_depth, event_state)
    }

    fn read_script_property(
        &mut self,
        doc: &mut Document,
        obj: &ScriptValue,
        key: &ReceiverKey<'_>,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        if let ScriptValue::Object(pairs) = obj {
            if host_object_tag(pairs) == Some("proxy") {
                let computed;
                let name = match key {
                    ReceiverKey::Named(n) => *n,
                    ReceiverKey::Indexed(v) => {
                        computed = v.to_js_string();
                        &computed
                    }
                };
                return self.proxy_get(doc, obj, name, fuel, depth, event);
            }
        }
        if let ScriptValue::Function(id) = obj {
            if self.function_getters.contains_key(id) || self.function_parents.contains_key(id) {
                let computed;
                let name = match key {
                    ReceiverKey::Named(n) => *n,
                    ReceiverKey::Indexed(v) => {
                        computed = v.to_js_string();
                        &computed
                    }
                };
                if let Some(StaticMember::Getter(getter)) = self.static_member(*id, name) {
                    return self.call_user_fn_with_this(
                        doc,
                        getter,
                        Vec::new(),
                        Some(obj.clone()),
                        fuel,
                        depth,
                        event,
                    );
                }
            }
        }
        let value = match key {
            ReceiverKey::Named(name) => self.get_member_value(doc, obj, name)?,
            ReceiverKey::Indexed(index) => self.get_index_value(doc, obj, index)?,
        };
        if self.accessors_defined {
            return self.resolve_accessor_read(doc, obj, value, fuel, depth, event);
        }
        Ok(value)
    }

    fn eval_method_receiver<'a>(
        &mut self,
        doc: &mut Document,
        expr: &'a Expr,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(ScriptValue, Option<ReceiverLocation<'a>>), EvalAbort> {
        let (object, member, index) = match expr {
            Expr::Member { object, property } => (object, Some(property.as_str()), None),
            Expr::Index { object, index } => (object, None, Some(index)),
            _ => {
                let location = match expr {
                    Expr::Ident(name) => Some(ReceiverLocation::Binding(name)),
                    Expr::This => Some(ReceiverLocation::Binding("this")),
                    _ => None,
                };
                return Ok((
                    self.eval_expr(doc, expr, fuel, call_depth, event_state)?,
                    location,
                ));
            }
        };
        self.step_fuel(fuel)?;
        let (owner, outer) =
            self.eval_method_receiver(doc, object, fuel, call_depth, event_state.as_deref_mut())?;
        let key = if let Some(index) = index {
            ReceiverKey::Indexed(self.eval_expr(doc, index, fuel, call_depth, event_state)?)
        } else {
            ReceiverKey::Named(member.unwrap_or_default())
        };
        let value = self.read_script_property(doc, &owner, &key, fuel, call_depth, None)?;
        Ok((
            value,
            Some(ReceiverLocation::Property {
                owner,
                key,
                outer: outer.map(Box::new),
            }),
        ))
    }

    fn store_method_receiver(
        &mut self,
        doc: &mut Document,
        mut location: Option<ReceiverLocation<'_>>,
        mut updated: ScriptValue,
    ) -> Result<(), LumenError> {
        while let Some(target) = location {
            match target {
                ReceiverLocation::Binding(name) => {
                    self.assign_existing_or_global(name, updated)?;
                    return Ok(());
                }
                ReceiverLocation::Property { owner, key, outer } => {
                    let property = match &key {
                        ReceiverKey::Named(name) => std::borrow::Cow::Borrowed(*name),
                        ReceiverKey::Indexed(index) => {
                            std::borrow::Cow::Owned(index.to_js_string())
                        }
                    };
                    updated = match owner {
                        ScriptValue::Function(id) => {
                            return self.set_function_property(id, &property, updated);
                        }
                        ScriptValue::Element(node_id) => {
                            return set_element_property(self, doc, node_id, &property, updated);
                        }
                        ScriptValue::ObjectRef(id) => {
                            return self.set_plain_property(id, &property, updated);
                        }
                        ScriptValue::Object(mut pairs) => {
                            if set_host_object_property(
                                self,
                                doc,
                                &pairs,
                                &property,
                                updated.clone(),
                            )? {
                                return Ok(());
                            }
                            if let Some((_, slot)) =
                                pairs.iter_mut().find(|(name, _)| name == property.as_ref())
                            {
                                *slot = updated;
                            } else {
                                self.alloc_heap(
                                    property
                                        .len()
                                        .saturating_add(estimate_value_bytes(&updated)),
                                )?;
                                pairs.push((property.into_owned(), updated));
                            }
                            ScriptValue::Object(pairs)
                        }
                        ScriptValue::Array(items) => {
                            let ReceiverKey::Indexed(index) = key else {
                                return Ok(());
                            };
                            let index = index.to_number();
                            if !index.is_finite() || index < 0.0 {
                                return Ok(());
                            }
                            if let Some(slot) = items.items().get_mut(index as usize) {
                                *slot = updated;
                            }
                            // The array is shared, so the change is already visible to its holders.
                            return Ok(());
                        }
                        _ => return Ok(()),
                    };
                    location = outer.map(|location| *location);
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn write_back_expr(
        &mut self,
        doc: &mut Document,
        target: &Expr,
        updated: ScriptValue,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(), EvalAbort> {
        match target {
            Expr::Ident(name) => {
                self.assign_existing_or_global(name, updated)?;
                Ok(())
            }
            Expr::This => {
                self.assign_existing_or_global("this", updated)?;
                Ok(())
            }
            Expr::Member { object, property } => {
                let parent =
                    self.eval_expr(doc, object, fuel, call_depth, event_state.as_deref_mut())?;
                if let ScriptValue::ObjectRef(id) = parent {
                    self.set_plain_property(id, property, updated)?;
                } else if let ScriptValue::Object(mut pairs) = parent {
                    if !set_host_object_property(self, doc, &pairs, property, updated.clone())? {
                        if let Some((_, slot)) = pairs.iter_mut().find(|(k, _)| k == property) {
                            *slot = updated;
                        } else {
                            pairs.push((property.clone(), updated));
                        }
                        self.write_back_expr(
                            doc,
                            object,
                            ScriptValue::Object(pairs),
                            fuel,
                            call_depth,
                            event_state,
                        )?;
                    }
                }
                Ok(())
            }
            Expr::Index { object, index } => {
                let mut parent =
                    self.eval_expr(doc, object, fuel, call_depth, event_state.as_deref_mut())?;
                let idx_val =
                    self.eval_expr(doc, index, fuel, call_depth, event_state.as_deref_mut())?;
                match &mut parent {
                    ScriptValue::Array(items) => {
                        let idx_f = idx_val.to_number();
                        if idx_f >= 0.0 && idx_f.is_finite() {
                            if let Some(slot) = items.items().get_mut(idx_f as usize) {
                                *slot = updated;
                            }
                        }
                    }
                    ScriptValue::ObjectRef(id) => {
                        self.set_plain_property(*id, &idx_val.to_js_string(), updated)?;
                    }
                    ScriptValue::Object(pairs) => {
                        let key = idx_val.to_js_string();
                        if !set_host_object_property(self, doc, pairs, &key, updated.clone())? {
                            if let Some((_, slot)) = pairs.iter_mut().find(|(k, _)| k == &key) {
                                *slot = updated;
                            } else {
                                pairs.push((key, updated));
                            }
                            self.write_back_expr(
                                doc,
                                object,
                                parent,
                                fuel,
                                call_depth,
                                event_state,
                            )?;
                        }
                    }
                    _ => {}
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn capture_scopes(&mut self) -> Result<Vec<Scope>, LumenError> {
        let local_scopes = self.scopes.len().saturating_sub(1);
        let bytes = local_scopes
            .saturating_mul(std::mem::size_of::<Scope>())
            .saturating_add(32);
        self.alloc_heap(bytes)?;
        Ok(self.scopes.iter().skip(1).cloned().collect())
    }

    fn lookup_var(&self, name: &str) -> Option<ScriptValue> {
        self.scopes.iter().rev().find_map(|scope| scope.get(name))
    }

    /// Assigns to the nearest binding called `name`, or creates a global one. The new value is
    /// charged to the heap and owned by that binding's scope; the replaced value's charge is
    /// returned.
    fn assign_existing_or_global(
        &mut self,
        name: &str,
        mut value: ScriptValue,
    ) -> Result<(), LumenError> {
        let charged = estimate_value_bytes(&value);
        self.alloc_heap(charged)?;
        for index in (0..self.scopes.len()).rev() {
            let scope = self.scopes[index].clone();
            match scope.assign(name, value) {
                Ok(old) => {
                    scope.charge(charged, &self.heap_released);
                    let released = scope.uncharge(estimate_value_bytes(&old));
                    self.release_heap(released);
                    return Ok(());
                }
                Err(unassigned) => value = unassigned,
            }
        }
        // No binding anywhere: sloppy-mode assignment creates a global.
        self.alloc_heap(name.len())?;
        if let Some(global_scope) = self.scopes.first() {
            global_scope.insert(name.to_owned(), value);
        }
        Ok(())
    }

    fn execute_fetch_builtin(
        &mut self,
        doc: &mut Document,
        args: &[ScriptValue],
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let from_request = self.fetch_args_from_request(args);
        let args = from_request.as_deref().unwrap_or(args);
        let mut method = "GET".to_string();
        let mut req_headers: Vec<(String, String)> = Vec::new();
        let mut req_body: Option<String> = None;

        let mut signal = None;
        if let Some(init_pairs) = args.get(1).and_then(|value| self.object_properties(value)) {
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
                    ScriptValue::Object(_) | ScriptValue::ObjectRef(_) => {
                        let h_pairs = self.object_properties(h_val).unwrap_or_default();
                        if matches!(h_val, ScriptValue::Object(_))
                            && host_object_tag(h_pairs) == Some("headers")
                        {
                            if let Some((_, ScriptValue::Array(entries))) =
                                h_pairs.iter().find(|(k, _)| k == "__lumen_headers")
                            {
                                for entry in entries.snapshot() {
                                    if let ScriptValue::Array(kv) = entry {
                                        let kv = kv.items();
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
                        for entry in entries.snapshot() {
                            if let ScriptValue::Array(kv) = entry {
                                let kv = kv.items();
                                if let (Some(k), Some(v)) = (kv.first(), kv.get(1)) {
                                    req_headers.push((k.to_js_string(), v.to_js_string()));
                                }
                            }
                        }
                    }
                    _ => {}
                }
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
                    req_body = Some(body_str);
                }
            }
        }

        let header_bytes = req_headers
            .iter()
            .map(|(key, value)| key.len().saturating_add(value.len()).saturating_add(16))
            .fold(0usize, usize::saturating_add);
        self.alloc_heap(header_bytes)?;

        if let Some(body) = &req_body {
            self.alloc_heap(body.len())?;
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
        // A `data:` URL carries its body, so it is bounded like a response body.
        let (url_limit_kind, url_limit) = if trimmed
            .get(..5)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
        {
            (LimitKind::HttpBodyBytes, self.limits.max_http_body_bytes)
        } else {
            (LimitKind::UrlBytes, self.limits.max_url_bytes)
        };
        if let Err(violation) = check_limit(url_limit_kind, trimmed.len(), url_limit) {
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
                kind: ScriptFetchKind::Fetch,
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
        event_state: Option<&mut EventRuntimeState>,
        depth: usize,
    ) -> Result<(), EvalAbort> {
        self.bind_pattern_in_scope(
            doc,
            pattern,
            val,
            false,
            fuel,
            call_depth,
            event_state,
            depth,
        )
    }

    fn declare_undefined_for_kind(&self, name: &str, is_var: bool) {
        let target = if is_var {
            self.scopes
                .iter()
                .rev()
                .find(|s| !s.is_block())
                .or_else(|| self.scopes.first())
        } else {
            self.scopes.last()
        };
        if let Some(scope) = target {
            scope.declare_undefined(name);
        }
    }

    /// Binds `name` in the scope selected by `is_var`. `charged` is the heap already charged
    /// for the binding: the scope owns it from now on and returns it once no frame or closure
    /// can reach the scope. A replaced binding gives its own charge back immediately.
    fn insert_binding_for_kind(
        &mut self,
        name: String,
        val: ScriptValue,
        is_var: bool,
        charged: usize,
    ) {
        let target = if is_var {
            self.scopes
                .iter()
                .rev()
                .find(|s| !s.is_block())
                .or_else(|| self.scopes.first())
        } else {
            self.scopes.last()
        };
        let Some(scope) = target else {
            self.release_heap(charged);
            return;
        };
        let replaced_bytes = name.len();
        scope.charge(charged, &self.heap_released);
        if let Some(old) = scope.insert(name, val) {
            let released =
                scope.uncharge(replaced_bytes.saturating_add(estimate_value_bytes(&old)));
            self.release_heap(released);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_pattern_in_scope(
        &mut self,
        doc: &mut Document,
        pattern: &BindingPattern,
        val: ScriptValue,
        is_var: bool,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
        depth: usize,
    ) -> Result<(), EvalAbort> {
        let next_depth = depth.saturating_add(1);
        self.check_call_depth(next_depth)?;

        match pattern {
            BindingPattern::Ident(name) => {
                let charged = name.len().saturating_add(estimate_value_bytes(&val));
                self.alloc_heap(charged)?;
                self.insert_binding_for_kind(name.clone(), val, is_var, charged);
                Ok(())
            }
            BindingPattern::Target(target) => {
                self.eval_assign(
                    doc,
                    target,
                    AssignOp::Assign,
                    val,
                    fuel,
                    call_depth,
                    event_state,
                )?;
                Ok(())
            }
            BindingPattern::Array(elems) => {
                let items =
                    self.iterable_values(doc, &val, fuel, call_depth, event_state.as_deref_mut())?;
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
                            self.bind_pattern_in_scope(
                                doc,
                                rest_pat,
                                ScriptValue::Array(JsArray::from(rest_items)),
                                is_var,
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
                            self.bind_pattern_in_scope(
                                doc,
                                pattern,
                                bound,
                                is_var,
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
                            computed,
                            pattern,
                            default,
                        } => {
                            let key = match computed {
                                Some(expr) => self
                                    .eval_expr(
                                        doc,
                                        expr,
                                        fuel,
                                        call_depth,
                                        event_state.as_deref_mut(),
                                    )?
                                    .to_js_string(),
                                None => key.clone(),
                            };
                            consumed.push(key.clone());
                            let raw = self.get_member_value(doc, &val, &key)?;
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
                            self.bind_pattern_in_scope(
                                doc,
                                pattern,
                                bound,
                                is_var,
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
                            let rest = self.alloc_plain_object(rest_pairs)?;
                            self.insert_binding_for_kind(rest_name.clone(), rest, is_var, 0);
                        }
                        ObjectPatternProp::RestTarget(target) => {
                            let mut rest_pairs = Vec::new();
                            for (k, v) in self.extract_object_spread_pairs(&val) {
                                if !consumed.iter().any(|ck| ck == &k) {
                                    rest_pairs.push((k, v));
                                }
                            }
                            let rest = self.alloc_plain_object(rest_pairs)?;
                            self.eval_assign(
                                doc,
                                target,
                                AssignOp::Assign,
                                rest,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?;
                        }
                    }
                }
                Ok(())
            }
        }
    }

    /// Runs `exec`/`test` for a global or sticky regex: the search starts at `lastIndex`, which
    /// moves to the end of the match, or back to 0 when nothing matches. Returns the updated
    /// regex as the receiver to store, so `while ((m = re.exec(s)))` loops advance and end.
    fn exec_from_last_index(
        &mut self,
        mut pairs: Vec<(String, ScriptValue)>,
        pattern: &str,
        flags: &str,
        input: &str,
        test_only: bool,
    ) -> Result<(ScriptValue, Option<ScriptValue>), LumenError> {
        let last_index = pairs
            .iter()
            .find(|(k, _)| k == "lastIndex")
            .map_or(0.0, |(_, v)| v.to_number());
        let start = if last_index.is_finite() && last_index > 0.0 {
            last_index as usize
        } else {
            0
        };
        let (value, end) = self.match_with_groups_at(pattern, flags, input, start)?;
        let next_index = end.unwrap_or(0) as f64;
        if let Some((_, slot)) = pairs.iter_mut().find(|(k, _)| k == "lastIndex") {
            *slot = ScriptValue::Number(next_index);
        } else {
            pairs.push(("lastIndex".to_owned(), ScriptValue::Number(next_index)));
        }
        let result = if test_only {
            ScriptValue::Bool(end.is_some())
        } else {
            value
        };
        Ok((result, Some(ScriptValue::Object(pairs))))
    }

    fn match_with_groups(
        &mut self,
        pattern: &str,
        flags: &str,
        input: &str,
    ) -> Result<ScriptValue, LumenError> {
        Ok(self.match_with_groups_at(pattern, flags, input, 0)?.0)
    }

    /// Matches from character `start` and returns the captures (or `null`) with the match end.
    fn match_with_groups_at(
        &mut self,
        pattern: &str,
        flags: &str,
        input: &str,
        start: usize,
    ) -> Result<(ScriptValue, Option<usize>), LumenError> {
        let captures =
            crate::regex_lite::regex_captures_at(pattern, flags, input, start, DEFAULT_REGEX_STEPS)
                .map_err(|()| {
                    record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_REGEX_LIMIT",
                        format!(
                            "/{}/{flags} exceeded the regular expression parser or match \
                             budget on a {}-character input {}",
                            truncate_chars(pattern, 160),
                            input.chars().count(),
                            self.describe_origin()
                        ),
                    )
                })?;
        let Some(Some((_, match_end))) = captures.first().copied() else {
            return Ok((ScriptValue::Null, None));
        };
        // The result is temporary: it is charged to the heap when a script stores it.
        let chars: Vec<_> = input.chars().collect();
        let values = captures
            .into_iter()
            .map(|span| match span {
                Some((from, to)) => ScriptValue::String(chars[from..to].iter().collect()),
                None => ScriptValue::Undefined,
            })
            .collect();
        Ok((ScriptValue::Array(values), Some(match_end)))
    }

    fn extract_iterable_items(
        &mut self,
        val: &ScriptValue,
    ) -> Result<Vec<ScriptValue>, LumenError> {
        match val {
            ScriptValue::Array(items) => Ok(items
                .items()
                .iter()
                .map(|value| value.array_item_value().clone())
                .collect()),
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
                // An iterator (from a generator or `[Symbol.iterator]()`): what it has left.
                Some("iterator") => {
                    let Some((items, pos)) = host_usize_field(pairs, "__lumen_iter_id")
                        .and_then(|id| self.iterators.get_mut(id))
                    else {
                        return Ok(Vec::new());
                    };
                    let rest = items.get(*pos..).map(<[_]>::to_vec).unwrap_or_default();
                    *pos = items.len();
                    Ok(rest)
                }
                other => Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    format!(
                        "value is not iterable (object tag: {}) {}",
                        other.unwrap_or("none"),
                        self.describe_origin()
                    ),
                )),
            },
            ScriptValue::Null => Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                format!(
                    "value is not iterable (type: null) {}",
                    self.describe_origin()
                ),
            )),
            other => Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                format!(
                    "value is not iterable (type: {}) {}",
                    other.type_of(),
                    self.describe_origin()
                ),
            )),
        }
    }

    fn extract_object_spread_pairs(&self, val: &ScriptValue) -> Vec<(String, ScriptValue)> {
        match val {
            ScriptValue::ObjectRef(id) => self
                .plain_objects
                .get(*id)
                .into_iter()
                .flatten()
                .filter(|(key, _)| !crate::object::is_hidden_key(key))
                .filter(|(key, _)| !self.is_non_enumerable(*id, key))
                .cloned()
                .collect(),
            ScriptValue::Object(pairs) => {
                if host_object_tag(pairs) == Some("instance") {
                    host_usize_field(pairs, "__lumen_instance_id")
                        .and_then(|id| self.instance_fields(id))
                        .map(<[(String, ScriptValue)]>::to_vec)
                        .unwrap_or_default()
                } else {
                    pairs
                        .iter()
                        .filter(|(k, _)| !crate::object::is_hidden_key(k))
                        .cloned()
                        .collect()
                }
            }
            ScriptValue::Array(items) => items
                .items()
                .iter()
                .enumerate()
                .filter(|(_, value)| !value.is_array_hole())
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
                    out.extend(self.iterable_values(
                        doc,
                        &val,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?);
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
        initializers: &ClassInitializers,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<usize, EvalAbort> {
        let super_class = if let Some(expr) = super_expr {
            let super_val =
                self.eval_expr(doc, expr, fuel, call_depth, event_state.as_deref_mut())?;
            let ScriptValue::Function(super_id) = super_val else {
                return Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    format!(
                        "class extends value ({}) is not a constructor {}",
                        super_val.type_of(),
                        self.describe_origin()
                    ),
                )));
            };
            if !matches!(
                self.functions.get(super_id),
                Some(CallableFn::Class(_) | CallableFn::User { .. } | CallableFn::Host(_))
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

        let class_scope = if !name.is_empty() {
            let s = Scope::default();
            s.declare_undefined(&name);
            self.scopes.push(s.clone());
            Some(s)
        } else {
            None
        };
        let captured = match self.capture_scopes() {
            Ok(c) => c,
            Err(e) => {
                if class_scope.is_some() {
                    self.scopes.pop();
                }
                return Err(e.into());
            }
        };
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
                origin: self.code_origin(ctor.offset),
            });
            id
        });

        let user_fn = |ctx: &mut Self, m: &ClassMethod| {
            let id = ctx.functions.len();
            ctx.functions.push(CallableFn::User {
                params: m.params.clone(),
                body: m.body.clone(),
                captured: captured.clone(),
                is_async: m.is_async,
                super_class,
                origin: ctx.code_origin(m.offset),
            });
            id
        };

        let field_init = initializers
            .field_init
            .as_ref()
            .map(|init| user_fn(self, init));
        let mut method_entries = Vec::new();
        let mut members = Vec::new();
        for m in methods {
            let m_id = user_fn(self, m);
            if !m.is_static && m.kind == ClassMethodKind::Method && m.computed_key.is_none() {
                method_entries.push((m.name.clone(), m_id));
            } else {
                members.push((m, m_id));
            }
        }
        let class_fn_id = self.functions.len();
        let self_name = name.clone();
        self.functions.push(CallableFn::Class(ClassDef {
            name,
            super_class,
            constructor: ctor_fn_id,
            methods: method_entries,
            field_init,
        }));

        if let Some(ref scope) = class_scope {
            scope.insert(self_name.clone(), ScriptValue::Function(class_fn_id));
        }

        for (m, m_id) in members {
            let key = match &m.computed_key {
                Some(expr) => {
                    match self.eval_expr(doc, expr, fuel, call_depth, event_state.as_deref_mut()) {
                        Ok(v) => v.to_js_string(),
                        Err(e) => {
                            if class_scope.is_some() {
                                self.scopes.pop();
                            }
                            return Err(e);
                        }
                    }
                }
                None => m.name.clone(),
            };
            if let Err(e) = self.install_class_member(class_fn_id, m, &key, m_id) {
                if class_scope.is_some() {
                    self.scopes.pop();
                }
                return Err(e.into());
            }
        }

        if let Some(init) = &initializers.static_init {
            let init_id = user_fn(self, init);
            let res = self.call_user_fn_with_this(
                doc,
                init_id,
                Vec::new(),
                Some(ScriptValue::Function(class_fn_id)),
                fuel,
                call_depth,
                event_state,
            );
            if let Err(e) = res {
                if class_scope.is_some() {
                    self.scopes.pop();
                }
                return Err(e);
            }
        }
        if class_scope.is_some() {
            self.scopes.pop();
        }
        Ok(class_fn_id)
    }

    /// Installs a static member, an accessor or a computed-name method of class `class_id`
    /// under `key`: static members on the class, the others on its prototype.
    fn install_class_member(
        &mut self,
        class_id: usize,
        member: &ClassMethod,
        key: &str,
        fn_id: usize,
    ) -> Result<(), LumenError> {
        match (member.is_static, member.kind) {
            (true, ClassMethodKind::Method) => {
                self.set_function_property(class_id, key, ScriptValue::Function(fn_id))
            }
            (true, ClassMethodKind::Getter) => {
                self.alloc_heap(key.len().saturating_add(48))?;
                self.note_accessor_defined();
                self.function_getters
                    .entry(class_id)
                    .or_default()
                    .insert(key.to_owned(), (fn_id, false, true));
                Ok(())
            }
            (true, ClassMethodKind::Setter) => {
                self.alloc_heap(key.len().saturating_add(32))?;
                self.note_accessor_defined();
                self.function_setters
                    .entry(class_id)
                    .or_default()
                    .insert(key.to_owned(), fn_id);
                Ok(())
            }
            (false, ClassMethodKind::Method) => self.set_fn_prototype_property(
                class_id,
                key.to_owned(),
                ScriptValue::Function(fn_id),
            ),
            (false, kind) => {
                let existing = self
                    .fn_prototypes
                    .get(&class_id)
                    .and_then(|props| props.iter().find(|(k, _)| k == key))
                    .and_then(|(_, v)| accessors::accessor_parts(v))
                    .unwrap_or((None, None));
                let accessor = if kind == ClassMethodKind::Getter {
                    accessors::make_accessor(Some(fn_id), existing.1)
                } else {
                    accessors::make_accessor(existing.0, Some(fn_id))
                };
                self.note_accessor_defined();
                self.set_fn_prototype_property(class_id, key.to_owned(), accessor)
            }
        }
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
            let label = match callee {
                Expr::Ident(name) => format!("'{name}'"),
                Expr::Member { property, .. } => format!("'.{property}'"),
                _ => format!("({})", callee_val.type_of()),
            };
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                format!(
                    "new target {label} ({}) is not a constructor {}",
                    callee_val.type_of(),
                    self.describe_origin()
                ),
            )));
        };
        self.construct_function(doc, fn_id, arg_vals, fuel, call_depth, event_state)
    }

    /// Runs `new` on the function `fn_id` with arguments already evaluated.
    fn construct_function(
        &mut self,
        doc: &mut Document,
        fn_id: usize,
        arg_vals: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        if let Some(name) = self.custom_element_names.get(&fn_id).cloned() {
            return self.construct_custom_element(doc, fn_id, &name, arg_vals, fuel, call_depth);
        }
        // "new" ignores bound this values and prepends arguments from the
        // innermost binding first. Walk the chain without native recursion.
        let mut target_id = fn_id;
        let mut prefixes = Vec::new();
        let mut depth = call_depth;
        while let Some(CallableFn::Bound {
            target, bound_args, ..
        }) = self.functions.get(target_id)
        {
            self.step_fuel(fuel)?;
            depth = depth.saturating_add(1);
            if let Err(violation) = check_limit(
                LimitKind::ScriptCallDepth,
                depth,
                self.limits.max_script_call_depth,
            ) {
                return Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    violation.kind.as_str(),
                    format!("{violation} {}", self.describe_origin()),
                )));
            }
            prefixes.push(bound_args);
            target_id = *target;
        }
        let fn_id = target_id;
        let call_depth = depth;
        let arg_vals = if prefixes.is_empty() {
            arg_vals
        } else {
            prefixes
                .into_iter()
                .rev()
                .flatten()
                .cloned()
                .chain(arg_vals)
                .collect()
        };
        match self.functions.get(fn_id).cloned() {
            Some(CallableFn::Host(builtin)) => match builtin {
                HostBuiltin::Url
                | HostBuiltin::UrlSearchParams
                | HostBuiltin::MutationObserver
                | HostBuiltin::Proxy
                | HostBuiltin::Promise
                | HostBuiltin::Error
                | HostBuiltin::NamedError(_)
                | HostBuiltin::Date
                | HostBuiltin::RegExp
                | HostBuiltin::Object
                | HostBuiltin::Array
                | HostBuiltin::Map
                | HostBuiltin::Set
                | HostBuiltin::WeakMap
                | HostBuiltin::WeakSet
                | HostBuiltin::Event
                | HostBuiltin::CustomEvent
                | HostBuiltin::AbortController
                | HostBuiltin::Image
                | HostBuiltin::XmlHttpRequest
                | HostBuiltin::Intl(_)
                | HostBuiltin::Request
                | HostBuiltin::Headers
                | HostBuiltin::FormData
                | HostBuiltin::NoopObserver
                | HostBuiltin::MessageChannel
                | HostBuiltin::DomParser
                | HostBuiltin::TextEncoder
                | HostBuiltin::TextDecoder
                | HostBuiltin::ArrayBuffer
                | HostBuiltin::TypedArray(_)
                | HostBuiltin::GlobalFn("String" | "Boolean" | "Number") => {
                    self.call_user_fn(doc, fn_id, arg_vals, fuel, call_depth, event_state)
                }
                other => Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    format!(
                        "builtin function '{other:?}' is not a constructor {}",
                        self.describe_origin()
                    ),
                ))),
            },
            Some(CallableFn::Class(_)) => {
                let next_depth = call_depth.saturating_add(1);
                self.check_call_depth(next_depth)?;
                self.alloc_heap(48)?;
                let inst_id = self.instances.len();
                self.instances.push(InstanceState {
                    class_fn_id: fn_id,
                    fields: Vec::new(),
                });
                let this_val = make_instance_object(inst_id);
                self.pending_new_target = Some(fn_id);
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
                        | ScriptValue::ObjectRef(_)
                        | ScriptValue::Array(_)
                        | ScriptValue::Element(_)
                        | ScriptValue::Function(_)
                ) {
                    Ok(ret)
                } else {
                    Ok(this_val)
                }
            }
            None | Some(CallableFn::Bound { .. }) => Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                "constructor does not exist",
            ))),
            Some(CallableFn::User { .. }) => {
                self.alloc_heap(48)?;
                let inst_id = self.instances.len();
                self.instances.push(InstanceState {
                    class_fn_id: fn_id,
                    fields: Vec::new(),
                });
                let this_val = make_instance_object(inst_id);
                self.pending_new_target = Some(fn_id);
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
                        | ScriptValue::ObjectRef(_)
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
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let next_depth = call_depth.saturating_add(1);
        self.check_call_depth(next_depth)?;
        match self.functions.get(class_fn_id).cloned() {
            Some(CallableFn::Class(def)) => {
                if def.super_class.is_none() {
                    self.run_field_init(
                        doc,
                        def.field_init,
                        &this_val,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?;
                }
                if let Some(ctor_id) = def.constructor {
                    let derived = def.super_class.is_some();
                    if derived {
                        self.constructing_classes.push(class_fn_id);
                    }
                    let result = self.call_user_fn_with_this(
                        doc,
                        ctor_id,
                        args,
                        Some(this_val),
                        fuel,
                        call_depth,
                        event_state,
                    );
                    if derived {
                        self.constructing_classes.pop();
                    }
                    result
                } else if let Some(super_id) = def.super_class {
                    let result = self.call_class_constructor(
                        doc,
                        super_id,
                        this_val.clone(),
                        args,
                        fuel,
                        next_depth,
                        event_state.as_deref_mut(),
                    )?;
                    self.run_field_init(
                        doc,
                        def.field_init,
                        &this_val,
                        fuel,
                        call_depth,
                        event_state,
                    )?;
                    Ok(result)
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
            Some(CallableFn::Host(HostBuiltin::Error | HostBuiltin::NamedError(_))) => {
                // `class AppError extends Error { constructor(m) { super(m); } }` keeps the
                // message on the instance, as the `Error` constructor does.
                if let Some(message) = args
                    .first()
                    .filter(|m| !matches!(m, ScriptValue::Undefined))
                {
                    if let ScriptValue::Object(pairs) = &this_val {
                        if let Some(inst_id) = host_usize_field(pairs, "__lumen_instance_id") {
                            self.set_instance_field(
                                inst_id,
                                "message".to_string(),
                                ScriptValue::String(message.to_js_string()),
                            )?;
                        }
                    }
                }
                Ok(this_val)
            }
            Some(CallableFn::Host(_)) => Ok(this_val),
            _ => Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                "superclass is not a constructor",
            ))),
        }
    }

    /// Assigns a class's instance fields on `this_val` by running its field initializer.
    fn run_field_init(
        &mut self,
        doc: &mut Document,
        field_init: Option<usize>,
        this_val: &ScriptValue,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(), EvalAbort> {
        let Some(init_id) = field_init else {
            return Ok(());
        };
        let new_target = self.pending_new_target.take();
        let result = self.call_user_fn_with_this(
            doc,
            init_id,
            Vec::new(),
            Some(this_val.clone()),
            fuel,
            call_depth,
            event_state,
        );
        self.pending_new_target = new_target;
        result.map(|_| ())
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
        if let Some(ScriptValue::Function(target)) = self.lookup_var(NEW_TARGET_BINDING) {
            self.pending_new_target = Some(target);
        }
        let _ = self.call_class_constructor(
            doc,
            super_id,
            this_val.clone(),
            arg_vals,
            fuel,
            call_depth,
            event_state.as_deref_mut(),
        )?;
        let field_init = self.constructing_classes.last().and_then(|&class_id| {
            match self.functions.get(class_id) {
                Some(CallableFn::Class(def)) => def.field_init,
                _ => None,
            }
        });
        self.run_field_init(doc, field_init, &this_val, fuel, call_depth, event_state)?;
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
                    let k = pair
                        .items()
                        .first()
                        .cloned()
                        .unwrap_or(ScriptValue::Undefined);
                    let v = pair
                        .items()
                        .get(1)
                        .cloned()
                        .unwrap_or(ScriptValue::Undefined);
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
        let ev_pairs = match args.first() {
            Some(ScriptValue::Object(pairs)) if host_object_tag(pairs) == Some("script_event") => {
                pairs
            }
            other => {
                let given = match other {
                    None => "nothing".to_string(),
                    Some(ScriptValue::Object(pairs)) => host_object_tag(pairs).map_or_else(
                        || "a plain object".to_string(),
                        |tag| format!("a {tag} host object"),
                    ),
                    Some(ScriptValue::ObjectRef(_)) => "a script object".to_string(),
                    Some(value) => format!("a value of type {}", value.type_of()),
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
            let matching_fns = self.take_listeners(current_target, &event_type);

            for fn_id in matching_fns {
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
    fn schedule_timer(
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
            nesting: 0,
            interval_ms: None,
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
            let radix = args
                .get(1)
                .filter(|v| !matches!(v, ScriptValue::Undefined))
                .map(ScriptValue::to_number);
            Ok(Some(ScriptValue::Number(crate::numconv::parse_int(
                &s, radix,
            ))))
        }
        "parseFloat" => {
            let s = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            Ok(Some(ScriptValue::Number(crate::numconv::parse_float(&s))))
        }
        "String" => {
            let s = args
                .first()
                .map_or_else(String::new, ScriptValue::to_js_string);
            ctx.ensure_heap_room(s.len())?;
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
        "encodeURI" | "encodeURIComponent" => {
            let s = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            let encoded = percent_encode_uri(&s, name == "encodeURI");
            ctx.ensure_heap_room(encoded.len())?;
            Ok(Some(ScriptValue::String(encoded)))
        }
        "decodeURI" | "decodeURIComponent" => {
            let s = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            let decoded = percent_decode_uri(&s, name == "decodeURI");
            ctx.ensure_heap_room(decoded.len())?;
            Ok(Some(ScriptValue::String(decoded)))
        }
        "atob" => {
            let s = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            let bytes =
                decode_base64_bounded(&s, ctx.limits.max_script_heap_bytes).unwrap_or_default();
            let out: String = bytes.into_iter().map(char::from).collect();
            ctx.ensure_heap_room(out.len())?;
            Ok(Some(ScriptValue::String(out)))
        }
        "btoa" => {
            let s = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            let bytes: Vec<u8> = s.chars().map(|c| (c as u32 & 0xff) as u8).collect();
            let out = encode_base64(&bytes);
            ctx.ensure_heap_room(out.len())?;
            Ok(Some(ScriptValue::String(out)))
        }
        "scrollTo" | "scroll" | "scrollBy" | "focus" | "blur" | "postMessage" => {
            Ok(Some(ScriptValue::Undefined))
        }
        "getSelection" => Ok(Some(crate::dom_api::make_selection_object())),
        "matchMedia" => {
            let query = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            Ok(Some(crate::dom_api::make_media_query_list(ctx, query)))
        }
        // Lumen opens no other windows or dialogs: a dialog is answered as if dismissed.
        "open" => Ok(Some(ScriptValue::Null)),
        "confirm" => Ok(Some(ScriptValue::Bool(false))),
        "prompt" => Ok(Some(ScriptValue::Null)),
        "close" | "stop" | "print" | "alert" | "moveTo" | "resizeTo" => {
            Ok(Some(ScriptValue::Undefined))
        }
        "idleTimeRemaining" => Ok(Some(ScriptValue::Number(50.0))),
        // Beacons are accepted and dropped: they carry analytics, never page content.
        "sendBeacon" => Ok(Some(ScriptValue::Bool(true))),
        "javaEnabled" | "vibrate" => Ok(Some(ScriptValue::Bool(false))),
        "getGamepads" => Ok(Some(ScriptValue::Array(JsArray::from(Vec::new())))),
        "reportError" => {
            let message = args
                .first()
                .map(|value| format_js_exception(ctx, value))
                .unwrap_or_default();
            let line = format!("Uncaught {message}");
            let _logged = record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_REPORTED_ERROR",
                format!("reportError: {message} {}", ctx.describe_origin()),
            );
            ctx.push_console_log(line)?;
            Ok(Some(ScriptValue::Undefined))
        }
        _ => Ok(None),
    }
}

fn percent_encode_uri(input: &str, preserve_reserved: bool) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        let unescaped = b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
            || (preserve_reserved
                && matches!(
                    b,
                    b';' | b'/' | b'?' | b':' | b'@' | b'&' | b'=' | b'+' | b'$' | b',' | b'#'
                ));
        if unescaped {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

fn percent_decode_uri(input: &str, preserve_reserved: bool) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                let decoded = (hi << 4) | lo;
                let keep_encoded = preserve_reserved
                    && matches!(
                        decoded,
                        b';' | b'/' | b'?' | b':' | b'@' | b'&' | b'=' | b'+' | b'$' | b',' | b'#'
                    );
                if keep_encoded {
                    out.extend_from_slice(&bytes[i..i + 3]);
                } else {
                    out.push(decoded);
                }
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn assign_op_to_binary(op: AssignOp) -> BinaryOp {
    match op {
        AssignOp::AddAssign => BinaryOp::Add,
        AssignOp::SubAssign => BinaryOp::Sub,
        AssignOp::MulAssign => BinaryOp::Mul,
        AssignOp::PowAssign => BinaryOp::Pow,
        AssignOp::DivAssign => BinaryOp::Div,
        AssignOp::ModAssign => BinaryOp::Mod,
        AssignOp::BitAndAssign => BinaryOp::BitAnd,
        AssignOp::BitXorAssign => BinaryOp::BitXor,
        AssignOp::BitOrAssign => BinaryOp::BitOr,
        AssignOp::ShlAssign => BinaryOp::Shl,
        AssignOp::ShrAssign => BinaryOp::Shr,
        AssignOp::UShrAssign => BinaryOp::UShr,
        AssignOp::Assign | AssignOp::AndAssign | AssignOp::OrAssign | AssignOp::NullishAssign => {
            BinaryOp::Add
        }
    }
}

fn js_to_u32(val: &ScriptValue) -> u32 {
    let n = val.to_number();
    if !n.is_finite() || n == 0.0 {
        return 0;
    }
    n.trunc().rem_euclid(4_294_967_296.0) as u32
}

fn js_to_i32(val: &ScriptValue) -> i32 {
    js_to_u32(val) as i32
}

fn format_int_radix(n: i64, radix: u32) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if n == 0 {
        return "0".to_string();
    }
    let neg = n < 0;
    let mut mag = n.unsigned_abs();
    let base = u64::from(radix);
    let mut buf = Vec::new();
    while mag > 0 {
        buf.push(DIGITS[(mag % base) as usize] as char);
        mag /= base;
    }
    if neg {
        buf.push('-');
    }
    buf.into_iter().rev().collect()
}

fn current_epoch_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

fn make_date_object(ms: f64) -> ScriptValue {
    ScriptValue::Object(vec![
        (
            "__lumen_kind".to_string(),
            ScriptValue::String("date".to_string()),
        ),
        ("__lumen_epoch_ms".to_string(), ScriptValue::Number(ms)),
    ])
}

fn make_regexp_object(pattern: String, flags: String) -> ScriptValue {
    let global = flags.contains('g');
    let ignore_case = flags.contains('i');
    let multiline = flags.contains('m');
    ScriptValue::Object(vec![
        (
            "__lumen_kind".to_string(),
            ScriptValue::String("regexp".to_string()),
        ),
        ("source".to_string(), ScriptValue::String(pattern)),
        ("flags".to_string(), ScriptValue::String(flags)),
        ("global".to_string(), ScriptValue::Bool(global)),
        ("ignoreCase".to_string(), ScriptValue::Bool(ignore_case)),
        ("multiline".to_string(), ScriptValue::Bool(multiline)),
        ("lastIndex".to_string(), ScriptValue::Number(0.0)),
    ])
}

fn extract_regexp_parts(pairs: &[(String, ScriptValue)]) -> (String, String) {
    let pat = pairs
        .iter()
        .find(|(k, _)| k == "source")
        .map(|(_, v)| v.to_js_string())
        .unwrap_or_default();
    let flags = pairs
        .iter()
        .find(|(k, _)| k == "flags")
        .map(|(_, v)| v.to_js_string())
        .unwrap_or_default();
    (pat, flags)
}

/// Whether `dispatchEvent` on this host object reaches the listeners `window` and the live
/// `document` keep on the document root.
fn dispatches_at_document_root(pairs: &[(String, ScriptValue)]) -> bool {
    match host_object_tag(pairs) {
        Some("window") => true,
        Some("document") => !crate::dom_api::is_inert_document(pairs),
        _ => false,
    }
}

fn make_fn_prototype_object(fn_id: usize) -> ScriptValue {
    ScriptValue::Object(vec![
        (
            "__lumen_kind".to_string(),
            ScriptValue::String("fn_prototype".to_string()),
        ),
        (
            "__lumen_fn_id".to_string(),
            ScriptValue::Number(fn_id as f64),
        ),
    ])
}

fn make_custom_elements_object(register: &mut impl FnMut(HostBuiltin) -> usize) -> ScriptValue {
    let mut props = vec![(
        "__lumen_kind".to_string(),
        ScriptValue::String("custom_elements".to_string()),
    )];
    for name in ["define", "get", "upgrade", "whenDefined"] {
        props.push((
            name.into(),
            ScriptValue::Function(register(HostBuiltin::RegistryMethod(name))),
        ));
    }
    ScriptValue::Object(props)
}

fn make_performance_object() -> ScriptValue {
    let now = current_epoch_ms();
    ScriptValue::Object(vec![
        (
            "__lumen_kind".to_string(),
            ScriptValue::String("performance".to_string()),
        ),
        ("timeOrigin".to_string(), ScriptValue::Number(now)),
        (
            "timing".to_string(),
            ScriptValue::Object(vec![
                ("navigationStart".to_string(), ScriptValue::Number(now)),
                (
                    "domContentLoadedEventEnd".to_string(),
                    ScriptValue::Number(now),
                ),
            ]),
        ),
    ])
}

fn make_navigator_object() -> ScriptValue {
    ScriptValue::Object(vec![
        (
            "userAgent".to_string(),
            ScriptValue::String(crate::identity::NAVIGATOR_USER_AGENT.to_string()),
        ),
        (
            "appVersion".to_string(),
            ScriptValue::String(crate::identity::navigator_app_version().to_string()),
        ),
        (
            "appName".to_string(),
            ScriptValue::String("Netscape".to_string()),
        ),
        (
            "appCodeName".to_string(),
            ScriptValue::String("Mozilla".to_string()),
        ),
        (
            "product".to_string(),
            ScriptValue::String("Gecko".to_string()),
        ),
        (
            "productSub".to_string(),
            ScriptValue::String("20030107".to_string()),
        ),
        (
            "vendor".to_string(),
            ScriptValue::String("Google Inc.".to_string()),
        ),
        ("vendorSub".to_string(), ScriptValue::String(String::new())),
        (
            "language".to_string(),
            ScriptValue::String("en-US".to_string()),
        ),
        (
            "languages".to_string(),
            ScriptValue::Array(JsArray::from(vec![ScriptValue::String(
                "en-US".to_string(),
            )])),
        ),
        (
            "platform".to_string(),
            ScriptValue::String(crate::identity::NAVIGATOR_PLATFORM.to_string()),
        ),
        ("onLine".to_string(), ScriptValue::Bool(true)),
        ("cookieEnabled".to_string(), ScriptValue::Bool(true)),
        ("hardwareConcurrency".to_string(), ScriptValue::Number(4.0)),
        ("maxTouchPoints".to_string(), ScriptValue::Number(0.0)),
        ("deviceMemory".to_string(), ScriptValue::Number(8.0)),
        ("doNotTrack".to_string(), ScriptValue::Null),
        ("webdriver".to_string(), ScriptValue::Bool(false)),
        ("pdfViewerEnabled".to_string(), ScriptValue::Bool(false)),
        (
            "plugins".to_string(),
            ScriptValue::Array(JsArray::from(Vec::new())),
        ),
        (
            "mimeTypes".to_string(),
            ScriptValue::Array(JsArray::from(Vec::new())),
        ),
        (
            "connection".to_string(),
            ScriptValue::Object(vec![
                (
                    "effectiveType".to_string(),
                    ScriptValue::String("4g".to_string()),
                ),
                ("downlink".to_string(), ScriptValue::Number(10.0)),
                ("rtt".to_string(), ScriptValue::Number(50.0)),
                ("saveData".to_string(), ScriptValue::Bool(false)),
            ]),
        ),
    ])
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
        (ScriptValue::ObjectRef(a), ScriptValue::ObjectRef(b)) => a == b,
        (ScriptValue::Array(a), ScriptValue::Array(b)) => a.same_array(b),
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

fn array_has_key(items: &[ScriptValue], key: &str) -> bool {
    key == "length"
        || key
            .parse::<usize>()
            .ok()
            .and_then(|index| items.get(index))
            .is_some_and(|value| !value.is_array_hole())
}

const STRING_CACHE_MIN_BYTES: usize = 128;
const STRING_CACHE_SLOTS: usize = 8;
const STRING_CHECKPOINT_STRIDE: usize = 64;

#[derive(Debug, Clone, Default)]
struct StringIndexCache {
    entries: Vec<StringIndexEntry>,
    next_slot: usize,
}

#[derive(Debug, Clone)]
struct StringIndexEntry {
    byte_len: usize,
    sample_hash: u64,
    is_ascii: bool,
    char_len: usize,
    checkpoints: Vec<u32>,
}

fn hash_string_sample(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325 ^ (bytes.len() as u64);
    let len = bytes.len();
    let ranges = [
        0..len.min(32),
        (len / 2).saturating_sub(16)..((len / 2) + 16).min(len),
        len.saturating_sub(32)..len,
    ];
    for r in ranges {
        for &b in &bytes[r] {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x100000001b3);
        }
    }
    h
}

impl StringIndexCache {
    fn get_or_build(&mut self, s: &str) -> &StringIndexEntry {
        let bytes = s.as_bytes();
        let byte_len = bytes.len();
        let sample_hash = hash_string_sample(bytes);
        if let Some(pos) = self
            .entries
            .iter()
            .position(|e| e.byte_len == byte_len && e.sample_hash == sample_hash)
        {
            return &self.entries[pos];
        }

        let is_ascii = s.is_ascii();
        let (char_len, checkpoints) = if is_ascii {
            (byte_len, Vec::new())
        } else {
            let mut count = 0usize;
            let mut cps = Vec::with_capacity(byte_len / STRING_CHECKPOINT_STRIDE + 1);
            for (i, &b) in bytes.iter().enumerate() {
                if (b & 0xC0) != 0x80 {
                    if count.is_multiple_of(STRING_CHECKPOINT_STRIDE) {
                        if let Ok(off) = u32::try_from(i) {
                            cps.push(off);
                        }
                    }
                    count += 1;
                }
            }
            (count, cps)
        };
        let entry = StringIndexEntry {
            byte_len,
            sample_hash,
            is_ascii,
            char_len,
            checkpoints,
        };
        if self.entries.len() < STRING_CACHE_SLOTS {
            self.entries.push(entry);
            let idx = self.entries.len() - 1;
            &self.entries[idx]
        } else {
            let slot = self.next_slot % STRING_CACHE_SLOTS;
            self.next_slot = self.next_slot.wrapping_add(1);
            self.entries[slot] = entry;
            &self.entries[slot]
        }
    }
}

impl ScriptContext {
    fn str_char_len_cached(&self, s: &str) -> usize {
        if s.len() < STRING_CACHE_MIN_BYTES {
            return str_char_len(s);
        }
        self.string_cache.borrow_mut().get_or_build(s).char_len
    }

    fn str_char_at_cached(&self, s: &str, idx: usize) -> Option<char> {
        if s.len() < STRING_CACHE_MIN_BYTES {
            return str_char_at(s, idx);
        }
        let mut cache = self.string_cache.borrow_mut();
        let entry = cache.get_or_build(s);
        if entry.is_ascii {
            return s.as_bytes().get(idx).copied().map(char::from);
        }
        if idx >= entry.char_len {
            return None;
        }
        let cp_idx = idx / STRING_CHECKPOINT_STRIDE;
        let base_byte = entry
            .checkpoints
            .get(cp_idx)
            .copied()
            .map_or(0, |v| v as usize)
            .min(s.len());
        let rem = idx - cp_idx * STRING_CHECKPOINT_STRIDE;
        let rel = utf8_byte_offset_of_char(&s[base_byte..], rem);
        s.get(base_byte + rel..)?.chars().next()
    }

    fn str_slice_chars_cached(&self, s: &str, lo: usize, hi: usize) -> String {
        if lo >= hi {
            return String::new();
        }
        if s.len() < STRING_CACHE_MIN_BYTES {
            return str_slice_chars(s, lo, hi);
        }
        let mut cache = self.string_cache.borrow_mut();
        let entry = cache.get_or_build(s);
        if entry.is_ascii {
            return s.get(lo..hi.min(s.len())).unwrap_or("").to_string();
        }
        if lo >= entry.char_len {
            return String::new();
        }
        let clamped_hi = hi.min(entry.char_len);
        let cp_lo = lo / STRING_CHECKPOINT_STRIDE;
        let base_lo = entry
            .checkpoints
            .get(cp_lo)
            .copied()
            .map_or(0, |v| v as usize)
            .min(s.len());
        let byte_lo = base_lo
            + utf8_byte_offset_of_char(&s[base_lo..], lo - cp_lo * STRING_CHECKPOINT_STRIDE);

        let cp_hi = clamped_hi / STRING_CHECKPOINT_STRIDE;
        let base_hi = entry
            .checkpoints
            .get(cp_hi)
            .copied()
            .map_or(0, |v| v as usize)
            .min(s.len());
        let byte_hi = if base_hi >= byte_lo {
            base_hi
                + utf8_byte_offset_of_char(
                    &s[base_hi..],
                    clamped_hi - cp_hi * STRING_CHECKPOINT_STRIDE,
                )
        } else {
            byte_lo + utf8_byte_offset_of_char(&s[byte_lo..], clamped_hi - lo)
        };
        if byte_lo <= byte_hi && s.is_char_boundary(byte_lo) && s.is_char_boundary(byte_hi) {
            s[byte_lo..byte_hi].to_string()
        } else {
            str_slice_chars(s, lo, hi)
        }
    }
}

/// Returns the byte offset of the `char_idx`-th UTF-8 character in `s`, or `s.len()` if
/// `char_idx` is at or past the end.
fn utf8_byte_offset_of_char(s: &str, char_idx: usize) -> usize {
    if s.is_ascii() {
        return char_idx.min(s.len());
    }
    let bytes = s.as_bytes();
    let mut seen = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if (b & 0xC0) != 0x80 {
            if seen == char_idx {
                return i;
            }
            seen += 1;
        }
    }
    bytes.len()
}

/// Returns the UTF-8 character length of `s`, using O(1) byte length for ASCII strings.
fn str_char_len(s: &str) -> usize {
    if s.is_ascii() {
        s.len()
    } else {
        s.as_bytes().iter().filter(|&&b| (b & 0xC0) != 0x80).count()
    }
}

/// Returns the `idx`-th Unicode scalar value in `s`, using O(1) indexing for ASCII strings.
fn str_char_at(s: &str, idx: usize) -> Option<char> {
    if s.is_ascii() {
        s.as_bytes().get(idx).copied().map(char::from)
    } else {
        let byte_pos = utf8_byte_offset_of_char(s, idx);
        s.get(byte_pos..)?.chars().next()
    }
}

/// Slices `s` by character indices `[lo..hi)`, using O(1) byte slicing for ASCII strings.
fn str_slice_chars(s: &str, lo: usize, hi: usize) -> String {
    if lo >= hi {
        return String::new();
    }
    if s.is_ascii() {
        s.get(lo..hi.min(s.len())).unwrap_or("").to_string()
    } else {
        let byte_lo = utf8_byte_offset_of_char(s, lo);
        if byte_lo >= s.len() {
            return String::new();
        }
        let rel_hi = utf8_byte_offset_of_char(&s[byte_lo..], hi - lo);
        s[byte_lo..byte_lo + rel_hi].to_string()
    }
}

fn str_index_of(s: &str, needle: &str, from: usize) -> f64 {
    if s.is_ascii() && needle.is_ascii() {
        if from > s.len() {
            return if needle.is_empty() {
                s.len() as f64
            } else {
                -1.0
            };
        }
        return s[from..]
            .find(needle)
            .map_or(-1.0, |pos| (from + pos) as f64);
    }
    let byte_start = s.char_indices().nth(from).map_or(s.len(), |(idx, _)| idx);
    let hay = &s[byte_start..];
    hay.find(needle).map_or(-1.0, |byte_pos| {
        (from + hay[..byte_pos].chars().count()) as f64
    })
}

fn str_last_index_of(s: &str, needle: &str) -> f64 {
    if s.is_ascii() && needle.is_ascii() {
        return s.rfind(needle).map_or(-1.0, |pos| pos as f64);
    }
    s.rfind(needle)
        .map_or(-1.0, |byte_pos| s[..byte_pos].chars().count() as f64)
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
        // Storing an array stores a reference; its elements were charged when it was built.
        ScriptValue::Array(_) => 16,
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

/// Turns malformed JSON into a catchable `SyntaxError`; other failures stay engine errors.
/// Most custom element definitions one page may register. Large applications
/// register well over a thousand; each definition is also charged to the heap.
const MAX_CUSTOM_ELEMENT_DEFINITIONS: usize = 16_384;

/// Logs a refused DOM operation and turns it into a catchable `NotSupportedError`.
fn not_supported_error(message: String) -> EvalAbort {
    let err = record(
        ErrorTier::Low,
        Subsystem::Script,
        "SCRIPT_NOT_SUPPORTED",
        message,
    );
    EvalAbort::JsThrow(ScriptValue::Object(vec![
        (
            "name".into(),
            ScriptValue::String("NotSupportedError".into()),
        ),
        ("message".into(), ScriptValue::String(err.message)),
    ]))
}

/// The script exception a Lumen error becomes inside `try`, or `None` when it must stop the
/// script: resource limits and internal failures are never catchable. The error has already
/// been written to the log when it was raised.
/// `CSS.supports(property, value)` or `CSS.supports("(property: value)")`: whether Lumen's
/// style engine knows the property. Values are not checked.
fn css_supports(args: &[ScriptValue]) -> bool {
    let first = args
        .first()
        .map(ScriptValue::to_js_string)
        .unwrap_or_default();
    let property = if args.len() >= 2 {
        first.trim().to_string()
    } else {
        let condition = first.trim().trim_start_matches('(').trim_end_matches(')');
        match condition.split_once(':') {
            Some((property, _)) => property.trim().to_string(),
            // `selector(...)` and other functional conditions.
            None => return false,
        }
    };
    property.starts_with("--") || lumen_css::is_known_property(&property)
}

fn catchable_error_value(err: &LumenError) -> Option<ScriptValue> {
    let name = match err.code {
        "SCRIPT_TYPE_ERROR" => "TypeError",
        "SCRIPT_SYNTAX_ERROR" | "JSON_SYNTAX_ERROR" => "SyntaxError",
        "SCRIPT_DOM_ERROR" => "Error",
        "SCRIPT_RANGE_ERROR" => "RangeError",
        "SCRIPT_QUOTA_EXCEEDED" => "QuotaExceededError",
        "SCRIPT_DATA_CLONE_ERROR" => "DataCloneError",
        _ => return None,
    };
    Some(ScriptValue::Object(vec![
        ("name".into(), ScriptValue::String(name.into())),
        ("message".into(), ScriptValue::String(err.message.clone())),
        (
            "stack".into(),
            ScriptValue::String(format!("{name}: {}", err.message)),
        ),
    ]))
}

fn nullish_kind(obj: &ScriptValue) -> Option<&'static str> {
    match obj {
        ScriptValue::Null => Some("null"),
        ScriptValue::Undefined => Some("undefined"),
        _ => None,
    }
}

/// The node type and document position constants of `Node`, found on the constructor and on
/// every node (`Node.ELEMENT_NODE`, `node.DOCUMENT_FRAGMENT_NODE`).
fn node_type_constants() -> ObjectProperties {
    const CONSTANTS: [(&str, f64); 18] = [
        ("ELEMENT_NODE", 1.0),
        ("ATTRIBUTE_NODE", 2.0),
        ("TEXT_NODE", 3.0),
        ("CDATA_SECTION_NODE", 4.0),
        ("ENTITY_REFERENCE_NODE", 5.0),
        ("ENTITY_NODE", 6.0),
        ("PROCESSING_INSTRUCTION_NODE", 7.0),
        ("COMMENT_NODE", 8.0),
        ("DOCUMENT_NODE", 9.0),
        ("DOCUMENT_TYPE_NODE", 10.0),
        ("DOCUMENT_FRAGMENT_NODE", 11.0),
        ("NOTATION_NODE", 12.0),
        ("DOCUMENT_POSITION_DISCONNECTED", 1.0),
        ("DOCUMENT_POSITION_PRECEDING", 2.0),
        ("DOCUMENT_POSITION_FOLLOWING", 4.0),
        ("DOCUMENT_POSITION_CONTAINS", 8.0),
        ("DOCUMENT_POSITION_CONTAINED_BY", 16.0),
        ("DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC", 32.0),
    ];
    CONSTANTS
        .into_iter()
        .map(|(name, value)| (name.to_string(), ScriptValue::Number(value)))
        .collect()
}

/// The `NodeFilter` constants used with `createTreeWalker` and `createNodeIterator`.
fn make_node_filter_object() -> ScriptValue {
    let constants: [(&str, f64); 16] = [
        ("FILTER_ACCEPT", 1.0),
        ("FILTER_REJECT", 2.0),
        ("FILTER_SKIP", 3.0),
        ("SHOW_ALL", 4_294_967_295.0),
        ("SHOW_ELEMENT", 1.0),
        ("SHOW_ATTRIBUTE", 2.0),
        ("SHOW_TEXT", 4.0),
        ("SHOW_CDATA_SECTION", 8.0),
        ("SHOW_ENTITY_REFERENCE", 16.0),
        ("SHOW_ENTITY", 32.0),
        ("SHOW_PROCESSING_INSTRUCTION", 64.0),
        ("SHOW_COMMENT", 128.0),
        ("SHOW_DOCUMENT", 256.0),
        ("SHOW_DOCUMENT_TYPE", 512.0),
        ("SHOW_DOCUMENT_FRAGMENT", 1024.0),
        ("SHOW_NOTATION", 2048.0),
    ];
    ScriptValue::Object(
        constants
            .into_iter()
            .map(|(name, value)| (name.to_string(), ScriptValue::Number(value)))
            .collect(),
    )
}

/// Where a function's body starts: the script it came from and the byte offset in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CodeOrigin {
    script: u32,
    offset: usize,
}

/// A short source-like description of a simple expression (`a.b.c`, `this.x`, `f()`), for
/// error messages. Computed keys and other expressions are elided.
fn describe_expr(expr: &Expr, depth: usize) -> String {
    if depth == 0 {
        return "...".to_string();
    }
    match expr {
        Expr::Ident(name) => truncate_chars(name, 64),
        Expr::This => "this".to_string(),
        Expr::Member { object, property } => {
            format!(
                "{}.{}",
                describe_expr(object, depth - 1),
                truncate_chars(property, 64)
            )
        }
        Expr::Index { object, .. } => format!("{}[...]", describe_expr(object, depth - 1)),
        Expr::Call { callee, .. } => format!("{}(...)", describe_expr(callee, depth - 1)),
        // `(0, module.fn)`: bundlers call imported functions this way.
        Expr::Sequence(items) => items.last().map_or_else(
            || "an expression".to_string(),
            |last| format!("(..., {})", describe_expr(last, depth - 1)),
        ),
        _ => "an expression".to_string(),
    }
}

/// The first `max` characters of `text`, marked with an ellipsis when cut. Keys computed from
/// page data are shortened like this before they reach the error log.
fn truncate_chars(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((cut, _)) => format!("{}...", &text[..cut]),
        None => text.to_string(),
    }
}

fn json_error_to_abort(err: LumenError) -> EvalAbort {
    if err.code == "JSON_SYNTAX_ERROR" {
        EvalAbort::JsThrow(ScriptValue::Object(vec![
            ("name".into(), ScriptValue::String("SyntaxError".into())),
            ("message".into(), ScriptValue::String(err.message)),
        ]))
    } else {
        EvalAbort::Lumen(err)
    }
}

fn enrich_error_line_col(message: &mut String, source: &str) {
    let Some(pos) = message.find("byte ") else {
        return;
    };
    let num_start = pos + 5;
    let digits_len = message[num_start..]
        .bytes()
        .take_while(u8::is_ascii_digit)
        .count();
    if digits_len == 0 {
        return;
    }
    let Ok(offset) = message[num_start..num_start + digits_len].parse::<usize>() else {
        return;
    };
    let clamped = offset.min(source.len());
    let prefix = &source.as_bytes()[..clamped];
    let mut line = 1usize;
    let mut last_nl = 0usize;
    for (i, &b) in prefix.iter().enumerate() {
        if b == b'\n' {
            line += 1;
            last_nl = i + 1;
        }
    }
    let col = clamped - last_nl + 1;
    let replacement = format!("byte {offset} (line {line}:{col})");
    message.replace_range(pos..num_start + digits_len, &replacement);
}

fn abort_to_lumen_error(ctx: &ScriptContext, abort: EvalAbort) -> LumenError {
    match abort {
        EvalAbort::Lumen(err) => err,
        EvalAbort::JsThrow(val) => uncaught_throw_error(ctx, &val),
    }
}

fn uncaught_throw_error(ctx: &ScriptContext, val: &ScriptValue) -> LumenError {
    record(
        ErrorTier::Medium,
        Subsystem::Script,
        "SCRIPT_UNCAUGHT_THROW",
        format!(
            "uncaught script exception: {} ({})",
            format_js_exception(ctx, val),
            ctx.describe_origin()
        ),
    )
}

fn format_js_exception(ctx: &ScriptContext, val: &ScriptValue) -> String {
    if let Some(pairs) = ctx.object_properties(val) {
        let name = pairs
            .iter()
            .find(|(k, _)| k == "name")
            .map(|(_, v)| v.to_js_string());
        let msg = pairs
            .iter()
            .find(|(k, _)| k == "message")
            .map(|(_, v)| v.to_js_string());
        match (name, msg) {
            (Some(n), Some(m)) if !m.is_empty() => return format!("{n}: {m}"),
            (Some(n), _) => return n,
            (None, Some(m)) if !m.is_empty() => return m,
            _ => {}
        }
    }
    val.to_js_string()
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
    let (rel_path, rel_suffix) = match rel.find(['?', '#']) {
        Some(idx) => (&rel[..idx], &rel[idx..]),
        None => (rel, ""),
    };
    let combined = format!("{dir}{rel_path}");
    let normalized = normalize_url_path(&combined);
    Some(format!("{origin}{normalized}{rel_suffix}"))
}

fn normalize_url_path(path: &str) -> String {
    let mut stack: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            s => stack.push(s),
        }
    }
    let trailing_slash = path.ends_with('/') || path.ends_with("/.") || path.ends_with("/..");
    let mut out = String::from("/");
    out.push_str(&stack.join("/"));
    if trailing_slash && !stack.is_empty() {
        out.push('/');
    }
    out
}

/// Native methods read as values from promises, numbers and booleans.
const THIS_METHODS: &[&str] = &[
    "now",
    "mark",
    "measure",
    "getEntries",
    "getEntriesByName",
    "getEntriesByType",
    "clearMarks",
    "clearMeasures",
    "then",
    "catch",
    "finally",
    "toFixed",
    "toPrecision",
    "toExponential",
    "toLocaleString",
    "toString",
    "valueOf",
];

/// `Promise` static methods read as values.
const PROMISE_STATICS: &[&str] = &["resolve", "reject", "all", "allSettled", "race", "any"];

/// Methods of `Map`, `Set`, `WeakMap` and `WeakSet` (`add` is `Set`'s, `get`/`set` are `Map`'s).
const COLLECTION_METHODS: [&str; 10] = [
    "get", "set", "has", "delete", "clear", "forEach", "keys", "values", "entries", "add",
];

/// Heap charged for each `MutationRecord` while it waits in an observer's queue.
const MUTATION_RECORD_HEAP_BYTES: usize = 64;

/// Heap charged for an array holding `items`.
fn array_heap_bytes(items: &[ScriptValue]) -> usize {
    items
        .iter()
        .map(estimate_value_bytes)
        .fold(16usize, usize::saturating_add)
}

impl ScriptContext {
    /// A script reached a function the garbage collector freed: one of its roots is missing.
    fn collected_function_error(&self, fn_id: usize) -> LumenError {
        record(
            ErrorTier::High,
            Subsystem::Script,
            "SCRIPT_GC_COLLECTED",
            format!(
                "function #{fn_id} was freed by the garbage collector while a script could still \
                 reach it (the collector missed a reference to it) {}",
                self.describe_origin()
            ),
        )
    }
}

/// The `AggregateError` that `Promise.any` rejects with when every item rejected.
fn aggregate_error(errors: Vec<ScriptValue>) -> ScriptValue {
    ScriptValue::Object(vec![
        ("name".into(), ScriptValue::String("AggregateError".into())),
        (
            "message".into(),
            ScriptValue::String("All promises were rejected".into()),
        ),
        ("errors".into(), ScriptValue::Array(JsArray::from(errors))),
    ])
}
