#![forbid(unsafe_code)]

//! Fuel- and memory-bounded AST interpreter (`ScriptContext`) for `lumen-script`.

use std::collections::{HashMap, HashSet, VecDeque};

/// A map keyed by a heap id (function, object or node number), hashed without SipHash.
pub(crate) type IdMap<V> = HashMap<usize, V, crate::fast_hash::FastHashState>;
/// A table of built-in members by name, hashed without SipHash: its keys are the engine's own.
pub(crate) type NameTable = HashMap<&'static str, usize, crate::fast_hash::FastHashState>;
/// A set of heap ids, hashed without SipHash.
pub(crate) type IdSet = HashSet<usize, crate::fast_hash::FastHashState>;
use std::fmt;
use std::sync::Arc;

use crate::array::{ArrayKind, JsArray};
use crate::bigint::BigInt;
use crate::binary::{Binary, BinaryKind};
pub(crate) use crate::key_index::KeyedList;
use crate::scope::{HeapReleaseSink, Scope};

use lumen_dom::{Document, NodeId, NodeKind};
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, BudgetCounter, LimitKind, LimitViolation, ResourceLimits};

use crate::ast::{
    AccessorKey, ArrayItem, ArrayPatternElem, AssignOp, AssignTarget, BinaryOp, BindingPattern,
    CallArg, ClassInitializers, ClassMethod, ClassMethodKind, ExportSpecifier, Expr, FnNode,
    ImportSpecifier, LogicalOp, ObjectPatternProp, ObjectProp, Stmt, UnaryOp, UpdateOp,
};
use crate::dom_api::{
    build_mutation_record_object, call_element_method, call_host_object_method, call_math_method,
    construct_abort_controller, construct_event, construct_mutation_observer, construct_url,
    construct_url_search_params, get_element_property, get_host_object_property,
    host_object_identity_eq, host_object_tag, host_usize_field, make_abort_signal_object,
    make_arena_promise_object, make_collection_object, make_console_object, make_document_object,
    make_event_object, make_fetch_response_object, make_history_object, make_instance_object,
    make_json_object, make_location_object, make_math_object, make_mutation_observer_object,
    make_rejected_promise, make_settled_promise, make_storage_object, make_window_object,
    serialize_query_entries, set_element_property, set_host_object_property, MutationKind,
    MutationObserverOptions, MutationObserverState, ObservedTarget, QueuedMutationRecord,
    SearchParamsState, UrlState, CONSOLE_METHODS, MATH_METHODS,
};
use crate::lexer::tokenize;
use crate::parser::parse_program;
use crate::url_api::{parse_absolute_url, resolve_url, ParsedUrl};

/// Supported DOM event categories for scripted dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptEventKind {
    Click,
    Input,
    Change,
    Focus,
    KeyDown,
    Submit,
    /// A `<details>` opened or closed.
    Toggle,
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
            Self::Toggle => "toggle",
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
    BigInt(Arc<BigInt>),
    String(crate::JsStr),
    Element(NodeId),
    /// A JavaScript array, shared by every value that refers to it.
    Array(JsArray),
    /// An `ArrayBuffer`, a typed array or a `DataView`.
    Binary(Binary),
    /// Internal marker for an absent index in an array.
    ArrayHole,
    Object(crate::ObjectPairs),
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

    /// Whether the language counts this value as an object. A constructor that returns one
    /// replaces the instance `new` made.
    pub(crate) const fn is_object(&self) -> bool {
        matches!(
            self,
            Self::Element(_)
                | Self::Array(_)
                | Self::Binary(_)
                | Self::Object(_)
                | Self::ObjectRef(_)
                | Self::Function(_)
        )
    }

    /// JavaScript truthiness coercion.
    #[must_use]
    pub fn is_truthy(&self) -> bool {
        match self {
            Self::Undefined | Self::Null | Self::ArrayHole => false,
            Self::Bool(b) => *b,
            Self::Number(n) => *n != 0.0 && !n.is_nan(),
            Self::BigInt(value) => !value.is_zero(),
            Self::String(s) => !s.is_empty(),
            Self::Element(_)
            | Self::Array(_)
            | Self::Binary(_)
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
            Self::BigInt(value) => value.to_f64(),
            Self::String(s) => crate::numconv::string_to_number(s),
            Self::Object(pairs) => {
                if let Some(value) = boxed::unboxed(pairs) {
                    value.to_number()
                } else if host_object_tag(pairs) == Some("date") {
                    date_epoch(pairs).map_or(f64::NAN, |epoch| {
                        epoch.items().first().map_or(f64::NAN, Self::to_number)
                    })
                } else {
                    f64::NAN
                }
            }
            // `[]` is 0 and `[5]` is 5: an array converts through its text.
            Self::Array(_) | Self::Binary(_) => {
                crate::numconv::string_to_number(&self.to_js_string())
            }
            Self::Element(_) | Self::ObjectRef(_) | Self::Function(_) => f64::NAN,
        }
    }

    /// [`to_js_string`](Self::to_js_string) that borrows a string value's text instead of
    /// copying it: for property keys, which are looked up and then dropped.
    #[must_use]
    pub(crate) fn key_text(&self) -> std::borrow::Cow<'_, str> {
        match self {
            Self::String(s) => std::borrow::Cow::Borrowed(s.as_str()),
            other => std::borrow::Cow::Owned(other.to_js_string()),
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
            Self::BigInt(value) => value.to_text(10),
            Self::String(s) => s.clone().to_string(),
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
                if let Some(value) = boxed::unboxed(pairs) {
                    value.to_js_string()
                } else if host_object_tag(pairs) == Some("date") {
                    crate::date::format(self.to_number(), "toString")
                } else if let Some(tag) = host_object_tag(pairs) {
                    match tag {
                        "instance" | "fn_prototype" => "[object Object]".to_string(),
                        _ => format!("[object {tag}]"),
                    }
                } else {
                    "[object Object]".to_string()
                }
            }
            Self::Binary(value) if value.element_kind().is_some() => value
                .values()
                .iter()
                .map(Self::to_js_string)
                .collect::<Vec<_>>()
                .join(","),
            Self::Binary(value) => format!("[object {}]", value.kind().class_name()),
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
            | Self::Binary(_)
            | Self::Object(_)
            | Self::ObjectRef(_) => "object",
            Self::Bool(_) => "boolean",
            Self::Number(_) => "number",
            Self::BigInt(_) => "bigint",
            Self::String(text) if crate::symbols::is_symbol(text) => "symbol",
            Self::String(_) => "string",
            Self::Function(_) => "function",
        }
    }

    /// Type name for diagnostic messages, distinguishing `null` from `"object"`.
    #[must_use]
    pub fn diagnostic_type_name(&self) -> &'static str {
        if matches!(self, Self::Null) {
            "null"
        } else {
            self.type_of()
        }
    }
}

/// The cell that holds the time of a date object.
pub(crate) fn date_epoch(pairs: &[(String, ScriptValue)]) -> Option<&JsArray> {
    pairs
        .iter()
        .find(|(key, _)| key == "__lumen_epoch_ms")
        .and_then(|(_, value)| match value {
            ScriptValue::Array(cell) => Some(cell),
            _ => None,
        })
}

/// Request payload passed to a host-supplied live `fetch()` resolver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptFetchRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    /// What the request is for: `fetch()` is checked against CORS, a script is not.
    pub kind: ScriptFetchKind,
    pub referrer: ScriptReferrer,
    /// Current document URL (`location.href`) at the time the request was initiated, so
    /// updates from `history.pushState`/`replaceState` apply to relative URLs and `Referer`.
    pub document_url: Option<String>,
}

/// What a request says about its referrer. The host checks the address: a page can only name
/// addresses of its own origin.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScriptReferrer {
    /// The address given in place of the document's; empty for no referrer at all.
    pub url: Option<String>,
    /// The policy given in place of the document's.
    pub policy: Option<lumen_url::ReferrerPolicy>,
}

impl ScriptReferrer {
    /// The referrer of what `element` loads, following its `referrerpolicy` attribute.
    pub(crate) fn of_element(doc: &Document, element: NodeId) -> Self {
        Self {
            url: None,
            policy: doc
                .get_attribute(element, "referrerpolicy")
                .and_then(lumen_url::ReferrerPolicy::from_keyword),
        }
    }
}

/// The kind of a [`ScriptFetchRequest`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ScriptFetchKind {
    /// A `fetch()` call: the response is checked against CORS.
    #[default]
    Fetch,
    /// A `fetch(url, { mode: "no-cors" })` call: no preflight, opaque cross-origin response.
    FetchNoCors,
    /// A `<script src>` a script inserted (no-cors, like the document's own scripts).
    Script,
    /// A `<link rel="stylesheet">` a script inserted (no-cors).
    Style,
}

/// Response payload returned by a host-supplied live `fetch()` resolver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptFetchResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    /// The body as text, with replacement characters where it is not UTF-8.
    pub body: String,
    /// The bytes received, when `body` cannot stand for them.
    pub binary_body: Option<Vec<u8>>,
}

impl ScriptFetchResponse {
    /// A response whose body is `bytes`, kept as they are when they are not UTF-8 text.
    #[must_use]
    pub fn from_bytes(status: u16, headers: Vec<(String, String)>, bytes: Vec<u8>) -> Self {
        let (body, binary_body) = match String::from_utf8(bytes) {
            Ok(text) => (text, None),
            Err(error) => {
                let bytes = error.into_bytes();
                (String::from_utf8_lossy(&bytes).into_owned(), Some(bytes))
            }
        };
        Self {
            status,
            headers,
            body,
            binary_body,
        }
    }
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

/// Lays the page out for a script that measures it. The host installs one with
/// [`ScriptContext::set_page_layout`].
pub trait PageLayout: Send + fmt::Debug {
    /// Lays `doc` out as it is now and records the rectangle of each element in it.
    /// `external_stylesheets` holds the linked sheets by the address the page gives them.
    /// Returns the sizes of the query containers, or `None` when no layout was made.
    fn lay_out(
        &mut self,
        doc: &mut Document,
        external_stylesheets: &HashMap<String, String>,
    ) -> Option<lumen_css::ContainerSizes>;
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

#[derive(Debug, Clone, Default)]
struct PromiseReaction {
    on_fulfilled: Option<usize>,
    on_rejected: Option<usize>,
    on_finally: Option<usize>,
    child_promise_id: usize,
    /// The coroutine that awaits the promise; the other fields are unused then.
    coroutine: Option<usize>,
    /// The `then` method of the settled value, an object the child promise takes its state
    /// from.
    then_method: Option<usize>,
    /// The callback of `queueMicrotask`, which has no child promise: what it throws is an
    /// uncaught exception.
    is_callback: bool,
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
    /// Resolved with another promise or thenable, so later calls of its resolving functions do
    /// nothing.
    locked: bool,
    /// Rejected by another origin's script, so the page does not hear about it.
    muted: bool,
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
    UrlCanParse,
    UrlSearchParams,
    MutationObserver,
    Proxy,
    /// A callable proxy whose target is a function: the index into `proxies`.
    ProxyCall(usize),
    Promise,
    PromiseResolve(usize),
    PromiseReject(usize),
    /// Executor passed to a `Symbol.species` constructor by `Promise.prototype.then`.
    PromiseCapabilityCapture(usize),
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
    StorageMethod(&'static str),
    PerformanceEntryToJson,
    /// Static methods on `Object` (`Object.defineProperties`, `Object.create`, `Object.assign`, …)
    /// exposed as first-class function values.
    ObjectStaticMethod(&'static str),
    /// `Reflect.apply`, `Reflect.construct` and the other `Reflect` methods.
    ReflectMethod(&'static str),
    NumberStaticMethod(&'static str),
    /// `Date.now`, `Date.parse` and `Date.UTC` read as values.
    DateStaticMethod(&'static str),
    /// A `console` method read as a value (`var log = console.log`).
    ConsoleMethod(&'static str),
    /// `Symbol.for` and `Symbol.keyFor` read as values.
    SymbolStaticMethod(&'static str),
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
    EventTarget,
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
    WindowDispatchEvent,
    /// `CSS.supports(...)`.
    CssSupports,
    Request,
    Headers,
    FormData,
    NoopObserver,
    MessageChannel,
    TextEncoder,
    TextDecoder,
    /// `ArrayBuffer`, `DataView` and the typed array constructors.
    Binary(BinaryKind),
    /// `%TypedArray%`, the parent of the typed array constructors.
    TypedArrayBase,
    /// A method of a buffer, typed array or `DataView` (see `vm::binaries`).
    BinaryMethod(&'static str),
    /// `ArrayBuffer.isView`.
    IsBinaryView,
    CryptoGetRandomValues,
    /// `MessagePort` members (see `vm::message_channel`).
    PortPostMessage,
    PortListener(bool),
    PortNoop,
    PortDeliver,
    /// `XMLHttpRequest` members (see `vm::xhr`).
    Xhr(xhr::XhrMethod),
    /// `Error.prototype.toString`.
    ErrorToString,
    CryptoRandomUuid,
    BigInt,
    BooleanMethod(&'static str),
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
    /// Prototype getters, setters, and computed-name methods declared in the class body
    /// (all non-enumerable per ES6 ClassDefinitionEvaluation).
    non_enumerable_proto: Vec<String>,
    /// Function that assigns the class's instance fields on `this` (see `ClassInitializers`).
    field_init: Option<usize>,
}

#[derive(Debug, Clone)]
enum CallableFn {
    User {
        node: Arc<FnNode>,
        captured: Arc<[Scope]>,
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
    pub(crate) weak_map: usize,
    pub(crate) weak_set: usize,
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
    pub(crate) async_function: usize,
    pub(crate) generator_function: usize,
    pub(crate) async_generator_function: usize,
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
    pub(crate) perf_entry_to_json: usize,
    pub(crate) storage_methods: [(&'static str, usize); 5],
}

#[derive(Debug, Clone)]
pub(crate) struct InstanceState {
    pub(crate) class_fn_id: usize,
    pub(crate) fields: Vec<(String, ScriptValue)>,
    /// Own property names defined with `enumerable: false` on this instance.
    pub(crate) non_enumerable: Vec<String>,
    /// The built-in object an instance of a class that extends `Map`, `Array`, `Promise`...
    /// keeps its contents in.
    pub(crate) base: Option<ScriptValue>,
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
    /// The target when it is an object that is not a node.
    pub(crate) target_object: Option<ScriptValue>,
    pub(crate) current_target: Option<NodeId>,
    pub(crate) default_prevented: bool,
    pub(crate) propagation_stopped: bool,
    /// `stopImmediatePropagation()`: no other listener runs, even of the same target.
    pub(crate) immediately_stopped: bool,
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
    /// Registered on `window`. Its listeners stay on the document root, with those of
    /// `document`.
    window: bool,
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
/// Snapshot of the most recent successful `RegExp` match for legacy static properties
/// (`RegExp.$1`..`$9`, `RegExp.input`/`$_`, `RegExp.lastMatch`/`$&`, `RegExp.lastParen`/`$+`,
/// `RegExp.leftContext`/`$\``, `RegExp.rightContext`/`$'`).
#[derive(Debug, Clone, Default)]
pub(crate) struct RegExpMatchState {
    pub(crate) input: String,
    pub(crate) last_match: String,
    pub(crate) last_paren: String,
    pub(crate) left_context: String,
    pub(crate) right_context: String,
    pub(crate) captures: [String; 9],
}

#[derive(Debug, Clone)]
pub struct ScriptContext {
    limits: ResourceLimits,
    scopes: Vec<Scope>,
    functions: Vec<CallableFn>,
    host_fns: HostFnIds,
    math_methods: NameTable,
    console_methods: NameTable,
    reflect_methods: NameTable,
    computed_styles: crate::computed_style::ComputedStyles,
    node_methods: NameTable,
    /// Extra element/document methods exposed as function values on DOM prototypes.
    dom_methods: NameTable,
    dom_getters: NameTable,
    dom_setters: NameTable,
    object_methods: NameTable,
    number_methods: NameTable,
    /// `Date` and `Symbol` statics as function values, by name.
    date_statics: NameTable,
    symbol_statics: NameTable,
    array_static_methods: NameTable,
    array_methods: NameTable,
    string_methods: NameTable,
    collection_methods: NameTable,
    /// Native methods of the other host classes, by constructor and name (`URL`, `Storage`,
    /// `DOMTokenList`...).
    host_class_methods: IdMap<NameTable>,
    /// The next host method call runs the native method even when a page replaced it: it is
    /// the page calling the original it kept.
    calling_native: bool,
    /// Native methods of promises, numbers and booleans as function values.
    this_methods: NameTable,
    /// `Promise` static methods as function values.
    promise_statics: NameTable,
    date_getters: NameTable,
    regexp_methods: NameTable,
    function_methods: NameTable,
    listeners: Vec<RegisteredListener>,
    readiness: readiness::Readiness,
    timers: Vec<ScheduledTimer>,
    promises: Vec<PromiseEntry>,
    /// Bookkeeping of the pending `Promise.all`/`allSettled`/`any` calls.
    combinators: Vec<PromiseCombinator>,
    /// Transient `(resolve, reject)` slots captured during `NewPromiseCapability(species)`.
    promise_capability_captures: Vec<(ScriptValue, ScriptValue)>,
    microtasks: VecDeque<Microtask>,
    fetch_resources: HashMap<String, (u16, String)>,
    fetch_resolver: HostFetchHook,
    page_layout: Option<Arc<std::sync::Mutex<dyn PageLayout>>>,
    parallel_loads: Option<fn() -> Result<(), LumenError>>,
    early_responses: Vec<parallel_loads::EarlyResponse>,
    interactive_fetch: Option<fn() -> Result<(), LumenError>>,
    pending_fetches: Vec<crate::background_fetch::PendingFetch>,
    pending_xhrs: Vec<crate::background_fetch::PendingXhr>,
    origin: String,
    location_href: String,
    /// `document.referrer`.
    document_referrer: String,
    /// The referrer of what the running module script imports.
    module_referrer: ScriptReferrer,
    viewport_width: u32,
    viewport_height: u32,
    intersection_active: bool,
    intersection_pending: bool,
    intersection_scroll: (f32, f32),
    history_entries: Vec<(String, ScriptValue)>,
    history_index: usize,
    urls: Vec<UrlState>,
    search_params: Vec<SearchParamsState>,
    mutation_observers: Vec<MutationObserverState>,
    proxies: Vec<(ScriptValue, ScriptValue)>,
    instances: Vec<InstanceState>,
    maps: Vec<KeyedList<(ScriptValue, ScriptValue)>>,
    sets: Vec<KeyedList<ScriptValue>>,
    /// Insertion serial of each entry of the map or set with the same index, parallel to its
    /// entries. Serials only grow and are never reused, so \`forEach\` can visit entries added
    /// while it runs and resume correctly after deletions that shift later entries.
    map_serials: Vec<Vec<u64>>,
    set_serials: Vec<Vec<u64>>,
    /// Next insertion serial for the map or set with the same index.
    map_next_serial: Vec<u64>,
    set_next_serial: Vec<u64>,
    /// Properties scripts stored on maps and sets (`map.owner = x`, `set.add = wrapper`), by
    /// collection. The objects that stand for a collection are copies, so they cannot hold them.
    collection_props: HashMap<CollectionSlot, Vec<(String, ScriptValue)>>,
    /// Snapshot cursors backing `createTreeWalker` / `createNodeIterator`.
    walkers: Vec<tree_walker::WalkerState>,
    /// Iterators backing `[Symbol.iterator]()`, `keys()`, `values()` and `entries()` on
    /// `Array`, `String`, ... (snapshots) and on `Set` and `Map` (live, by insertion serial).
    iterators: Vec<BuiltinIterator>,
    /// Properties scripts stored on built-in iterators (`[].keys().foo = fn`), by iterator id.
    /// The objects that stand for an iterator are copies, so they cannot hold them.
    iterator_props: HashMap<usize, Vec<(String, ScriptValue)>>,
    abort_signals: Vec<AbortSignalState>,
    script_events: Vec<ScriptEventState>,
    cookies: HashMap<String, Vec<(String, String)>>,
    cookie_bridge: HostCookieBridge,
    active_super_class: Option<usize>,
    /// Derived classes whose constructor body is running, innermost last: `super()` assigns
    /// the instance fields of the last one once the parent constructor returns.
    constructing_classes: Vec<usize>,
    /// For each of `constructing_classes`, the object the parent constructor returned in
    /// place of `this`.
    constructed_this: Vec<Option<ScriptValue>>,
    /// The arrays being converted to text, to stop at one that contains itself.
    joining: Vec<usize>,
    /// `Boolean`.
    boolean_class: usize,
    /// Constructor that the next function frame runs for, read there as `new.target`.
    pending_new_target: Option<usize>,
    /// Calls of generators and async functions.
    coroutines: Vec<coroutines::CoroutineSlot>,
    /// The error constructors by name.
    error_constructors: NameTable,
    /// What the page asked the host for: see `vm::activation`.
    page_requests: activation::PageRequests,
    /// The functions of the built-in library the engine calls: see `vm::error_events`.
    library: Option<ScriptValue>,
    /// The event about to be dispatched is for the window, not for the document.
    window_dispatch: bool,
    /// An `error` event is being delivered to the page.
    reporting_exception: bool,
    /// The script of the function that failed last, until a promise is rejected for it.
    failed_script: Option<u32>,
    /// Whether the page is being told about unhandled rejections.
    telling_rejections: bool,
    /// Legacy static `RegExp.$1`..`$9` and `input`/`lastMatch`/`leftContext`/`rightContext` state
    /// from the most recent successful regex match (bounded by `max_string_bytes`).
    last_regexp_match: RegExpMatchState,
    /// The exception that stopped a module, and the script it left. Lives within one task.
    module_failure: Option<(ScriptValue, u32)>,
    /// Promises the page was told about that got a handler since.
    late_handled: Vec<usize>,
    /// The labels written before the loop about to start.
    loop_labels: Vec<String>,
    local_storage: HashMap<String, Vec<(String, String)>>,
    session_storage: HashMap<String, Vec<(String, String)>>,
    console_logs: Vec<String>,
    total_script_bytes: usize,
    heap_bytes_used: usize,
    /// Bytes handed back by lexical environments that nothing references any more.
    heap_released: HeapReleaseSink,
    /// Shared large strings (`>= LARGE_STRING_THRESHOLD` bytes) whose backing text has already
    /// been charged to `heap_bytes_used`, keyed by [`JsStr::identity`].
    large_strings: HashMap<usize, (std::sync::Weak<str>, usize)>,
    /// The sampling profiler `LUMEN_JS_PROFILE` turns on.
    profiler: Option<Box<profiler::Profiler>>,
    /// Emptied scope stacks kept for the next function call, so calls do not allocate one.
    spare_scope_stacks: Vec<Vec<Scope>>,
    /// Scope stacks of callers waiting for the call they made to return. They stay on the
    /// context, not on the native stack, so a heap measurement in the middle of a task
    /// still reaches the callers' bindings.
    parked_scopes: Vec<Vec<Scope>>,
    /// Emptied argument lists kept for the next call's arguments.
    spare_arg_lists: Vec<Vec<ScriptValue>>,
    /// Emptied frame environments no closure kept, for the next calls' frames.
    spare_frames: Vec<Scope>,
    /// The registers of the compiled functions that are running: see `vm::bytecode_run`.
    bc_stack: Vec<ScriptValue>,
    /// Environments of running compiled functions that create closures.
    bc_closures: Vec<Vec<Option<Scope>>>,
    /// Iterators of the for...of loops of running compiled functions.
    bc_iterators: Vec<Vec<Option<iteration::ScriptIterator>>>,
    /// Runs every function in the tree walker, to compare it with the bytecode.
    #[cfg(test)]
    pub(crate) tree_walking_only: bool,
    /// Calls that ran as bytecode.
    #[cfg(test)]
    pub(crate) compiled_calls: usize,
    /// Calls before a function without a loop is compiled.
    #[cfg(test)]
    pub(crate) compile_after: u8,
    dom_mutated: bool,
    next_event_id: usize,
    next_timer_id: usize,
    timer_nesting: u8,
    reported_slow_timer: bool,
    next_symbol_id: usize,
    plain_objects: Vec<KeyedList<(String, ScriptValue)>>,
    node_properties: HashMap<NodeId, ObjectProperties>,
    /// The functions of `on...` attributes by their text, `None` for code that does not parse.
    inline_handlers: HashMap<String, Option<usize>>,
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
    tag_interfaces: NameTable,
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
    custom_element_names: IdMap<String>,
    upgraded: HashMap<NodeId, elements::Upgrade>,
    pending_elements: Vec<(NodeId, bool)>,
    /// Attribute reactions of custom elements: see `vm::elements`.
    attribute_reactions: elements::AttributeReactions,
    pending_definitions: HashMap<String, usize>,
    /// Global names of the host constructors (`HTMLElement.name`).
    host_fn_names: IdMap<&'static str>,
    /// The constructor of each kind of host object, by the tag the objects carry.
    tag_classes: NameTable,
    binary_classes: binaries::BinaryClasses,
    fn_prototypes: IdMap<ObjectProperties>,
    /// Descriptor overrides on table-backed prototypes, keyed by their owning function.
    prototype_enumerability: IdMap<std::collections::HashMap<String, bool>>,
    /// Live `ObjectRef` prototypes assigned via `F.prototype = obj`.
    fn_prototype_objects: IdMap<usize>,
    /// The built-in constructor each of those objects stands for, for the built-in ones.
    native_prototype_owners: IdMap<usize>,
    /// Functions whose `prototype` is read through as a value: an instance
    /// (`Sub.prototype = new Base()`), or an object set after the function already made
    /// instances, which keep the prototype they were made with.
    linked_prototypes: IdMap<ScriptValue>,
    /// Script functions that made an instance with the prototype in the tables above.
    constructed: IdSet,
    /// `[[Prototype]]` links of plain objects whose prototype is itself a data object (an
    /// object or array that is not a function's prototype): `Object.create(obj)`,
    /// `Object.setPrototypeOf(o, obj)`. Read through when a property is not found.
    pub(crate) object_prototypes: IdMap<ScriptValue>,
    /// Live `[[Prototype]]` parent links between function prototypes (from `Object.create(Base.prototype)`).
    fn_prototype_parents: IdMap<usize>,
    /// Functions whose `prototype` was set to a host constructor's prototype object
    /// (`w.prototype = HTMLElement.prototype`): both then share that one object.
    /// Prototypes taken from script functions are still copied.
    fn_prototype_aliases: IdMap<usize>,
    /// Interface objects from `vm::interfaces` that descend from `Node`.
    node_interfaces: IdSet,
    /// Body offsets of the script functions running now, innermost last.
    active_origins: Vec<CodeOrigin>,
    /// A synchronous try block with a catch handler is executing.
    inside_try_catch: bool,
    /// The next `call_method` runs a native method value (`Function.prototype.toString.call
    /// (f)`): methods scripts put on the built-in prototypes do not replace it.
    native_receiver_call: bool,
    /// The live `childNodes`, `children` and `attributes` lists scripts hold.
    live_lists: live_lists::LiveLists,
    /// The lists of sheets and rules read last (see `dom_api::cssom`).
    pub(crate) rule_lists: crate::dom_api::cssom::RuleLists,
    /// Names of the scripts run so far ("inline script #3", ...), indexed by `CodeOrigin::script`.
    script_names: Vec<String>,
    /// Where those scripts came from, by the same index.
    script_sources: Vec<error_events::ScriptSource>,
    /// Where the next script that runs came from, when it is not the document's own.
    next_script_source: Option<error_events::ScriptSource>,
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
    non_enumerable: IdMap<std::collections::HashSet<String>>,
    /// What `Object.freeze`, `Object.defineProperty` and the like forbid, by object id.
    restrictions: IdMap<property_ops::Restrictions>,
    /// The shared `timeRemaining` function of idle deadlines, made on first use.
    idle_time_remaining: Option<usize>,
    /// Stack of active module namespace `plain_objects` IDs for `export` statements.
    module_exports_stack: Vec<usize>,
    /// Live ESM export bindings keyed by `ns_id` -> `exported_name` -> `(source_scope, local_name)`.
    module_live_exports: IdMap<HashMap<String, (Scope, String)>>,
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
    /// Sheets of inserted `<link rel="stylesheet">` elements (see `vm::inserted_stylesheets`).
    inserted_stylesheets: inserted_stylesheets::InsertedStylesheets,
    function_properties: IdMap<ObjectProperties>,
    function_getters: IdMap<HashMap<String, (usize, bool, bool)>>,
    /// Static setters of functions (`static set x(v)`, `Object.defineProperty(F, k, { set })`).
    function_setters: IdMap<HashMap<String, usize>>,
    /// `[[Prototype]]` of functions set with `Object.setPrototypeOf(F, G)` (how transpiled
    /// classes inherit static members); classes fall back to their `extends` parent.
    function_parents: IdMap<usize>,
    /// Non-function `[[Prototype]]` of functions set with `Object.setPrototypeOf(fn, obj)`
    /// (used by callable-object patterns such as `unified`/`remark` processors).
    function_proto_objects: IdMap<ScriptValue>,
    /// Set once a script defines an accessor property: see `vm::accessors`.
    accessors_defined: bool,
    /// Standard DOM members already logged as missing: see `vm::dom_support`.
    reported_dom_members: dom_support::ReportedDomMembers,
    virtual_time_ms: u64,
    /// Whether the built-in JavaScript library has run: see `vm::prelude`.
    prelude_loaded: bool,
    /// The globals that exist before any script of the page runs.
    built_in_globals: Arc<HashSet<String>>,
    /// Live heap bytes the prelude holds, which no page is charged for.
    prelude_bytes: usize,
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
mod activation;
mod array_methods;
mod assignment;
mod bigints;
mod binaries;
mod bindings;
mod boxed;
mod builtin_methods;
mod bytecode_closures;
mod bytecode_destructure;
mod bytecode_iter;
mod bytecode_methods;
mod bytecode_run;
mod calls;
mod classes;
mod coercion;
mod collections;
pub(crate) use collections::{BuiltinIterator, Collection, CollectionProjection, CollectionSlot};
mod diagnostics;
mod dom_support;
mod dom_text;
mod elements;
mod embedder;
mod encoding;
mod error_events;
mod errors;
mod eval;
mod event_handlers;
mod events;
mod exec;
mod fetch;
mod gc;
mod globals;
mod heap;
pub(crate) use heap::{
    estimate_value_bytes as style_value_bytes, LARGE_STRING_THRESHOLD as STYLE_LARGE_STRING,
};
mod history;
mod members;
mod method_calls;
mod modules;
mod mutations;
mod native_names;
mod natives;
mod node_properties;
mod object_methods;
mod object_statics;
mod objects;
mod operators;
mod parallel_loads;
mod primitive_methods;
mod profiler;
mod promises;
mod property_ops;
mod prototypes;
mod reduce;
mod regexp;
mod scripts;
mod setup;
mod statics;
mod storage;
mod string_index;
mod timers;
mod urls;
pub use activation::{ClickOutcome, FormSubmission, PageNavigation};
pub use gc::GcStats;
pub use image_events::ImageOutcome;
mod coroutines;
mod image_events;
mod import_map;
mod inserted_scripts;
mod inserted_stylesheets;
pub(crate) mod interfaces;
mod intl;
mod intl_text;
mod iteration;
mod json;
pub(crate) mod live_lists;
pub(crate) mod media;
mod message_channel;
mod native_base;
mod object_events;
mod prelude;
mod random;
mod readiness;
mod reflect;
mod request;
mod stack_guard;
mod string_replace;
pub(crate) mod tree_walker;
mod xhr;

use self::coercion::Hint;

/// An expression as error messages show it.
pub(crate) fn describe_source(expr: &Expr) -> String {
    describe_expr(expr, 4)
}

pub(crate) use self::errors::describe_constructor;

use self::encoding::{
    decode_base64_bounded, decode_data_url_bytes, decode_fetch_data_url, encode_base64,
    percent_decode_uri, percent_encode_uri,
};
use self::errors::{
    abort_to_lumen_error, catchable_error_name, describe_expr, enrich_error_line_col,
    format_js_exception, not_supported_error, nullish_kind, truncate_chars, uncaught_throw_error,
    CodeOrigin,
};
use self::globals::{
    call_global_builtin, css_supports, current_epoch_ms, current_epoch_ms_int,
    dispatches_at_document_root, make_custom_elements_object, make_date_object,
    make_fn_prototype_object, make_navigator_object, make_node_filter_object,
    make_performance_object, node_type_constants, MAX_CUSTOM_ELEMENT_DEFINITIONS,
};
use self::heap::{array_heap_bytes, estimate_value_bytes};
use self::natives::{COLLECTION_METHODS, THIS_METHODS};
pub(crate) use self::operators::same_value_zero;
use self::operators::{array_has_key, assign_op_to_binary, js_to_i32, js_to_u32, strict_eq};
use self::promises::{arena_promise_id, PROMISE_STATICS};
use self::string_index::{resolve_slice_index, str_index_of, str_last_index_of, StringIndexCache};
use self::urls::resolve_relative_http_url;
