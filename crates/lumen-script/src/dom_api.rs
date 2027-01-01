#![forbid(unsafe_code)]

//! Safe arena DOM and CSS selector bindings exposed to `lumen-script`.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::array::{ArrayKind, JsArray};
use lumen_css::{parse_css_color, parse_selector_list};
use lumen_dom::{Document, NodeId, NodeKind};
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};

use crate::url_api::{
    check_url_bytes_limit, parse_absolute_url, parse_location_or_fallback, resolve_url, ParsedUrl,
};
use crate::vm::live_lists::LiveKind;
use crate::vm::tree_walker::WalkerMove;
use crate::vm::{
    Collection, CollectionProjection, CollectionSlot, EventRuntimeState, ScriptContext, ScriptValue,
};

mod adjacent;
pub(crate) mod cssom;
mod shadow;

pub(crate) const TAG_KEY: &str = "__lumen_kind";

/// Arena entry backing a live `URL` host object.
#[derive(Debug, Clone)]
pub(crate) struct UrlState {
    pub(crate) parsed: ParsedUrl,
    pub(crate) search_params_id: usize,
}

/// Arena entry backing a live `URLSearchParams` host object.
#[derive(Debug, Clone)]
pub(crate) struct SearchParamsState {
    pub(crate) entries: Vec<(String, String)>,
    pub(crate) linked_url_id: Option<usize>,
}

/// Options passed to `MutationObserver.observe(target, options)`.
#[derive(Debug, Clone, Default)]
pub(crate) struct MutationObserverOptions {
    pub(crate) child_list: bool,
    pub(crate) attributes: bool,
    pub(crate) character_data: bool,
    pub(crate) subtree: bool,
    pub(crate) attribute_old_value: bool,
    pub(crate) attribute_filter: Option<Vec<String>>,
}

/// Registered target + filter options on a `MutationObserver`.
#[derive(Debug, Clone)]
pub(crate) struct ObservedTarget {
    pub(crate) target: NodeId,
    pub(crate) options: MutationObserverOptions,
}

/// Kind of recorded DOM mutation.
#[derive(Debug, Clone)]
pub(crate) enum MutationKind {
    ChildList {
        added_nodes: Vec<NodeId>,
        removed_nodes: Vec<NodeId>,
    },
    Attributes {
        attribute_name: String,
        old_value: Option<String>,
    },
    CharacterData,
}

/// Queued mutation waiting for microtask delivery or `takeRecords()`.
#[derive(Debug, Clone)]
pub(crate) struct QueuedMutationRecord {
    pub(crate) target: NodeId,
    pub(crate) kind: MutationKind,
}

/// Arena entry backing a live `MutationObserver` host object.
#[derive(Debug, Clone)]
pub(crate) struct MutationObserverState {
    pub(crate) callback_fn_id: usize,
    pub(crate) targets: Vec<ObservedTarget>,
    pub(crate) records: Vec<QueuedMutationRecord>,
}

/// The `window` object. Every `window` is the same object, so this hands out clones of one
/// value per thread (its properties are copied only if a caller changes its copy).
pub(crate) fn inline_style_property_names(
    doc: &Document,
    pairs: &[(String, ScriptValue)],
) -> Vec<String> {
    let Some(node_id) = host_node_id(pairs) else {
        return Vec::new();
    };
    let Some(raw) = doc.get_attribute(node_id, "style") else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for decl in raw.split(';') {
        if let Some((prop, val)) = decl.split_once(':') {
            let prop = prop.trim();
            if !prop.is_empty() && !val.trim().is_empty() {
                let normalized = if prop.starts_with("--") {
                    prop.to_string()
                } else {
                    prop.to_ascii_lowercase()
                };
                if !names.contains(&normalized) {
                    names.push(normalized);
                }
            }
        }
    }
    names
}

pub(crate) fn make_window_object() -> ScriptValue {
    thread_local! {
        static WINDOW: ScriptValue = ScriptValue::Object(
            vec![(TAG_KEY.to_string(), ScriptValue::String("window".into()))].into(),
        );
    }
    WINDOW.with(ScriptValue::clone)
}

pub(crate) fn make_location_object() -> ScriptValue {
    ScriptValue::Object(vec![(TAG_KEY.to_string(), ScriptValue::String("location".into()))].into())
}

pub(crate) fn make_history_object() -> ScriptValue {
    ScriptValue::Object(vec![(TAG_KEY.to_string(), ScriptValue::String("history".into()))].into())
}

pub(crate) fn make_url_object(url_id: usize) -> ScriptValue {
    ScriptValue::Object(
        vec![
            (TAG_KEY.to_string(), ScriptValue::String("url".into())),
            (
                "__lumen_url_id".to_string(),
                ScriptValue::Number(url_id as f64),
            ),
        ]
        .into(),
    )
}

pub(crate) fn make_url_search_params_object(sp_id: usize) -> ScriptValue {
    ScriptValue::Object(
        vec![
            (
                TAG_KEY.to_string(),
                ScriptValue::String("url_search_params".into()),
            ),
            (
                "__lumen_sp_id".to_string(),
                ScriptValue::Number(sp_id as f64),
            ),
        ]
        .into(),
    )
}

pub(crate) fn make_mutation_observer_object(obs_id: usize) -> ScriptValue {
    ScriptValue::Object(
        vec![
            (
                TAG_KEY.to_string(),
                ScriptValue::String("mutation_observer".into()),
            ),
            (
                "__lumen_observer_id".to_string(),
                ScriptValue::Number(obs_id as f64),
            ),
        ]
        .into(),
    )
}

pub(crate) fn make_instance_object(instance_id: usize) -> ScriptValue {
    ScriptValue::Object(
        vec![
            (TAG_KEY.to_string(), ScriptValue::String("instance".into())),
            (
                "__lumen_instance_id".to_string(),
                ScriptValue::Number(instance_id as f64),
            ),
        ]
        .into(),
    )
}

/// The host object that stands for the collection of `kind` whose entries have id `id`.
pub(crate) fn make_collection_object(kind: Collection, id: usize) -> ScriptValue {
    ScriptValue::Object(
        vec![
            (TAG_KEY.to_string(), ScriptValue::String(kind.tag().into())),
            (kind.id_field().to_string(), ScriptValue::Number(id as f64)),
        ]
        .into(),
    )
}

pub(crate) fn make_abort_controller_object(signal_id: usize) -> ScriptValue {
    ScriptValue::Object(
        vec![
            (
                TAG_KEY.to_string(),
                ScriptValue::String("abort_controller".into()),
            ),
            (
                "__lumen_signal_id".to_string(),
                ScriptValue::Number(signal_id as f64),
            ),
        ]
        .into(),
    )
}

pub(crate) fn make_abort_signal_object(signal_id: usize) -> ScriptValue {
    ScriptValue::Object(
        vec![
            (
                TAG_KEY.to_string(),
                ScriptValue::String("abort_signal".into()),
            ),
            (
                "__lumen_signal_id".to_string(),
                ScriptValue::Number(signal_id as f64),
            ),
        ]
        .into(),
    )
}

pub(crate) fn make_script_event_object(event_id: usize) -> ScriptValue {
    ScriptValue::Object(
        vec![
            (
                TAG_KEY.to_string(),
                ScriptValue::String("script_event".into()),
            ),
            (
                "__lumen_event_id".to_string(),
                ScriptValue::Number(event_id as f64),
            ),
        ]
        .into(),
    )
}

/// Marks the document object of template contents (see [`make_inert_document_object`]).
const INERT_KEY: &str = "__lumen_inert";

/// The document that owns the contents of `<template>` elements. As in browsers it has no
/// browsing context: elements it creates are not upgraded to custom elements, so frameworks
/// that build nodes inside template contents (Polymer turning `<template is="dom-if">` into
/// `<dom-if>`) do not run element code there. It is a different object from `document`.
pub(crate) fn make_inert_document_object() -> ScriptValue {
    ScriptValue::Object(
        vec![
            (TAG_KEY.to_string(), ScriptValue::String("document".into())),
            (INERT_KEY.to_string(), ScriptValue::Bool(true)),
        ]
        .into(),
    )
}

pub(crate) fn is_inert_document(pairs: &[(String, ScriptValue)]) -> bool {
    pairs
        .iter()
        .any(|(key, value)| key == INERT_KEY && matches!(value, ScriptValue::Bool(true)))
}

pub(crate) fn make_document_object() -> ScriptValue {
    ScriptValue::Object(vec![(TAG_KEY.to_string(), ScriptValue::String("document".into()))].into())
}

/// The value scripts see for `node`: the `document` object for the root of the tree.
fn node_or_document(doc: &Document, node: NodeId) -> ScriptValue {
    if node == doc.root() {
        make_document_object()
    } else {
        ScriptValue::Element(node)
    }
}

pub(crate) fn make_console_object() -> ScriptValue {
    ScriptValue::Object(vec![(TAG_KEY.to_string(), ScriptValue::String("console".into()))].into())
}

pub(crate) fn make_math_object() -> ScriptValue {
    ScriptValue::Object(
        vec![
            (TAG_KEY.to_string(), ScriptValue::String("math".into())),
            ("PI".to_string(), ScriptValue::Number(std::f64::consts::PI)),
            ("E".to_string(), ScriptValue::Number(std::f64::consts::E)),
            (
                "LN10".to_string(),
                ScriptValue::Number(std::f64::consts::LN_10),
            ),
            (
                "LN2".to_string(),
                ScriptValue::Number(std::f64::consts::LN_2),
            ),
            (
                "LOG10E".to_string(),
                ScriptValue::Number(std::f64::consts::LOG10_E),
            ),
            (
                "LOG2E".to_string(),
                ScriptValue::Number(std::f64::consts::LOG2_E),
            ),
            (
                "SQRT1_2".to_string(),
                ScriptValue::Number(std::f64::consts::FRAC_1_SQRT_2),
            ),
            (
                "SQRT2".to_string(),
                ScriptValue::Number(std::f64::consts::SQRT_2),
            ),
        ]
        .into(),
    )
}

pub(crate) fn make_reflect_object() -> ScriptValue {
    ScriptValue::Object(vec![(TAG_KEY.to_string(), ScriptValue::String("reflect".into()))].into())
}

pub(crate) fn make_json_object() -> ScriptValue {
    ScriptValue::Object(vec![(TAG_KEY.to_string(), ScriptValue::String("json".into()))].into())
}

pub(crate) fn make_classlist_object(node_id: NodeId) -> ScriptValue {
    ScriptValue::Object(
        vec![
            (TAG_KEY.to_string(), ScriptValue::String("classList".into())),
            ("__lumen_node".to_string(), ScriptValue::Element(node_id)),
        ]
        .into(),
    )
}

/// How `console.log` shows a value: an error object as `Name: message` (with its stack when it
/// has one), everything else as its string form.
pub(crate) fn console_text(ctx: &ScriptContext, value: &ScriptValue) -> String {
    let field = |key: &str| -> Option<ScriptValue> {
        if let Some(props) = ctx.object_properties(value) {
            if host_object_tag(props) == Some("instance") {
                let id = host_usize_field(props, "__lumen_instance_id")?;
                return Some(ctx.instance_property(id, key))
                    .filter(|v| !matches!(v, ScriptValue::Undefined));
            }
            return props.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
        }
        None
    };
    let text = match field("message") {
        Some(message) => match field("name") {
            Some(name) => format!("{}: {}", name.to_js_string(), message.to_js_string()),
            None => ctx
                .error_text(value)
                .unwrap_or_else(|| message.to_js_string()),
        },
        None => return ctx.coerce_string(value),
    };
    match field("stack").map(|stack| stack.to_js_string()) {
        Some(stack) if !stack.is_empty() && stack != text => {
            let frames = stack.strip_prefix(&text).unwrap_or(&stack).trim();
            format!("{text} [stack: {}]", truncate_console(frames, 400))
        }
        _ => text,
    }
}

fn truncate_console(text: &str, max: usize) -> &str {
    match text.char_indices().nth(max) {
        Some((cut, _)) => &text[..cut],
        None => text,
    }
}

/// `relList` of `<link>`, `<a>`, `<area>` and `<form>`: a DOMTokenList over `rel`.
fn make_rel_list_object(node_id: NodeId) -> ScriptValue {
    ScriptValue::Object(
        vec![
            (TAG_KEY.to_string(), ScriptValue::String("relList".into())),
            ("__lumen_node".to_string(), ScriptValue::Element(node_id)),
        ]
        .into(),
    )
}

/// The `rel` keywords `relList.supports()` answers `true` for.
const SUPPORTED_REL_TOKENS: &[&str] = &[
    "stylesheet",
    "icon",
    "preload",
    "prefetch",
    "dns-prefetch",
    "preconnect",
    "modulepreload",
    "alternate",
    "canonical",
    "manifest",
    "noopener",
    "noreferrer",
    "nofollow",
    "next",
    "prev",
    "search",
    "author",
    "license",
    "help",
    "bookmark",
    "external",
    "opener",
];

fn rel_tokens(doc: &Document, node_id: NodeId) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    for token in doc
        .get_attribute(node_id, "rel")
        .unwrap_or_default()
        .split_ascii_whitespace()
    {
        if !tokens.iter().any(|seen| seen == token) {
            tokens.push(token.to_string());
        }
    }
    tokens
}

fn rel_list_property(doc: &Document, node_id: NodeId, prop: &str) -> Option<ScriptValue> {
    let tokens = rel_tokens(doc, node_id);
    match prop {
        "length" => Some(ScriptValue::Number(tokens.len() as f64)),
        "value" => Some(ScriptValue::String(tokens.join(" ").into())),
        _ => match prop.parse::<usize>() {
            Ok(index) if index.to_string() == prop => {
                Some(tokens.get(index).map_or(ScriptValue::Undefined, |token| {
                    ScriptValue::String(token.clone().into())
                }))
            }
            _ => None,
        },
    }
}

fn call_rel_list_method(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    node_id: NodeId,
    method: &str,
    args: &[ScriptValue],
) -> Result<Option<ScriptValue>, LumenError> {
    let first = args
        .first()
        .map(ScriptValue::to_js_string)
        .unwrap_or_default();
    let mut tokens = rel_tokens(doc, node_id);
    let result = match method {
        "supports" => {
            let token = first.to_ascii_lowercase();
            return Ok(Some(ScriptValue::Bool(
                SUPPORTED_REL_TOKENS.contains(&token.as_str()),
            )));
        }
        "contains" => return Ok(Some(ScriptValue::Bool(tokens.contains(&first)))),
        "toString" => return Ok(Some(ScriptValue::String(tokens.join(" ").into()))),
        "item" => {
            let index = args.first().map_or(0.0, ScriptValue::to_number);
            return Ok(Some(
                tokens
                    .get(index as usize)
                    .filter(|_| index >= 0.0)
                    .map_or(ScriptValue::Null, |token| {
                        ScriptValue::String(token.clone().into())
                    }),
            ));
        }
        "add" => {
            for arg in args {
                let token = arg.to_js_string();
                if !tokens.contains(&token) {
                    tokens.push(token);
                }
            }
            ScriptValue::Undefined
        }
        "remove" => {
            let removed: Vec<String> = args.iter().map(ScriptValue::to_js_string).collect();
            tokens.retain(|token| !removed.contains(token));
            ScriptValue::Undefined
        }
        "toggle" => {
            let present = tokens.contains(&first);
            let force = args.get(1).map(ScriptValue::is_truthy);
            let keep = force.unwrap_or(!present);
            if keep && !present {
                tokens.push(first);
            } else if !keep && present {
                tokens.retain(|token| *token != first);
            }
            ScriptValue::Bool(keep)
        }
        _ => return Ok(None),
    };
    doc.set_attribute(node_id, "rel", &tokens.join(" "))?;
    record_attr_mutation(ctx, doc, node_id, "rel")?;
    Ok(Some(result))
}

pub(crate) fn make_style_object(node_id: NodeId) -> ScriptValue {
    ScriptValue::Object(
        vec![
            (TAG_KEY.to_string(), ScriptValue::String("style".into())),
            ("__lumen_node".to_string(), ScriptValue::Element(node_id)),
        ]
        .into(),
    )
}

pub(crate) fn make_dataset_object(node_id: NodeId) -> ScriptValue {
    ScriptValue::Object(
        vec![
            (TAG_KEY.to_string(), ScriptValue::String("dataset".into())),
            ("__lumen_node".to_string(), ScriptValue::Element(node_id)),
        ]
        .into(),
    )
}

pub(crate) fn make_storage_object(kind: &str) -> ScriptValue {
    ScriptValue::Object(
        vec![
            (TAG_KEY.to_string(), ScriptValue::String("storage".into())),
            (
                "__lumen_storage".to_string(),
                ScriptValue::String(kind.to_string().into()),
            ),
        ]
        .into(),
    )
}

pub(crate) fn make_canvas2d_object(node_id: NodeId) -> ScriptValue {
    ScriptValue::Object(
        vec![
            (TAG_KEY.to_string(), ScriptValue::String("canvas2d".into())),
            ("__lumen_node".to_string(), ScriptValue::Element(node_id)),
        ]
        .into(),
    )
}

pub(crate) fn make_headers_object(headers: &[(String, String)]) -> ScriptValue {
    let entries: Vec<ScriptValue> = headers
        .iter()
        .map(|(k, v)| {
            ScriptValue::Array(JsArray::from(vec![
                ScriptValue::String(k.to_ascii_lowercase().into()),
                ScriptValue::String(v.clone().into()),
            ]))
        })
        .collect();
    ScriptValue::Object(
        vec![
            (TAG_KEY.to_string(), ScriptValue::String("headers".into())),
            (
                "__lumen_headers".to_string(),
                ScriptValue::Array(JsArray::from(entries)),
            ),
        ]
        .into(),
    )
}

pub(crate) fn make_fetch_response_object(
    status: u16,
    headers: &[(String, String)],
    body: String,
) -> ScriptValue {
    let ok = (200..300).contains(&status);
    let response_type = if status == 0 { "opaque" } else { "default" };
    ScriptValue::Object(
        vec![
            (
                TAG_KEY.to_string(),
                ScriptValue::String("fetch_response".into()),
            ),
            (
                "type".to_string(),
                ScriptValue::String(response_type.into()),
            ),
            ("status".to_string(), ScriptValue::Number(f64::from(status))),
            ("ok".to_string(), ScriptValue::Bool(ok)),
            ("headers".to_string(), make_headers_object(headers)),
            ("__lumen_body".to_string(), ScriptValue::String(body.into())),
        ]
        .into(),
    )
}

pub(crate) fn make_arena_promise_object(promise_id: usize) -> ScriptValue {
    ScriptValue::Object(
        vec![
            (
                TAG_KEY.to_string(),
                ScriptValue::String("arena_promise".into()),
            ),
            (
                "__lumen_promise_id".to_string(),
                ScriptValue::Number(promise_id as f64),
            ),
        ]
        .into(),
    )
}

pub(crate) fn make_settled_promise(value: ScriptValue) -> ScriptValue {
    ScriptValue::Object(
        vec![
            (TAG_KEY.to_string(), ScriptValue::String("promise".into())),
            ("__lumen_value".to_string(), value),
        ]
        .into(),
    )
}

pub(crate) fn make_rejected_promise(err_msg: String) -> ScriptValue {
    ScriptValue::Object(
        vec![
            (TAG_KEY.to_string(), ScriptValue::String("promise".into())),
            (
                "__lumen_error".to_string(),
                ScriptValue::String(err_msg.into()),
            ),
        ]
        .into(),
    )
}

pub(crate) fn make_event_object(
    event_id: usize,
    event_type: &str,
    target: NodeId,
    current_target: NodeId,
    key: Option<&str>,
    value: Option<&str>,
) -> ScriptValue {
    ScriptValue::Object(
        vec![
            (TAG_KEY.to_string(), ScriptValue::String("event".into())),
            (
                "__lumen_event_id".to_string(),
                ScriptValue::Number(event_id as f64),
            ),
            (
                "type".to_string(),
                ScriptValue::String(event_type.to_string().into()),
            ),
            ("target".to_string(), ScriptValue::Element(target)),
            (
                "currentTarget".to_string(),
                ScriptValue::Element(current_target),
            ),
            (
                "key".to_string(),
                key.map_or(ScriptValue::Undefined, |k| {
                    ScriptValue::String(k.to_string().into())
                }),
            ),
            (
                "value".to_string(),
                value.map_or(ScriptValue::Undefined, |v| {
                    ScriptValue::String(v.to_string().into())
                }),
            ),
        ]
        .into(),
    )
}

pub(crate) fn host_object_tag(pairs: &[(String, ScriptValue)]) -> Option<&str> {
    pairs
        .iter()
        .find(|(k, _)| crate::text_eq::same_key(k, TAG_KEY))
        .and_then(|(_, v)| match v {
            ScriptValue::String(s) => Some(s.as_str()),
            _ => None,
        })
}

fn host_node_id(pairs: &[(String, ScriptValue)]) -> Option<NodeId> {
    pairs
        .iter()
        .find(|(k, _)| k == "__lumen_node")
        .and_then(|(_, v)| match v {
            ScriptValue::Element(id) => Some(*id),
            _ => None,
        })
}

fn host_event_id(pairs: &[(String, ScriptValue)]) -> Option<usize> {
    pairs
        .iter()
        .find(|(k, _)| k == "__lumen_event_id")
        .and_then(|(_, v)| match v {
            ScriptValue::Number(n) if *n >= 0.0 => Some(*n as usize),
            _ => None,
        })
}

pub(crate) fn host_storage_is_local(pairs: &[(String, ScriptValue)]) -> Option<bool> {
    pairs
        .iter()
        .find(|(k, _)| k == "__lumen_storage")
        .and_then(|(_, v)| match v {
            ScriptValue::String(s) if s == "local" => Some(true),
            ScriptValue::String(s) if s == "session" => Some(false),
            _ => None,
        })
}

pub(crate) fn host_usize_field(pairs: &[(String, ScriptValue)], field: &str) -> Option<usize> {
    pairs
        .iter()
        .find(|(k, _)| crate::text_eq::same_key(k, field))
        .and_then(|(_, v)| match v {
            ScriptValue::Number(n) if *n >= 0.0 && n.is_finite() => Some(*n as usize),
            _ => None,
        })
}

/// The field that tells two host objects of the same kind apart when nothing else does.
const IDENTITY_KEY: &str = "__lumen_identity";

/// A field no other object has, for host objects held by value. Copies of the object keep it, so
/// they stay equal to each other and differ from every other object.
pub(crate) fn new_identity() -> (String, ScriptValue) {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    (IDENTITY_KEY.to_owned(), ScriptValue::Number(id as f64))
}

/// The identity of the attribute `name` of `node`, the same each time it is read.
fn attribute_identity(node: NodeId, name: &str) -> (String, ScriptValue) {
    (
        IDENTITY_KEY.to_owned(),
        ScriptValue::String(format!("{} {name}", node.0).into()),
    )
}

/// Whether two host objects, which scripts hold by value, stand for the same object (`===`).
pub(crate) fn host_object_identity_eq(
    left: &[(String, ScriptValue)],
    right: &[(String, ScriptValue)],
) -> bool {
    let kind = host_object_tag(left);
    if kind != host_object_tag(right) {
        return false;
    }
    let same_field = |field: &str| {
        let id = host_usize_field(left, field);
        id.is_some() && id == host_usize_field(right, field)
    };
    match kind.unwrap_or_default() {
        "document" => is_inert_document(left) == is_inert_document(right),
        "window" | "location" | "history" | "console" | "math" | "json" | "performance"
        | "custom_elements" | "reflect" | "dom_implementation" | "selection" => true,
        "date" => match (crate::vm::date_epoch(left), crate::vm::date_epoch(right)) {
            (Some(a), Some(b)) => a.same_array(b),
            _ => false,
        },
        "storage" => host_storage_is_local(left) == host_storage_is_local(right),
        "url" => same_field("__lumen_url_id"),
        "url_search_params" => same_field("__lumen_sp_id"),
        "mutation_observer" => same_field("__lumen_observer_id"),
        "arena_promise" => same_field("__lumen_promise_id"),
        "fn_prototype" => same_field("__lumen_fn_id"),
        "instance" => same_field("__lumen_instance_id"),
        "map" | "weak_map" => same_field("__lumen_map_id"),
        "set" | "weak_set" => same_field("__lumen_set_id"),
        "proxy" => same_field("__lumen_proxy_id"),
        "iterator" => same_field("__lumen_iter_id"),
        "generator" | "async_generator" => same_field("__lumen_coroutine_id"),
        "tree_walker" => same_field("__lumen_walker_id"),
        "abort_controller" | "abort_signal" => same_field("__lumen_signal_id"),
        "script_event" => same_field("__lumen_event_id"),
        "classList" | "relList" | "style" | "dataset" | "canvas2d" => {
            host_node_id(left).is_some() && host_node_id(left) == host_node_id(right)
        }
        _ => {
            let identity = |pairs: &[(String, ScriptValue)]| {
                pairs.iter().position(|(key, _)| key == IDENTITY_KEY)
            };
            match (identity(left), identity(right)) {
                (Some(a), Some(b)) => left[a].1 == right[b].1,
                _ => false,
            }
        }
    }
}

/// `event.composedPath()`: the target, its ancestors, then `document` and `window` when the
/// target is in the document. Empty for an event that is not being dispatched.
fn event_path(doc: &Document, target: Option<NodeId>) -> Vec<ScriptValue> {
    let mut path = Vec::new();
    let mut node = target;
    while let Some(id) = node {
        let Some(current) = doc.node(id) else {
            break;
        };
        if matches!(current.kind, NodeKind::Document) {
            path.push(make_document_object());
            path.push(make_window_object());
            break;
        }
        path.push(ScriptValue::Element(id));
        node = current.parent;
    }
    path
}

fn direct_child_nodes(doc: &Document, parent: NodeId) -> Vec<NodeId> {
    let first = doc.node(parent).and_then(|node| node.first_child);
    std::iter::successors(first, |&id| doc.node(id).and_then(|node| node.next_sibling)).collect()
}

fn record_attr_mutation(
    ctx: &mut ScriptContext,
    doc: &Document,
    node_id: NodeId,
    attr_name: &str,
) -> Result<(), LumenError> {
    record_attr_mutation_with_old(ctx, doc, node_id, attr_name, None)
}

fn record_attr_mutation_with_old(
    ctx: &mut ScriptContext,
    doc: &Document,
    node_id: NodeId,
    attr_name: &str,
    old_value: Option<String>,
) -> Result<(), LumenError> {
    ctx.record_mutation(
        doc,
        node_id,
        MutationKind::Attributes {
            attribute_name: attr_name.to_string(),
            old_value,
        },
    )
}

/// Name and value of every attribute of an element, in document order.
/// `Attr`-like objects for the attributes of `node_id`, in order.
pub(crate) fn attribute_objects(doc: &Document, node_id: NodeId) -> Vec<ScriptValue> {
    element_attributes(doc, node_id)
        .into_iter()
        .map(|(name, value)| {
            ScriptValue::Object(
                vec![
                    attribute_identity(node_id, &name),
                    ("name".to_string(), ScriptValue::String(name.clone().into())),
                    (
                        "localName".to_string(),
                        ScriptValue::String(name.clone().into()),
                    ),
                    ("nodeName".to_string(), ScriptValue::String(name.into())),
                    (
                        "value".to_string(),
                        ScriptValue::String(value.clone().into()),
                    ),
                    ("nodeValue".to_string(), ScriptValue::String(value.into())),
                    ("specified".to_string(), ScriptValue::Bool(true)),
                ]
                .into(),
            )
        })
        .collect()
}

fn element_attributes(doc: &Document, node_id: NodeId) -> Vec<(String, String)> {
    match doc.node(node_id).map(|node| &node.kind) {
        Some(NodeKind::Element(el)) => el
            .attributes
            .iter()
            .map(|attr| (doc.resolve_atom(attr.name).to_string(), attr.value.clone()))
            .collect(),
        _ => Vec::new(),
    }
}

fn camel_to_kebab(prop: &str) -> String {
    let mut out = String::with_capacity(prop.len() + 4);
    for ch in prop.chars() {
        if ch.is_ascii_uppercase() {
            if !out.is_empty() {
                out.push('-');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

/// Whether `prop` of an element is read from the layout of the page.
pub(crate) fn is_geometry_property(prop: &str) -> bool {
    matches!(
        prop,
        "clientWidth"
            | "clientHeight"
            | "offsetWidth"
            | "offsetHeight"
            | "offsetLeft"
            | "offsetTop"
            | "scrollWidth"
            | "scrollHeight"
    )
}

/// The integer box metrics of an element (`clientWidth`, `offsetTop`, ...), from its laid-out
/// rectangle. Lumen does not track borders or scroll offsets, so the client box equals the
/// border box and `clientTop`/`clientLeft` are 0. As in browsers, the client size of the root
/// element is the viewport.
fn element_geometry(ctx: &ScriptContext, doc: &Document, node_id: NodeId, prop: &str) -> f64 {
    let is_root = doc.parent_element(node_id).is_none() && doc.tag_name(node_id) == Some("html");
    if is_root && matches!(prop, "clientWidth" | "clientHeight") {
        let (width, height) = ctx.viewport_size();
        return f64::from(if prop == "clientWidth" { width } else { height });
    }
    let (x, y, width, height) = doc.layout_rect_or_estimate(node_id);
    let value = match prop {
        "clientWidth" | "offsetWidth" | "scrollWidth" => width,
        "clientHeight" | "offsetHeight" | "scrollHeight" => height,
        "offsetLeft" => x,
        "offsetTop" => y,
        _ => 0.0,
    };
    f64::from(value).round()
}

pub(crate) fn get_element_property(
    ctx: &ScriptContext,
    doc: &Document,
    node_id: NodeId,
    prop: &str,
) -> Result<ScriptValue, LumenError> {
    if let Some(value) = shadow::shadow_property(ctx, doc, node_id, prop) {
        return Ok(value);
    }
    if prop == "sheet" {
        if let Some(sheet) = cssom::element_sheet(doc, node_id) {
            return Ok(sheet);
        }
    }
    match prop {
        // The address, as written, of the image an `<img>` shows.
        "__lumen_image_source" => {
            let (width, height) = ctx.viewport_size();
            let media = lumen_css::MediaContext::new(width, height);
            Ok(ScriptValue::String(
                lumen_css::image_source(doc, node_id, &media)
                    .map_or_else(String::new, |source| source.url)
                    .into(),
            ))
        }
        "isConnected" => Ok(ScriptValue::Bool(doc.is_connected(node_id))),
        "clientWidth" | "clientHeight" | "clientTop" | "clientLeft" | "offsetWidth"
        | "offsetHeight" | "offsetLeft" | "offsetTop" | "scrollWidth" | "scrollHeight"
            if doc.tag_name(node_id).is_some() =>
        {
            Ok(ScriptValue::Number(element_geometry(
                ctx, doc, node_id, prop,
            )))
        }
        // Live: removing attributes shrinks the list a script holds.
        "attributes" if doc.tag_name(node_id).is_some() => Ok(ScriptValue::Array(ctx.live_list(
            doc,
            node_id,
            LiveKind::Attributes,
        ))),
        "id" => Ok(ScriptValue::String(
            doc.get_attribute(node_id, "id")
                .unwrap_or("")
                .to_string()
                .into(),
        )),
        // Reflected string attributes that read as "" when absent.
        "lang" | "dir" | "title"
            if matches!(
                doc.node(node_id).map(|n| &n.kind),
                Some(NodeKind::Element(_))
            ) =>
        {
            Ok(ScriptValue::String(
                doc.get_attribute(node_id, prop)
                    .unwrap_or("")
                    .to_string()
                    .into(),
            ))
        }
        "rel" if element_has_rel_list(doc, node_id) => Ok(ScriptValue::String(
            doc.get_attribute(node_id, "rel")
                .unwrap_or("")
                .to_string()
                .into(),
        )),
        "src"
            if matches!(
                doc.tag_name(node_id),
                Some("script" | "img" | "source" | "iframe")
            ) =>
        {
            let Some(raw) = doc.get_attribute(node_id, "src") else {
                return Ok(ScriptValue::String(String::new().into()));
            };
            let url = ctx.reflected_url("src", raw)?;
            Ok(ScriptValue::String(
                (url.map_or_else(|| raw.to_owned(), |url| url.href)).into(),
            ))
        }
        "href" | "hostname" | "origin" | "protocol" | "host" | "port" | "pathname" | "search"
        | "hash"
            if matches!(doc.tag_name(node_id), Some("a" | "area" | "link")) =>
        {
            let Some(raw) = doc.get_attribute(node_id, "href") else {
                return Ok(ScriptValue::String(String::new().into()));
            };
            let Some(url) = ctx.reflected_url("href", raw)? else {
                return Ok(ScriptValue::String(if prop == "href" {
                    raw.to_owned().into()
                } else {
                    String::new().into()
                }));
            };
            Ok(ScriptValue::String(
                url.component(prop).unwrap_or(url.href).into(),
            ))
        }
        "tagName" if ctx.is_fragment(node_id) => Ok(ScriptValue::Undefined),
        "tagName" => Ok(doc
            .tag_name(node_id)
            .map(|tag| ScriptValue::String(shown_tag_name(tag).into()))
            .unwrap_or(ScriptValue::Undefined)),
        "textContent" | "innerText" => Ok(ScriptValue::String(doc.text_content(node_id).into())),
        // CharacterData: the text of a text or comment node; `nodeValue` is null elsewhere.
        "data" | "nodeValue" | "length" | "wholeText"
            if matches!(
                doc.node(node_id).map(|n| &n.kind),
                Some(NodeKind::Text(_) | NodeKind::Comment(_))
            ) =>
        {
            let text = doc.text_content(node_id);
            Ok(if prop == "length" {
                ScriptValue::Number(text.encode_utf16().count() as f64)
            } else {
                ScriptValue::String(text.into())
            })
        }
        "nodeValue" => Ok(ScriptValue::Null),
        "innerHTML" => {
            let html = serialize_html(
                doc,
                node_id,
                false,
                &ctx.template_contents,
                ctx.limits().inner_html_limit(),
            )?;
            Ok(ScriptValue::String(html.into()))
        }
        // The value of a `<select>` is that of its chosen option (`prelude/dom.js`).
        "value" if doc.tag_name(node_id) != Some("select") && !is_custom_element(doc, node_id) => {
            Ok(ScriptValue::String(
                if doc.tag_name(node_id) == Some("textarea") {
                    doc.textarea_value(node_id).into()
                } else if doc.tag_name(node_id) == Some("option")
                    && doc.get_attribute(node_id, "value").is_none()
                {
                    // Without the attribute, an option is worth its text.
                    let text = doc.text_content(node_id);
                    let words: Vec<&str> = text.split_ascii_whitespace().collect();
                    words.join(" ").into()
                } else {
                    doc.get_attribute(node_id, "value")
                        .unwrap_or("")
                        .to_owned()
                        .into()
                },
            ))
        }
        "checked" => Ok(ScriptValue::Bool(
            doc.get_attribute(node_id, "checked").is_some(),
        )),
        "open" if has_open_state(doc, node_id) => Ok(ScriptValue::Bool(
            doc.get_attribute(node_id, "open").is_some(),
        )),
        "disabled" => Ok(ScriptValue::Bool(
            doc.get_attribute(node_id, "disabled").is_some(),
        )),
        // A fragment or shadow root is a parent node but never a parent element.
        "parentElement" => Ok(doc
            .parent_element(node_id)
            .filter(|&parent| !ctx.is_fragment(parent) && !doc.is_shadow_root(parent))
            .map_or(ScriptValue::Null, ScriptValue::Element)),
        "parentNode" => Ok(doc
            .parent_element(node_id)
            .map_or(ScriptValue::Null, ScriptValue::Element)),
        "children" => Ok(ScriptValue::Array(ctx.live_list(
            doc,
            node_id,
            LiveKind::Children,
        ))),
        "firstElementChild" => Ok(doc
            .element_children(node_id)
            .into_iter()
            .next()
            .map_or(ScriptValue::Null, ScriptValue::Element)),
        "lastElementChild" => Ok(doc
            .element_children(node_id)
            .into_iter()
            .last()
            .map_or(ScriptValue::Null, ScriptValue::Element)),
        "className" => Ok(ScriptValue::String(
            (doc.get_attribute(node_id, "class")
                .unwrap_or("")
                .to_string())
            .into(),
        )),
        "width" => {
            if doc
                .tag_name(node_id)
                .is_some_and(|t| t.eq_ignore_ascii_case("canvas"))
            {
                Ok(ScriptValue::Number(f64::from(
                    doc.canvas_dimensions(node_id).0,
                )))
            } else {
                Ok(doc
                    .get_attribute(node_id, "width")
                    .map_or(ScriptValue::Undefined, |s| {
                        ScriptValue::String(s.to_string().into())
                    }))
            }
        }
        "height" => {
            if doc
                .tag_name(node_id)
                .is_some_and(|t| t.eq_ignore_ascii_case("canvas"))
            {
                Ok(ScriptValue::Number(f64::from(
                    doc.canvas_dimensions(node_id).1,
                )))
            } else {
                Ok(doc
                    .get_attribute(node_id, "height")
                    .map_or(ScriptValue::Undefined, |s| {
                        ScriptValue::String(s.to_string().into())
                    }))
            }
        }
        "classList" => Ok(make_classlist_object(node_id)),
        "relList" if element_has_rel_list(doc, node_id) => Ok(make_rel_list_object(node_id)),
        "style" => Ok(make_style_object(node_id)),
        "dataset" => Ok(make_dataset_object(node_id)),
        "ownerDocument" if ctx.in_template_content(doc, node_id) => {
            Ok(make_inert_document_object())
        }
        "ownerDocument" => Ok(make_document_object()),
        "content"
            if doc
                .tag_name(node_id)
                .is_some_and(|t| t.eq_ignore_ascii_case("template")) =>
        {
            Ok(ScriptValue::Element(
                ctx.template_contents
                    .get(&node_id)
                    .copied()
                    .unwrap_or(node_id),
            ))
        }
        "childNodes" => Ok(ScriptValue::Array(ctx.live_list(
            doc,
            node_id,
            LiveKind::ChildNodes,
        ))),
        "firstChild" => Ok(doc
            .node(node_id)
            .and_then(|n| n.first_child)
            .map_or(ScriptValue::Null, ScriptValue::Element)),
        "lastChild" => Ok(doc
            .node(node_id)
            .and_then(|n| n.last_child)
            .map_or(ScriptValue::Null, ScriptValue::Element)),
        "nextSibling" => Ok(doc
            .node(node_id)
            .and_then(|n| n.next_sibling)
            .map_or(ScriptValue::Null, ScriptValue::Element)),
        "previousSibling" => Ok(doc
            .node(node_id)
            .and_then(|n| n.prev_sibling)
            .map_or(ScriptValue::Null, ScriptValue::Element)),
        "nextElementSibling" => {
            let mut cur = doc.node(node_id).and_then(|n| n.next_sibling);
            while let Some(sib) = cur {
                if matches!(doc.node(sib).map(|n| &n.kind), Some(NodeKind::Element(_))) {
                    return Ok(ScriptValue::Element(sib));
                }
                cur = doc.node(sib).and_then(|n| n.next_sibling);
            }
            Ok(ScriptValue::Null)
        }
        "previousElementSibling" => {
            let mut cur = doc.node(node_id).and_then(|n| n.prev_sibling);
            while let Some(sib) = cur {
                if matches!(doc.node(sib).map(|n| &n.kind), Some(NodeKind::Element(_))) {
                    return Ok(ScriptValue::Element(sib));
                }
                cur = doc.node(sib).and_then(|n| n.prev_sibling);
            }
            Ok(ScriptValue::Null)
        }
        "nodeType" if ctx.is_fragment(node_id) => Ok(ScriptValue::Number(11.0)),
        "nodeName" if ctx.is_fragment(node_id) => {
            Ok(ScriptValue::String("#document-fragment".into()))
        }
        "nodeType" => {
            let ty = match doc.node(node_id).map(|n| &n.kind) {
                Some(NodeKind::Element(_)) => 1.0,
                Some(NodeKind::Text(_)) => 3.0,
                Some(NodeKind::Comment(_)) => 8.0,
                Some(NodeKind::Document) => 9.0,
                None => 0.0,
            };
            Ok(ScriptValue::Number(ty))
        }
        "nodeName" => {
            let name = match doc.node(node_id).map(|n| &n.kind) {
                Some(NodeKind::Element(_)) => shown_tag_name(doc.tag_name(node_id).unwrap_or("")),
                Some(NodeKind::Text(_)) => "#text".to_string(),
                Some(NodeKind::Comment(_)) => "#comment".to_string(),
                Some(NodeKind::Document) => "#document".to_string(),
                None => String::new(),
            };
            Ok(ScriptValue::String(name.into()))
        }
        "localName" => Ok(doc.tag_name(node_id).map_or(ScriptValue::Null, |t| {
            ScriptValue::String(t.to_ascii_lowercase().into())
        })),
        _ => Ok(ScriptValue::Undefined),
    }
}

/// Whether the tag of `node` has the form of a custom element's: such elements use names like
/// `value` for properties of their own.
fn is_custom_element(doc: &Document, node: NodeId) -> bool {
    doc.tag_name(node).is_some_and(|tag| tag.contains('-'))
}

pub(crate) fn set_element_property(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    node_id: NodeId,
    prop: &str,
    val: ScriptValue,
) -> Result<(), LumenError> {
    match prop {
        "src"
            if matches!(
                doc.tag_name(node_id),
                Some("script" | "img" | "source" | "iframe")
            ) =>
        {
            doc.set_attribute(node_id, prop, &val.to_js_string())?;
            ctx.mark_dom_mutated();
            record_attr_mutation(ctx, doc, node_id, prop)?;
        }
        "href" if matches!(doc.tag_name(node_id), Some("a" | "area" | "link")) => {
            doc.set_attribute(node_id, "href", &val.to_js_string())?;
            ctx.mark_dom_mutated();
            record_attr_mutation(ctx, doc, node_id, "href")?;
        }
        "id" => {
            let s = val.to_js_string();
            doc.set_attribute(node_id, "id", &s)?;
            ctx.mark_dom_mutated();
            record_attr_mutation(ctx, doc, node_id, "id")?;
        }
        // Reflected string attributes (`el.lang = "en"` sets the `lang` attribute).
        "lang" | "dir" | "title" | "rel"
            if doc.tag_name(node_id).is_some()
                && (prop != "rel" || element_has_rel_list(doc, node_id)) =>
        {
            doc.set_attribute(node_id, prop, &val.to_js_string())?;
            ctx.mark_dom_mutated();
            record_attr_mutation(ctx, doc, node_id, prop)?;
        }
        "width" | "height"
            if doc
                .tag_name(node_id)
                .is_some_and(|t| t.eq_ignore_ascii_case("canvas")) =>
        {
            let n = val.to_number();
            if n.is_finite() && n > 0.0 {
                let dim = (n.round() as u32).max(1);
                doc.set_attribute(node_id, prop, &dim.to_string())?;
                let _ = doc.ensure_canvas_surface(node_id)?;
                ctx.mark_dom_mutated();
                record_attr_mutation(ctx, doc, node_id, prop)?;
            }
        }
        "data" | "nodeValue"
            if matches!(
                doc.node(node_id).map(|n| &n.kind),
                Some(NodeKind::Text(_) | NodeKind::Comment(_))
            ) =>
        {
            doc.set_text_content(node_id, &val.to_js_string())?;
            ctx.mark_dom_mutated();
            ctx.record_mutation(doc, node_id, MutationKind::CharacterData)?;
        }
        "textContent" | "innerText" => {
            let s = val.to_js_string();
            let is_element = matches!(
                doc.node(node_id).map(|n| &n.kind),
                Some(NodeKind::Element(_))
            );
            let removed_nodes = if is_element {
                direct_child_nodes(doc, node_id)
            } else {
                Vec::new()
            };
            doc.set_text_content(node_id, &s)?;
            ctx.mark_dom_mutated();
            if is_element {
                let added_nodes = direct_child_nodes(doc, node_id);
                if !added_nodes.is_empty() || !removed_nodes.is_empty() {
                    ctx.record_mutation(
                        doc,
                        node_id,
                        MutationKind::ChildList {
                            added_nodes,
                            removed_nodes,
                        },
                    )?;
                }
            } else {
                ctx.record_mutation(doc, node_id, MutationKind::CharacterData)?;
            }
        }
        // The content of these is text, not markup.
        "innerHTML"
            if matches!(
                doc.tag_name(node_id),
                Some(
                    "script"
                        | "style"
                        | "textarea"
                        | "title"
                        | "xmp"
                        | "iframe"
                        | "noembed"
                        | "noframes"
                        | "noscript"
                )
            ) =>
        {
            let html = val.to_js_string();
            let text = if matches!(doc.tag_name(node_id), Some("textarea" | "title")) {
                lumen_html::decode_text(&html).into_owned()
            } else {
                html
            };
            return set_element_property(
                ctx,
                doc,
                node_id,
                "textContent",
                ScriptValue::String(text.into()),
            );
        }
        "innerHTML" => {
            let s = val.to_js_string();
            let target = if doc.tag_name(node_id) == Some("template") {
                template_content(ctx, doc, node_id)?
            } else {
                node_id
            };
            set_element_inner_html(ctx, doc, target, &s)?;
        }
        "value" if !is_custom_element(doc, node_id) => {
            let s = val.to_js_string();
            doc.set_attribute(node_id, "value", &s)?;
            if doc
                .tag_name(node_id)
                .is_some_and(|t| t.eq_ignore_ascii_case("textarea"))
            {
                doc.set_text_content(node_id, &s)?;
            }
            ctx.mark_dom_mutated();
            record_attr_mutation(ctx, doc, node_id, "value")?;
        }
        "src" | "autoplay" | "controls" | "loop" | "defaultMuted"
            if crate::vm::media::is_media(doc, node_id) =>
        {
            let attr = if prop == "defaultMuted" {
                "muted"
            } else {
                prop
            };
            if prop == "src" {
                doc.set_attribute(node_id, attr, &val.to_js_string())?;
            } else if val.is_truthy() {
                doc.set_attribute(node_id, attr, "")?;
            } else {
                doc.remove_attribute(node_id, attr)?;
            }
            ctx.mark_dom_mutated();
            record_attr_mutation(ctx, doc, node_id, attr)?;
        }
        "duration" | "paused" | "readyState" | "networkState" | "currentSrc" | "ended"
        | "seeking" | "error"
            if crate::vm::media::is_media(doc, node_id) => {}
        "checked" => {
            if val.is_truthy() {
                doc.set_attribute(node_id, "checked", "")?;
            } else {
                let _ = doc.remove_attribute(node_id, "checked")?;
            }
            ctx.mark_dom_mutated();
            record_attr_mutation(ctx, doc, node_id, "checked")?;
        }
        "open" if has_open_state(doc, node_id) => {
            if val.is_truthy() {
                doc.set_attribute(node_id, "open", "")?;
            } else {
                let _ = doc.remove_attribute(node_id, "open")?;
            }
            ctx.mark_dom_mutated();
            record_attr_mutation(ctx, doc, node_id, "open")?;
        }
        "disabled" => {
            if val.is_truthy() {
                doc.set_attribute(node_id, "disabled", "")?;
            } else {
                let _ = doc.remove_attribute(node_id, "disabled")?;
            }
            ctx.mark_dom_mutated();
            record_attr_mutation(ctx, doc, node_id, "disabled")?;
        }
        "className" => {
            let s = val.to_js_string();
            if s.trim().is_empty() {
                let _ = doc.remove_attribute(node_id, "class")?;
            } else {
                doc.set_attribute(node_id, "class", &s)?;
            }
            ctx.mark_dom_mutated();
            record_attr_mutation(ctx, doc, node_id, "class")?;
        }
        "__proto__" => ctx.set_node_prototype(node_id, &val)?,
        _ if doc.node(node_id).is_some() => ctx.set_node_script_property(node_id, prop, val)?,
        _ => {}
    }
    Ok(())
}

fn template_content(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    template: NodeId,
) -> Result<NodeId, LumenError> {
    if let Some(&id) = ctx.template_contents.get(&template) {
        return Ok(id);
    }
    let id = doc.create_element("div", &[])?;
    ctx.register_document_fragment(id)?;
    ctx.template_contents.insert(template, id);
    ctx.template_content_roots.insert(id);
    Ok(id)
}

fn clone_dom_node(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    node_id: NodeId,
    deep: bool,
    depth: usize,
) -> Result<NodeId, LumenError> {
    if depth > 256 {
        return doc.create_element("div", &[]);
    }
    let cloned = match doc.node(node_id).map(|n| n.kind.clone()) {
        Some(NodeKind::Element(data)) => {
            let tag = doc.resolve_atom(data.tag_name).to_owned();
            let attrs: Vec<(String, String)> = data
                .attributes
                .iter()
                .map(|a| (doc.resolve_atom(a.name).to_owned(), a.value.clone()))
                .collect();
            let attr_refs: Vec<(&str, &str)> = attrs
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            doc.create_element(&tag, &attr_refs)?
        }
        Some(NodeKind::Text(text)) => doc.create_text(&text)?,
        Some(NodeKind::Comment(text)) => doc.create_comment(&text)?,
        Some(NodeKind::Document) | None => doc.create_element("div", &[])?,
    };
    if ctx.is_fragment(node_id) {
        ctx.register_document_fragment(cloned)?;
    }
    // The clone of a started script is started too.
    if ctx.is_script_started(node_id)
        && doc
            .tag_name(node_id)
            .is_some_and(|tag| tag.eq_ignore_ascii_case("script"))
    {
        ctx.mark_scripts_started([cloned]);
    }
    let source = ctx
        .template_contents
        .get(&node_id)
        .copied()
        .unwrap_or(node_id);
    let dest = if doc.tag_name(node_id) == Some("template") {
        template_content(ctx, doc, cloned)?
    } else {
        cloned
    };
    if deep {
        for child_id in doc.children(source) {
            let cloned_child = clone_dom_node(ctx, doc, child_id, true, depth + 1)?;
            doc.append_child(dest, cloned_child)?;
        }
    }
    Ok(cloned)
}

pub(crate) fn call_element_method(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    node_id: NodeId,
    method: &str,
    args: Vec<ScriptValue>,
) -> Result<ScriptValue, LumenError> {
    if std::env::var_os("LUMEN_TRACE_DOM").is_some() {
        let a0 = match args.first() {
            Some(ScriptValue::Element(id)) => format!(
                "#{}:{}[{}kids]",
                id.0,
                doc.tag_name(*id).unwrap_or("node"),
                doc.children(*id).len()
            ),
            Some(v) => v.to_js_string().chars().take(40).collect(),
            None => String::new(),
        };
        eprintln!(
            "DOM {method} on #{}:{} ({a0})",
            node_id.0,
            doc.tag_name(node_id).unwrap_or("node")
        );
    }
    if let Some(value) = ctx.media_call(doc, node_id, method)? {
        return Ok(value);
    }
    if let Some(value) = shadow::shadow_method(ctx, doc, node_id, method, &args)? {
        return Ok(value);
    }
    match method {
        "contains" => Ok(ScriptValue::Bool(
            matches!(args.first(), Some(ScriptValue::Element(child)) if doc.contains(node_id,*child)),
        )),
        "getAttributeNS" | "hasAttributeNS" | "removeAttributeNS" | "setAttributeNS" => {
            let ns = match args.first() {
                None | Some(ScriptValue::Null | ScriptValue::Undefined) => String::new(),
                Some(v) => v.to_js_string(),
            };
            let name = args
                .get(1)
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            let local = name.rsplit(':').next().unwrap_or_default();
            let prefix = match ns.as_str() {
                "" => "",
                "http://www.w3.org/1999/xlink" => "xlink:",
                "http://www.w3.org/XML/1998/namespace" => "xml:",
                "http://www.w3.org/2000/xmlns/" => "xmlns:",
                _ if method == "hasAttributeNS" => return Ok(ScriptValue::Bool(false)),
                _ if method == "getAttributeNS" => return Ok(ScriptValue::Null),
                _ if method == "removeAttributeNS" => return Ok(ScriptValue::Undefined),
                _ => {
                    return Err(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_DOM_ERROR",
                        "setAttributeNS: unsupported attribute namespace",
                    ))
                }
            };
            if local.is_empty() || (prefix.is_empty() && name.contains(':')) {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_DOM_ERROR",
                    "invalid namespaced attribute name",
                ));
            }
            let mut forwarded = vec![ScriptValue::String(format!("{prefix}{local}").into())];
            forwarded.extend(args.into_iter().skip(2));
            call_element_method(ctx, doc, node_id, method.trim_end_matches("NS"), forwarded)
        }
        "getAttribute" => {
            let Some(attr_name) = args.first().map(ScriptValue::to_js_string) else {
                return Ok(ScriptValue::Null);
            };
            Ok(doc
                .get_attribute(node_id, &attr_name)
                .map(|s| ScriptValue::String(s.to_string().into()))
                .unwrap_or(ScriptValue::Null))
        }
        "setAttribute" => {
            if args.len() >= 2 {
                let name = args[0].to_js_string();
                let value = args[1].to_js_string();
                let old_value = doc.get_attribute(node_id, &name).map(str::to_owned);
                doc.set_attribute(node_id, &name, &value)?;
                ctx.note_handler_attribute(node_id, &name);
                ctx.mark_dom_mutated();
                record_attr_mutation_with_old(ctx, doc, node_id, &name, old_value)?;
            }
            Ok(ScriptValue::Undefined)
        }
        "removeAttribute" => {
            if let Some(name) = args.first().map(ScriptValue::to_js_string) {
                let old_value = doc.get_attribute(node_id, &name).map(str::to_owned);
                if doc.remove_attribute(node_id, &name)? {
                    ctx.note_handler_attribute(node_id, &name);
                    ctx.mark_dom_mutated();
                    record_attr_mutation_with_old(ctx, doc, node_id, &name, old_value)?;
                }
            }
            Ok(ScriptValue::Undefined)
        }
        "hasAttributes" => Ok(ScriptValue::Bool(
            !element_attributes(doc, node_id).is_empty(),
        )),
        "getAttributeNames" => Ok(ScriptValue::Array(
            element_attributes(doc, node_id)
                .into_iter()
                .map(|(name, _)| ScriptValue::String(name.into()))
                .collect(),
        )),
        "hasAttribute" => {
            let found = args
                .first()
                .map(ScriptValue::to_js_string)
                .is_some_and(|name| doc.get_attribute(node_id, &name).is_some());
            Ok(ScriptValue::Bool(found))
        }
        "appendChild" | "insertBefore" => {
            let Some(&ScriptValue::Element(child_id)) = args.first() else {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    format!("{method} expects an Element or Node argument"),
                ));
            };
            let reference = if method == "insertBefore" {
                match args.get(1) {
                    Some(ScriptValue::Element(reference)) => Some(*reference),
                    Some(ScriptValue::Null | ScriptValue::Undefined) => None,
                    _ => {
                        return Err(record(
                            ErrorTier::Medium,
                            Subsystem::Script,
                            "SCRIPT_TYPE_ERROR",
                            "insertBefore expects a reference node or null",
                        ))
                    }
                }
            } else {
                None
            };
            if ctx.is_fragment(child_id) {
                if doc.contains(child_id, node_id) || node_id == child_id {
                    return Err(record(
                        ErrorTier::Medium,
                        Subsystem::Dom,
                        "DOM_CYCLE",
                        "cannot insert a fragment into itself or its descendants",
                    ));
                }
                if reference.is_some_and(|id| doc.node(id).and_then(|n| n.parent) != Some(node_id))
                {
                    return Err(record(
                        ErrorTier::Medium,
                        Subsystem::Dom,
                        "DOM_REFERENCE_NOT_CHILD",
                        "fragment insertion reference is not a child of the requested parent",
                    ));
                }
                let children = doc.children(child_id);
                if !children.is_empty() {
                    for &child in &children {
                        doc.insert_before(node_id, child, reference)?;
                    }
                    ctx.mark_dom_mutated();
                    ctx.record_mutation(
                        doc,
                        child_id,
                        MutationKind::ChildList {
                            added_nodes: vec![],
                            removed_nodes: children.clone(),
                        },
                    )?;
                    ctx.record_mutation(
                        doc,
                        node_id,
                        MutationKind::ChildList {
                            added_nodes: children,
                            removed_nodes: vec![],
                        },
                    )?;
                }
                return Ok(ScriptValue::Element(child_id));
            }
            let prev_parent = doc.node(child_id).and_then(|n| n.parent);
            doc.insert_before(node_id, child_id, reference)?;
            if reference == Some(child_id) {
                return Ok(ScriptValue::Element(child_id));
            }
            ctx.mark_dom_mutated();
            if let Some(pp) = prev_parent {
                if pp != node_id {
                    ctx.record_mutation(
                        doc,
                        pp,
                        MutationKind::ChildList {
                            added_nodes: Vec::new(),
                            removed_nodes: vec![child_id],
                        },
                    )?;
                }
            }
            ctx.record_mutation(
                doc,
                node_id,
                MutationKind::ChildList {
                    added_nodes: vec![child_id],
                    removed_nodes: Vec::new(),
                },
            )?;
            Ok(ScriptValue::Element(child_id))
        }
        "removeChild" => {
            let Some(&ScriptValue::Element(child_id)) = args.first() else {
                return Ok(ScriptValue::Null);
            };
            let removed = doc.remove_child(node_id, child_id)?;
            if removed {
                ctx.mark_dom_mutated();
                ctx.record_mutation(
                    doc,
                    node_id,
                    MutationKind::ChildList {
                        added_nodes: Vec::new(),
                        removed_nodes: vec![child_id],
                    },
                )?;
                Ok(ScriptValue::Element(child_id))
            } else {
                Ok(ScriptValue::Null)
            }
        }
        "remove" => {
            if let Some(parent) = doc.node(node_id).and_then(|n| n.parent) {
                if doc.remove_child(parent, node_id)? {
                    ctx.mark_dom_mutated();
                    ctx.record_mutation(
                        doc,
                        parent,
                        MutationKind::ChildList {
                            added_nodes: Vec::new(),
                            removed_nodes: vec![node_id],
                        },
                    )?;
                }
            }
            Ok(ScriptValue::Undefined)
        }
        "getContext" => {
            let ctx_id = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            if ctx_id.eq_ignore_ascii_case("2d")
                && doc
                    .tag_name(node_id)
                    .is_some_and(|t| t.eq_ignore_ascii_case("canvas"))
            {
                let _ = doc.ensure_canvas_surface(node_id)?;
                ctx.mark_dom_mutated();
                Ok(make_canvas2d_object(node_id))
            } else {
                Ok(ScriptValue::Null)
            }
        }
        "addEventListener" | "removeEventListener" => {
            let event_type = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default()
                .to_ascii_lowercase();
            let listener = args.get(1).cloned().unwrap_or(ScriptValue::Undefined);
            if event_type.is_empty() {
                return Ok(ScriptValue::Undefined);
            }
            if method == "removeEventListener" {
                ctx.unregister_listener(node_id, &event_type, &listener, false);
            } else if let Some(fn_id) = ctx.listener_callback(doc, &listener)? {
                let once = match args.get(2) {
                    Some(options @ (ScriptValue::Object(_) | ScriptValue::ObjectRef(_))) => {
                        ctx.get_member_value(doc, options, "once")?.is_truthy()
                    }
                    _ => false,
                };
                ctx.register_listener_with(node_id, event_type, fn_id, once, false);
            }
            Ok(ScriptValue::Undefined)
        }
        "cloneNode" => {
            let deep = args.first().is_some_and(ScriptValue::is_truthy);
            let cloned = clone_dom_node(ctx, doc, node_id, deep, 0)?;
            ctx.queue_upgrade(cloned);
            ctx.mark_dom_mutated();
            Ok(ScriptValue::Element(cloned))
        }
        "querySelector" | "querySelectorAll" => {
            let selector = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            query_elements(ctx, doc, node_id, &selector, method == "querySelector")
        }
        "getElementsByTagName" => {
            let tag = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            let all = tag == "*";
            let arr: Vec<ScriptValue> = doc
                .descendants(node_id)
                .into_iter()
                .filter(|id| {
                    doc.tag_name(*id)
                        .is_some_and(|t| all || t.eq_ignore_ascii_case(&tag))
                })
                .map(ScriptValue::Element)
                .collect();
            ctx.charge_array_bytes(&arr)?;
            Ok(ScriptValue::Array(JsArray::of_kind(
                arr,
                ArrayKind::HtmlCollection,
            )))
        }
        "getElementsByClassName" => {
            let cls = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            let arr: Vec<ScriptValue> = if cls.is_empty() {
                Vec::new()
            } else {
                doc.descendants(node_id)
                    .into_iter()
                    .filter(|id| doc.has_class(*id, &cls))
                    .map(ScriptValue::Element)
                    .collect()
            };
            ctx.charge_array_bytes(&arr)?;
            Ok(ScriptValue::Array(JsArray::of_kind(
                arr,
                ArrayKind::HtmlCollection,
            )))
        }
        "replaceChild" => {
            let Some(ScriptValue::Element(new_child)) = args.first() else {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    "replaceChild expects (newChild, oldChild)",
                ));
            };
            let Some(ScriptValue::Element(old_child)) = args.get(1) else {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    "replaceChild expects (newChild, oldChild)",
                ));
            };
            doc.insert_before(node_id, *new_child, Some(*old_child))?;
            let _ = doc.remove_child(node_id, *old_child)?;
            ctx.mark_dom_mutated();
            Ok(ScriptValue::Element(*old_child))
        }
        "dispatchEvent" => Ok(ScriptValue::Bool(true)),
        "focus" | "blur" | "click" | "scrollIntoView" | "scroll" | "scrollTo" | "scrollBy" => {
            Ok(ScriptValue::Undefined)
        }
        // `append`, `prepend` and `replaceChildren` take nodes and strings (as text nodes).
        "append" | "prepend" | "replaceChildren" => {
            if method == "replaceChildren" {
                for child in doc.children(node_id) {
                    call_element_method(
                        ctx,
                        doc,
                        node_id,
                        "removeChild",
                        vec![ScriptValue::Element(child)],
                    )?;
                }
            }
            let reference = if method == "prepend" {
                doc.children(node_id).first().copied()
            } else {
                None
            };
            for arg in args {
                let child = match arg {
                    ScriptValue::Element(child) => child,
                    other => doc.create_text(&other.to_js_string())?,
                };
                let call_args = vec![
                    ScriptValue::Element(child),
                    reference.map_or(ScriptValue::Null, ScriptValue::Element),
                ];
                call_element_method(ctx, doc, node_id, "insertBefore", call_args)?;
            }
            Ok(ScriptValue::Undefined)
        }
        "before" | "after" | "replaceWith" => {
            let Some(parent) = doc.node(node_id).and_then(|n| n.parent) else {
                return Ok(ScriptValue::Undefined);
            };
            let reference = if method == "before" {
                Some(node_id)
            } else {
                doc.node(node_id).and_then(|n| n.next_sibling)
            };
            if method == "replaceWith" {
                call_element_method(
                    ctx,
                    doc,
                    parent,
                    "removeChild",
                    vec![ScriptValue::Element(node_id)],
                )?;
            }
            for arg in args {
                let child = match arg {
                    ScriptValue::Element(child) => child,
                    other => doc.create_text(&other.to_js_string())?,
                };
                let call_args = vec![
                    ScriptValue::Element(child),
                    reference.map_or(ScriptValue::Null, ScriptValue::Element),
                ];
                call_element_method(ctx, doc, parent, "insertBefore", call_args)?;
            }
            Ok(ScriptValue::Undefined)
        }
        "insertAdjacentHTML" | "insertAdjacentElement" | "insertAdjacentText" => {
            adjacent::call(ctx, doc, node_id, method, &args)
        }
        "toggleAttribute" => {
            let Some(name) = args.first().map(ScriptValue::to_js_string) else {
                return Ok(ScriptValue::Bool(false));
            };
            let present = doc.get_attribute(node_id, &name).is_some();
            let wanted = match args.get(1) {
                None | Some(ScriptValue::Undefined) => !present,
                Some(force) => force.is_truthy(),
            };
            if wanted != present {
                let (method, call_args) = if wanted {
                    (
                        "setAttribute",
                        vec![
                            ScriptValue::String(name.into()),
                            ScriptValue::String(String::new().into()),
                        ],
                    )
                } else {
                    ("removeAttribute", vec![ScriptValue::String(name.into())])
                };
                call_element_method(ctx, doc, node_id, method, call_args)?;
            }
            Ok(ScriptValue::Bool(wanted))
        }
        "matches" | "webkitMatchesSelector" | "msMatchesSelector" | "closest" => {
            let source = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            let selectors = parse_query(&source, ctx.limits())?;
            let matches = |id| {
                doc.tag_name(id).is_some()
                    && selectors
                        .iter()
                        .any(|selector| selector.matches_in_scope(doc, id, node_id))
            };
            if method != "closest" {
                return Ok(ScriptValue::Bool(matches(node_id)));
            }
            let mut current = Some(node_id);
            while let Some(id) = current {
                if matches(id) {
                    return Ok(ScriptValue::Element(id));
                }
                current = doc.parent_element(id);
            }
            Ok(ScriptValue::Null)
        }
        "getBoundingClientRect" => {
            ctx.settle_layout(doc, node_id);
            let (x, y, w, h) = doc.bounding_rect_or_estimate(node_id);
            let x = f64::from(x);
            let y = f64::from(y);
            let width = f64::from(w);
            let height = f64::from(h);
            ctx.alloc_heap(24 + 8 * 24)?;
            Ok(ScriptValue::Object(
                vec![
                    new_identity(),
                    ("x".to_string(), ScriptValue::Number(x)),
                    ("y".to_string(), ScriptValue::Number(y)),
                    ("width".to_string(), ScriptValue::Number(width)),
                    ("height".to_string(), ScriptValue::Number(height)),
                    ("top".to_string(), ScriptValue::Number(y)),
                    ("left".to_string(), ScriptValue::Number(x)),
                    ("right".to_string(), ScriptValue::Number(x + width)),
                    ("bottom".to_string(), ScriptValue::Number(y + height)),
                ]
                .into(),
            ))
        }
        // Own properties of a node are the ones scripts stored on it; DOM properties live on
        // the prototype chain, as in browsers.
        "hasOwnProperty" | "propertyIsEnumerable" => {
            let key = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            Ok(ScriptValue::Bool(ctx.node_has_own_property(node_id, &key)))
        }
        "toString" | "toLocaleString" => {
            let name = ctx.builtin_class_name(doc, &ScriptValue::Element(node_id));
            Ok(ScriptValue::String(format!("[object {name}]").into()))
        }
        "valueOf" => Ok(ScriptValue::Element(node_id)),
        _ => Err(ctx.guarded_record(
            "SCRIPT_TYPE_ERROR",
            "SCRIPT_TYPE_IN_TRY",
            format!(
                "unknown element method '{method}' called on {} {}",
                doc.tag_name(node_id).map_or_else(
                    || "a node".to_string(),
                    |tag| format!("<{}>", tag.to_ascii_lowercase())
                ),
                ctx.describe_origin()
            ),
        )),
    }
}

pub(crate) fn get_host_object_property(
    ctx: &ScriptContext,
    doc: &Document,
    pairs: &[(String, ScriptValue)],
    prop: &str,
) -> Result<Option<ScriptValue>, LumenError> {
    let Some(tag) = host_object_tag(pairs) else {
        return Ok(None);
    };
    match tag {
        "tree_walker" if prop == "currentNode" => Ok(host_usize_field(pairs, "__lumen_walker_id")
            .and_then(|id| ctx.walker_current(id))
            .map(|node| node_or_document(doc, node))),
        "window" => match prop {
            "window" | "self" | "globalThis" | "top" | "parent" => Ok(Some(make_window_object())),
            "document" => Ok(Some(make_document_object())),
            "location" => Ok(Some(make_location_object())),
            "history" => Ok(Some(make_history_object())),
            "localStorage" => Ok(Some(make_storage_object("local"))),
            "sessionStorage" => Ok(Some(make_storage_object("session"))),
            "console" => Ok(Some(make_console_object())),
            "getComputedStyle" => Ok(Some(ScriptValue::Function(
                ctx.host_fn_ids().get_computed_style,
            ))),
            "innerWidth" => Ok(Some(ScriptValue::Number(f64::from(ctx.viewport_size().0)))),
            "innerHeight" => Ok(Some(ScriptValue::Number(f64::from(ctx.viewport_size().1)))),
            // Lumen renders into the viewport only, so the screen is the size of the viewport.
            "screen" => {
                let (width, height) = ctx.viewport_size();
                let (width, height) = (f64::from(width), f64::from(height));
                Ok(Some(ScriptValue::Object(
                    [
                        ("width", width),
                        ("height", height),
                        ("availWidth", width),
                        ("availHeight", height),
                        ("availLeft", 0.0),
                        ("availTop", 0.0),
                        ("colorDepth", 24.0),
                        ("pixelDepth", 24.0),
                    ]
                    .into_iter()
                    .map(|(name, value)| (name.to_string(), ScriptValue::Number(value)))
                    .collect(),
                )))
            }
            "devicePixelRatio" => Ok(Some(ScriptValue::Number(1.0))),
            "frames" => Ok(Some(make_window_object())),
            "opener" | "frameElement" => Ok(Some(ScriptValue::Null)),
            "closed" => Ok(Some(ScriptValue::Bool(false))),
            "isSecureContext" => Ok(Some(ScriptValue::Bool(
                ctx.location_href().starts_with("https:")
                    || ctx.location_href().starts_with("http://localhost"),
            ))),
            "origin" => Ok(Some(ScriptValue::String(
                (parse_location_or_fallback(ctx.location_href()).origin).into(),
            ))),
            "outerWidth" => Ok(Some(ScriptValue::Number(f64::from(ctx.viewport_size().0)))),
            "outerHeight" => Ok(Some(ScriptValue::Number(f64::from(ctx.viewport_size().1)))),
            "screenX" | "screenY" | "screenLeft" | "screenTop" => {
                Ok(Some(ScriptValue::Number(0.0)))
            }
            "URL" => Ok(Some(ScriptValue::Function(ctx.host_fn_ids().url))),
            "URLSearchParams" => Ok(Some(ScriptValue::Function(
                ctx.host_fn_ids().url_search_params,
            ))),
            "MutationObserver" => Ok(Some(ScriptValue::Function(
                ctx.host_fn_ids().mutation_observer,
            ))),
            "Promise" => Ok(Some(ScriptValue::Function(ctx.host_fn_ids().promise))),
            "Map" => Ok(Some(ScriptValue::Function(ctx.host_fn_ids().map))),
            "Set" => Ok(Some(ScriptValue::Function(ctx.host_fn_ids().set))),
            "Event" => Ok(Some(ScriptValue::Function(ctx.host_fn_ids().event))),
            "CustomEvent" => Ok(Some(ScriptValue::Function(ctx.host_fn_ids().custom_event))),
            "AbortController" => Ok(Some(ScriptValue::Function(
                ctx.host_fn_ids().abort_controller,
            ))),
            "setTimeout" => Ok(Some(ScriptValue::Function(ctx.host_fn_ids().set_timeout))),
            "setInterval" => Ok(Some(ScriptValue::Function(ctx.host_fn_ids().set_interval))),
            "clearInterval" | "clearTimeout" => {
                Ok(Some(ScriptValue::Function(ctx.host_fn_ids().clear_timeout)))
            }
            "requestAnimationFrame" => Ok(Some(ScriptValue::Function(
                ctx.host_fn_ids().request_animation_frame,
            ))),
            "cancelAnimationFrame" => Ok(Some(ScriptValue::Function(
                ctx.host_fn_ids().cancel_animation_frame,
            ))),
            "fetch" => Ok(Some(ScriptValue::Function(ctx.host_fn_ids().fetch))),
            _ if prop.starts_with("__lumen_") => Ok(Some(ScriptValue::Undefined)),
            // Globals first, then `Window.prototype` (including `constructor`), then
            // `EventTarget.prototype` and `Object.prototype`, which `window` inherits as in
            // browsers.
            _ => Ok(Some(
                ctx.global_var(prop)
                    .or_else(|| ctx.host_class_member(pairs, prop))
                    .or_else(|| ctx.fn_prototype_raw_property(ctx.host_fn_ids().event_target, prop))
                    .or_else(|| ctx.fn_prototype_raw_property(ctx.host_fn_ids().object, prop))
                    .unwrap_or(ScriptValue::Undefined),
            )),
        },
        "math" => Ok(ctx.math_method(prop)),
        "css_sheet" => cssom::sheet_property(ctx, doc, pairs, prop),
        "css_rule" => Ok(cssom::rule_property(ctx, doc, pairs, prop)),
        "css_rule_style" => Ok(cssom::style_property(ctx, doc, pairs, prop)),
        "css_media_list" => Ok(cssom::media_property(ctx, doc, pairs, prop)),
        "console" => Ok(ctx.console_method(prop)),
        "reflect" => Ok(ctx.reflect_method(prop)),
        "json" => Ok(match prop {
            "parse" => Some(ScriptValue::Function(ctx.host_fn_ids().json_parse)),
            "stringify" => Some(ScriptValue::Function(ctx.host_fn_ids().json_stringify)),
            _ => None,
        }),
        "computed_style" => Ok(crate::computed_style::read_property(pairs, prop)),
        "location" => {
            let parsed = parse_location_or_fallback(ctx.location_href());
            if prop == "href" {
                return Ok(Some(ScriptValue::String(
                    ctx.location_href().to_string().into(),
                )));
            }
            Ok(parsed
                .component(prop)
                .map(|s| ScriptValue::String(s.into())))
        }
        "history" => match prop {
            "length" => Ok(Some(ScriptValue::Number(ctx.history_length() as f64))),
            "state" => Ok(Some(ctx.history_state().clone())),
            _ => Ok(ctx.history_method(prop)),
        },
        "url" => {
            let Some(url_id) = host_usize_field(pairs, "__lumen_url_id") else {
                return Ok(Some(ScriptValue::Undefined));
            };
            let Some(state) = ctx.url_state(url_id) else {
                return Ok(Some(ScriptValue::Undefined));
            };
            if prop == "searchParams" {
                return Ok(Some(make_url_search_params_object(state.search_params_id)));
            }
            Ok(state
                .parsed
                .component(prop)
                .map(|s| ScriptValue::String(s.into())))
        }
        "url_search_params" => {
            let Some(sp_id) = host_usize_field(pairs, "__lumen_sp_id") else {
                return Ok(Some(ScriptValue::Undefined));
            };
            if prop == "size" {
                Ok(Some(ScriptValue::Number(
                    ctx.search_params_len(sp_id) as f64
                )))
            } else {
                Ok(None)
            }
        }
        "document" => match prop {
            "body" => Ok(Some(
                doc.first_document_element(lumen_dom::DocumentElement::Body)
                    .map_or(ScriptValue::Null, ScriptValue::Element),
            )),
            "head" => Ok(Some(
                doc.first_document_element(lumen_dom::DocumentElement::Head)
                    .map_or(ScriptValue::Null, ScriptValue::Element),
            )),
            "documentElement" => Ok(Some(
                doc.first_document_element(lumen_dom::DocumentElement::Html)
                    .map_or(ScriptValue::Null, ScriptValue::Element),
            )),
            "title" => {
                let title = doc
                    .elements_by_tag_name("title")
                    .into_iter()
                    .next()
                    .map(|tid| doc.text_content(tid))
                    .unwrap_or_default();
                Ok(Some(ScriptValue::String(title.into())))
            }
            "cookie" => Ok(Some(ScriptValue::String(ctx.read_cookie().into()))),
            "onreadystatechange" => Ok(Some(ctx.change_handler())),
            "readyState" => Ok(Some(ScriptValue::String(
                ctx.ready_state().to_string().into(),
            ))),
            "visibilityState" => Ok(Some(ScriptValue::String("visible".into()))),
            "styleSheets" => Ok(Some(cssom::document_style_sheets(ctx, doc))),
            "hidden" => Ok(Some(ScriptValue::Bool(false))),
            "compatMode" => Ok(Some(ScriptValue::String("CSS1Compat".into()))),
            "characterSet" | "charset" => Ok(Some(ScriptValue::String("UTF-8".into()))),
            "URL" | "documentURI" => Ok(Some(ScriptValue::String(
                ctx.location_href().to_string().into(),
            ))),
            "referrer" => Ok(Some(ScriptValue::String(
                ctx.document_referrer().to_string().into(),
            ))),
            "domain" => Ok(Some(ScriptValue::String(String::new().into()))),
            "location" => Ok(Some(make_location_object())),
            "defaultView" => Ok(Some(make_window_object())),
            "nodeType" => Ok(Some(ScriptValue::Number(9.0))),
            "nodeName" => Ok(Some(ScriptValue::String("#document".into()))),
            "activeElement" => Ok(Some(
                doc.first_document_element(lumen_dom::DocumentElement::Body)
                    .map_or(ScriptValue::Null, ScriptValue::Element),
            )),
            "currentScript" => Ok(Some(
                ctx.current_script_element()
                    .filter(|_| !is_inert_document(pairs))
                    .map_or(ScriptValue::Null, ScriptValue::Element),
            )),
            "implementation" => Ok(Some(ScriptValue::Object(
                vec![(
                    TAG_KEY.to_string(),
                    ScriptValue::String("dom_implementation".into()),
                )]
                .into(),
            ))),
            _ => Ok((!is_inert_document(pairs))
                .then(|| ctx.document_own_property(doc, prop))
                .flatten()
                .or_else(|| ctx.document_script_property(prop))
                .or_else(|| ctx.native_node_method(prop))
                .or_else(|| ctx.native_document_method(prop))),
        },
        "fn_prototype" => {
            let Some(fn_id) = host_usize_field(pairs, "__lumen_fn_id") else {
                return Ok(Some(ScriptValue::Undefined));
            };
            Ok(Some(ctx.fn_prototype_property(fn_id, prop)))
        }
        "instance" => {
            let Some(inst_id) = host_usize_field(pairs, "__lumen_instance_id") else {
                return Ok(Some(ScriptValue::Undefined));
            };
            ctx.instance_member(doc, inst_id, prop).map(Some)
        }
        "map" | "set" | "weak_map" | "weak_set" => {
            let Some(kind) = Collection::from_tag(tag) else {
                return Ok(Some(ScriptValue::Undefined));
            };
            let Some(id) = host_usize_field(pairs, kind.id_field()) else {
                return Ok(Some(ScriptValue::Undefined));
            };
            if let Some((_, slot)) = CollectionSlot::of(pairs) {
                if let Some(own) = ctx.collection_property(slot, prop) {
                    return Ok(Some(own));
                }
            }
            match prop {
                "size" if !kind.is_weak() => {
                    let len = if kind.holds_values() {
                        ctx.set_len(id)
                    } else {
                        ctx.map_len(id)
                    };
                    Ok(Some(ScriptValue::Number(len as f64)))
                }
                "@@iterator" if !kind.is_weak() => {
                    Ok(Some(ScriptValue::Function(ctx.host_fn_ids().make_iterator)))
                }
                _ => Ok(ctx.collection_method(prop, kind)),
            }
        }
        "iterator" | "generator" | "async_generator" => {
            if tag == "iterator" {
                if let Some(id) = host_usize_field(pairs, "__lumen_iter_id") {
                    if let Some(own) = ctx.iterator_property(id, prop) {
                        return Ok(Some(own));
                    }
                }
            }
            let own_key = if tag == "async_generator" {
                "@@asyncIterator"
            } else {
                "@@iterator"
            };
            if prop == own_key {
                Ok(Some(ScriptValue::Function(ctx.host_fn_ids().make_iterator)))
            } else if prop == "@@toStringTag" && tag != "iterator" {
                let name = if tag == "generator" {
                    "Generator"
                } else {
                    "AsyncGenerator"
                };
                Ok(Some(ScriptValue::String(name.to_string().into())))
            } else if let Some(method) = ctx
                .iterator_method(prop)
                .filter(|_| tag != "iterator" || prop != "throw")
            {
                Ok(Some(method))
            } else {
                // What scripts put on `Iterator.prototype` (iterator helper polyfills).
                Ok(ctx.fn_prototype_raw_property(ctx.host_fn_ids().iterator, prop))
            }
        }
        "abort_controller" => {
            let Some(sig_id) = host_usize_field(pairs, "__lumen_signal_id") else {
                return Ok(Some(ScriptValue::Undefined));
            };
            if prop == "signal" {
                Ok(Some(make_abort_signal_object(sig_id)))
            } else {
                Ok(None)
            }
        }
        "abort_signal" => {
            let Some(sig_id) = host_usize_field(pairs, "__lumen_signal_id") else {
                return Ok(Some(ScriptValue::Undefined));
            };
            let Some(sig) = ctx.abort_signal_state(sig_id) else {
                return Ok(Some(ScriptValue::Undefined));
            };
            match prop {
                "aborted" => Ok(Some(ScriptValue::Bool(sig.aborted))),
                "reason" => Ok(Some(sig.reason.clone())),
                _ => Ok(None),
            }
        }
        "script_event" => {
            let Some(ev_id) = host_usize_field(pairs, "__lumen_event_id") else {
                return Ok(Some(ScriptValue::Undefined));
            };
            let Some(ev) = ctx.script_event_state(ev_id) else {
                return Ok(Some(ScriptValue::Undefined));
            };
            let val = match prop {
                "type" => ScriptValue::String(ev.event_type.clone().into()),
                "bubbles" => ScriptValue::Bool(ev.bubbles),
                "cancelable" => ScriptValue::Bool(ev.cancelable),
                "defaultPrevented" => ScriptValue::Bool(ev.default_prevented),
                "detail" => ev
                    .expandos
                    .iter()
                    .find(|(name, _)| name == "detail")
                    .map(|(_, value)| value.clone())
                    .or_else(|| ev.detail.clone())
                    .unwrap_or(ScriptValue::Undefined),
                "target" | "srcElement" => ev
                    .target
                    .map(ScriptValue::Element)
                    .or_else(|| ev.target_object.clone())
                    .unwrap_or(ScriptValue::Null),
                "currentTarget" => ev
                    .current_target
                    .map(ScriptValue::Element)
                    .or_else(|| ev.target_object.clone())
                    .unwrap_or(ScriptValue::Null),
                _ => {
                    return Ok(ev
                        .expandos
                        .iter()
                        .find(|(name, _)| name == prop)
                        .map(|(_, value)| value.clone()))
                }
            };
            Ok(Some(val))
        }
        "relList" => Ok(Some(
            host_node_id(pairs)
                .and_then(|node_id| rel_list_property(doc, node_id, prop))
                .unwrap_or(ScriptValue::Undefined),
        )),
        // `classList` is a live DOMTokenList: its length, tokens and value read the attribute.
        "classList" => {
            let Some(node_id) = host_node_id(pairs) else {
                return Ok(Some(ScriptValue::Undefined));
            };
            let tokens = class_tokens(doc, node_id);
            let val = match prop {
                "length" => ScriptValue::Number(tokens.len() as f64),
                "value" => ScriptValue::String(
                    (doc.get_attribute(node_id, "class")
                        .unwrap_or_default()
                        .to_string())
                    .into(),
                ),
                _ => match prop.parse::<usize>() {
                    Ok(index) if index.to_string() == prop => {
                        tokens.get(index).map_or(ScriptValue::Undefined, |token| {
                            ScriptValue::String(token.clone().into())
                        })
                    }
                    _ => return Ok(None),
                },
            };
            Ok(Some(val))
        }
        "style" => {
            let Some(node_id) = host_node_id(pairs) else {
                return Ok(Some(ScriptValue::Undefined));
            };
            if prop == "length" {
                let len = inline_style_property_names(doc, pairs).len();
                return Ok(Some(ScriptValue::Number(len as f64)));
            }
            if prop == "cssText" {
                let raw = doc.get_attribute(node_id, "style").unwrap_or_default();
                let text = lumen_css::declaration_block(raw);
                return Ok(Some(ScriptValue::String(text.into())));
            }
            if let Ok(index) = prop.parse::<usize>() {
                let names = inline_style_property_names(doc, pairs);
                return Ok(Some(
                    names.get(index).map_or(ScriptValue::Undefined, |name| {
                        ScriptValue::String(name.clone().into())
                    }),
                ));
            }
            let val = doc
                .get_inline_style_property(node_id, prop)
                .unwrap_or_default();
            Ok(Some(ScriptValue::String(val.into())))
        }
        "dataset" => {
            if prop.starts_with("__lumen_") {
                return Ok(Some(ScriptValue::Undefined));
            }
            let Some(node_id) = host_node_id(pairs) else {
                return Ok(Some(ScriptValue::Undefined));
            };
            let kebab = camel_to_kebab(prop);
            if kebab.is_empty() {
                return Ok(Some(ScriptValue::Undefined));
            }
            let attr_name = format!("data-{kebab}");
            Ok(Some(
                doc.get_attribute(node_id, &attr_name)
                    .map_or(ScriptValue::Undefined, |s| {
                        ScriptValue::String(s.to_string().into())
                    }),
            ))
        }
        "storage" => {
            let Some(is_local) = host_storage_is_local(pairs) else {
                return Ok(Some(ScriptValue::Undefined));
            };
            if prop == "length" {
                Ok(Some(ScriptValue::Number(ctx.storage_len(is_local) as f64)))
            } else if let Some(fn_id) = ctx.storage_method_fn(prop) {
                Ok(Some(ScriptValue::Function(fn_id)))
            } else if !prop.starts_with("__lumen_") && !prop.starts_with("@@") {
                Ok(Some(
                    ctx.storage_get(is_local, prop)
                        .map_or(ScriptValue::Undefined, |val| {
                            ScriptValue::String(val.into())
                        }),
                ))
            } else {
                Ok(Some(ScriptValue::Undefined))
            }
        }
        "canvas2d" => {
            let Some(node_id) = host_node_id(pairs) else {
                return Ok(Some(ScriptValue::Undefined));
            };
            let val = match prop {
                "canvas" => ScriptValue::Element(node_id),
                "fillStyle" => ScriptValue::String(
                    (doc.canvas_surface(node_id)
                        .map_or_else(|| "#000000".to_string(), |s| s.fill_style.clone()))
                    .into(),
                ),
                "strokeStyle" => ScriptValue::String(
                    (doc.canvas_surface(node_id)
                        .map_or_else(|| "#000000".to_string(), |s| s.stroke_style.clone()))
                    .into(),
                ),
                "lineWidth" => ScriptValue::Number(
                    doc.canvas_surface(node_id)
                        .map_or(1.0, |s| f64::from(s.line_width)),
                ),
                _ => return Ok(None),
            };
            Ok(Some(val))
        }
        "promise" if !prop.starts_with("__lumen_") => {
            if let Some((_, inner)) = pairs.iter().find(|(k, _)| k == "__lumen_value") {
                match inner {
                    ScriptValue::ObjectRef(_) => {
                        return ctx.get_member_value(doc, inner, prop).map(Some);
                    }
                    ScriptValue::Object(inner_pairs) => {
                        if let Some(res) = get_host_object_property(ctx, doc, inner_pairs, prop)? {
                            return Ok(Some(res));
                        }
                        return Ok(Some(
                            inner_pairs
                                .iter()
                                .find(|(k, _)| k == prop)
                                .map_or(ScriptValue::Undefined, |(_, v)| v.clone()),
                        ));
                    }
                    ScriptValue::Element(eid) => {
                        return Ok(Some(get_element_property(ctx, doc, *eid, prop)?));
                    }
                    ScriptValue::Array(items) if prop == "length" => {
                        return Ok(Some(ScriptValue::Number(items.len() as f64)));
                    }
                    ScriptValue::String(s) if prop == "length" => {
                        return Ok(Some(ScriptValue::Number(s.chars().count() as f64)));
                    }
                    _ => {}
                }
            }
            Ok(None)
        }
        _ => Ok(None),
    }
}

pub(crate) fn set_host_object_property(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    pairs: &[(String, ScriptValue)],
    prop: &str,
    val: ScriptValue,
) -> Result<bool, LumenError> {
    let Some(tag) = host_object_tag(pairs) else {
        return Ok(false);
    };
    match tag {
        "tree_walker" if prop == "currentNode" => {
            let walker = host_usize_field(pairs, "__lumen_walker_id");
            match (walker, &val) {
                (Some(id), ScriptValue::Element(node)) => ctx.walker_set_current(id, *node),
                (Some(id), ScriptValue::Object(node))
                    if host_object_tag(node) == Some("document") =>
                {
                    ctx.walker_set_current(id, doc.root());
                }
                _ => {
                    return Err(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_TYPE_ERROR",
                        "TreeWalker.currentNode can only be set to a node",
                    ))
                }
            }
            Ok(true)
        }
        "window" => {
            if prop == "location" {
                let s = val.to_js_string();
                set_location_href_checked(ctx, &s, false)?;
                return Ok(true);
            }
            if !is_protected_window_prop(prop) && !prop.starts_with("__lumen_") {
                ctx.set_global_var(prop, val)?;
            }
            Ok(true)
        }
        "location" => {
            let s = val.to_js_string();
            match prop {
                "hash" => set_location_hash(ctx, &s)?,
                "search" => set_location_search(ctx, &s)?,
                "pathname" => set_location_pathname(ctx, &s)?,
                "href" => set_location_href_checked(ctx, &s, false)?,
                _ => {}
            }
            Ok(true)
        }
        // The constants of `Math` cannot change.
        "math" if pairs.iter().any(|(name, _)| name == prop) => Ok(true),
        "history" | "performance" | "custom_elements" | "math" | "json" => {
            if let Some(class) = ctx.single_object_class(pairs) {
                ctx.set_fn_prototype_property(class, prop.to_string(), val)?;
            }
            Ok(true)
        }
        "map" | "set" | "weak_map" | "weak_set" => {
            if let Some((_, slot)) = CollectionSlot::of(pairs) {
                ctx.set_collection_property(slot, prop, val)?;
            }
            Ok(true)
        }
        "iterator" => {
            if prop.starts_with("__lumen_") {
                return Ok(true);
            }
            if let Some(id) = host_usize_field(pairs, "__lumen_iter_id") {
                ctx.set_iterator_property(id, prop, val)?;
            }
            Ok(true)
        }
        "url_search_params" | "mutation_observer" | "abort_controller" | "abort_signal" => Ok(true),
        "script_event" => {
            let builtin = matches!(
                prop,
                "type" | "bubbles" | "cancelable" | "defaultPrevented" | "target" | "currentTarget"
            );
            if let (false, Some(ev_id)) = (builtin, host_usize_field(pairs, "__lumen_event_id")) {
                ctx.set_script_event_expando(ev_id, prop, val)?;
            }
            Ok(true)
        }
        "fn_prototype" => {
            if prop.starts_with("__lumen_") {
                return Ok(true);
            }
            if let Some(fn_id) = host_usize_field(pairs, "__lumen_fn_id") {
                ctx.set_fn_prototype_property(fn_id, prop.to_string(), val)?;
            }
            Ok(true)
        }
        "instance" => {
            if prop.starts_with("__lumen_") {
                return Ok(true);
            }
            if let Some(inst_id) = host_usize_field(pairs, "__lumen_instance_id") {
                if ctx.write_native_base(doc, inst_id, prop, &val)? {
                    return Ok(true);
                }
                ctx.set_instance_field(inst_id, prop, val)?;
            }
            Ok(true)
        }
        "url" => {
            let Some(url_id) = host_usize_field(pairs, "__lumen_url_id") else {
                return Ok(true);
            };
            let s = val.to_js_string();
            match prop {
                "href" => set_url_href(ctx, url_id, &s)?,
                // Read-only, as `searchParams` is: assigning does nothing.
                "origin" => {}
                _ => set_url_component(ctx, url_id, prop, &s)?,
            }
            Ok(true)
        }
        "document" if prop == "onreadystatechange" => {
            ctx.set_change_handler(val);
            Ok(true)
        }
        "document" if prop == "title" => {
            let title_text = val.to_js_string();
            if let Some(tid) = doc.elements_by_tag_name("title").into_iter().next() {
                doc.set_text_content(tid, &title_text)?;
            } else if let Some(head) = doc.first_document_element(lumen_dom::DocumentElement::Head)
            {
                let tid = doc.create_element("title", &[])?;
                doc.append_child(head, tid)?;
                doc.set_text_content(tid, &title_text)?;
            }
            Ok(true)
        }
        "document" if prop == "cookie" => {
            let raw = value_to_url_string(ctx, &val);
            ctx.write_cookie(&raw)?;
            Ok(true)
        }
        "document" if !is_inert_document(pairs) && !prop.starts_with("__lumen_") => {
            ctx.set_document_own_property(doc, prop, val)?;
            Ok(true)
        }
        "style" => {
            let Some(node_id) = host_node_id(pairs) else {
                return Ok(true);
            };
            let s = cssom::written_text(Some(&val));
            let before = doc.revision();
            if prop == "cssText" {
                set_inline_css_text(ctx, doc, node_id, &s)?;
            } else {
                doc.set_inline_style_property(node_id, prop, &s)?;
            }
            note_style_change(ctx, doc, node_id, before)?;
            Ok(true)
        }
        "dataset" => {
            if prop.starts_with("__lumen_") {
                return Ok(true);
            }
            let Some(node_id) = host_node_id(pairs) else {
                return Ok(true);
            };
            let kebab = camel_to_kebab(prop);
            if kebab.is_empty() {
                return Ok(true);
            }
            let attr_name = format!("data-{kebab}");
            let val_str = val.to_js_string();
            ctx.alloc_heap(
                attr_name
                    .len()
                    .saturating_add(val_str.len())
                    .saturating_add(16),
            )?;
            doc.set_attribute(node_id, &attr_name, &val_str)?;
            ctx.mark_dom_mutated();
            record_attr_mutation(ctx, doc, node_id, &attr_name)?;
            Ok(true)
        }
        "css_rule" => cssom::set_rule_property(ctx, doc, pairs, prop, &val),
        "css_rule_style" => {
            cssom::set_style_property(ctx, doc, pairs, prop, &val)?;
            Ok(true)
        }
        "css_media_list" => cssom::set_media_property(ctx, doc, pairs, prop, &val),
        "storage" => Ok(true),
        "canvas2d" => {
            let Some(node_id) = host_node_id(pairs) else {
                return Ok(true);
            };
            let surface = doc.ensure_canvas_surface(node_id)?;
            match prop {
                "fillStyle" => {
                    let s = val.to_js_string();
                    if let Some(c) = parse_css_color(&s) {
                        surface.fill_style = s;
                        surface.fill_rgba = [c.r, c.g, c.b, c.a];
                        ctx.mark_dom_mutated();
                    }
                }
                "strokeStyle" => {
                    let s = val.to_js_string();
                    if let Some(c) = parse_css_color(&s) {
                        surface.stroke_style = s;
                        surface.stroke_rgba = [c.r, c.g, c.b, c.a];
                        ctx.mark_dom_mutated();
                    }
                }
                "lineWidth" => {
                    let lw = val.to_number() as f32;
                    if lw.is_finite() && lw > 0.0 {
                        surface.line_width = lw.min(64.0);
                        ctx.mark_dom_mutated();
                    }
                }
                _ => {}
            }
            Ok(true)
        }
        _ => Ok(false),
    }
}

pub(crate) fn call_host_object_method(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    pairs: &[(String, ScriptValue)],
    method: &str,
    args: Vec<ScriptValue>,
    event_state: Option<&mut EventRuntimeState>,
) -> Result<Option<ScriptValue>, LumenError> {
    let Some(tag) = host_object_tag(pairs) else {
        return Ok(None);
    };
    match tag {
        "css_sheet" => cssom::call_sheet_method(ctx, doc, pairs, method, &args),
        "css_rule_style" => cssom::call_style_method(ctx, doc, pairs, method, &args),
        "css_media_list" => cssom::call_media_method(ctx, doc, pairs, method, &args),
        "location" => match method {
            "toString" => Ok(Some(ScriptValue::String(
                ctx.location_href().to_string().into(),
            ))),
            "reload" => {
                ctx.request_location_reload();
                Ok(Some(ScriptValue::Undefined))
            }
            "assign" => {
                if let Some(url) = args.first().map(ScriptValue::to_js_string) {
                    set_location_href_checked(ctx, &url, false)?;
                }
                Ok(Some(ScriptValue::Undefined))
            }
            "replace" => {
                if let Some(url) = args.first().map(ScriptValue::to_js_string) {
                    set_location_href_checked(ctx, &url, true)?;
                }
                Ok(Some(ScriptValue::Undefined))
            }
            _ => Ok(None),
        },
        "history" => {
            let res = call_history_method(ctx, method, &args)?;
            Ok(Some(res))
        }
        "url" => {
            let Some(url_id) = host_usize_field(pairs, "__lumen_url_id") else {
                return Ok(Some(ScriptValue::Undefined));
            };
            match method {
                "toString" => Ok(Some(ScriptValue::String(
                    (ctx.url_state(url_id)
                        .map(|u| u.parsed.href.clone())
                        .unwrap_or_default())
                    .into(),
                ))),
                _ => Ok(None),
            }
        }
        "url_search_params" => {
            let Some(sp_id) = host_usize_field(pairs, "__lumen_sp_id") else {
                return Ok(Some(ScriptValue::Undefined));
            };
            let res = call_url_search_params_method(ctx, sp_id, method, &args)?;
            Ok(Some(res))
        }
        // The answer of `matchMedia` never changes in Lumen, so its listeners never run.
        "media_query_list" => match method {
            "addListener" | "removeListener" | "addEventListener" | "removeEventListener" => {
                Ok(Some(ScriptValue::Undefined))
            }
            "dispatchEvent" => Ok(Some(ScriptValue::Bool(true))),
            _ => Ok(None),
        },
        "selection" => match method {
            "getRangeAt" => Ok(Some(make_range_object(doc.root()))),
            "addRange" | "removeAllRanges" | "removeRange" | "collapse" | "collapseToStart"
            | "collapseToEnd" | "selectAllChildren" | "setBaseAndExtent" | "extend" | "empty" => {
                Ok(Some(ScriptValue::Undefined))
            }
            "containsNode" => Ok(Some(ScriptValue::Bool(false))),
            "toString" => Ok(Some(ScriptValue::String(String::new().into()))),
            _ => Ok(None),
        },
        "mutation_observer" => {
            let Some(obs_id) = host_usize_field(pairs, "__lumen_observer_id") else {
                return Ok(Some(ScriptValue::Undefined));
            };
            let res = call_mutation_observer_method(ctx, doc, obs_id, method, &args)?;
            Ok(Some(res))
        }
        "window" => match method {
            "addEventListener" | "removeEventListener" => {
                ctx.document_listener(doc, true, method == "removeEventListener", &args)?;
                Ok(Some(ScriptValue::Undefined))
            }
            "scrollTo" | "scroll" | "scrollBy" | "postMessage" | "focus" | "blur" => {
                Ok(Some(ScriptValue::Undefined))
            }
            "dispatchEvent" => Ok(Some(ScriptValue::Bool(true))),
            "matchMedia" => {
                let query = args
                    .first()
                    .map(ScriptValue::to_js_string)
                    .unwrap_or_default();
                Ok(Some(make_media_query_list(ctx, query)))
            }
            "getComputedStyle" => ctx.get_computed_style(doc, &args).map(Some),
            "getSelection" => Ok(Some(make_selection_object())),
            "toString" | "toLocaleString" => {
                Ok(Some(ScriptValue::String("[object Window]".into())))
            }
            "valueOf" => Ok(Some(make_window_object())),
            _ => Ok(None),
        },
        "document"
            if is_inert_document(pairs)
                && matches!(method, "createElement" | "createElementNS") =>
        {
            // Elements of an inert document stay un-upgraded until a document imports them.
            let tag = args
                .get(usize::from(method == "createElementNS"))
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            let tag = tag.rsplit(':').next().unwrap_or_default().to_string();
            if tag.trim().is_empty() {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_DOM_ERROR",
                    format!("{method} requires a non-empty tag name"),
                ));
            }
            let id = doc.create_element(&tag, &[])?;
            if tag.eq_ignore_ascii_case("template") {
                template_content(ctx, doc, id)?;
            }
            ctx.mark_dom_mutated();
            Ok(Some(ScriptValue::Element(id)))
        }
        "document" => {
            // `Document` is a `ParentNode`: these act on its children, like on an element's.
            let parent_node_method = matches!(method, "prepend" | "append" | "replaceChildren");
            let val = if ctx.native_node_method(method).is_some() || parent_node_method {
                call_element_method(ctx, doc, doc.root(), method, args)?
            } else {
                call_document_method(ctx, doc, method, args)?
            };
            Ok(Some(val))
        }
        "classList" => {
            let Some(node_id) = host_node_id(pairs) else {
                return Ok(Some(ScriptValue::Undefined));
            };
            let res = call_classlist_method(ctx, doc, node_id, method, args)?;
            Ok(Some(res))
        }
        "relList" => match host_node_id(pairs) {
            Some(node_id) => call_rel_list_method(ctx, doc, node_id, method, &args),
            None => Ok(Some(ScriptValue::Undefined)),
        },
        "style" => {
            let Some(node_id) = host_node_id(pairs) else {
                return Ok(Some(ScriptValue::Undefined));
            };
            let res = call_style_method(ctx, doc, node_id, method, args)?;
            Ok(Some(res))
        }
        "storage" => {
            let Some(is_local) = host_storage_is_local(pairs) else {
                return Ok(Some(ScriptValue::Undefined));
            };
            let res = call_storage_method(ctx, is_local, method, &args)?;
            Ok(Some(res))
        }
        "canvas2d" => {
            let Some(node_id) = host_node_id(pairs) else {
                return Ok(Some(ScriptValue::Undefined));
            };
            let res = call_canvas2d_method(ctx, doc, node_id, method, &args)?;
            Ok(Some(res))
        }
        "fetch_response" => {
            let body = pairs
                .iter()
                .find(|(k, _)| k == "__lumen_body")
                .map_or_else(String::new, |(_, v)| v.to_js_string());
            match method {
                "text" => {
                    ctx.alloc_heap(body.len())?;
                    Ok(Some(make_settled_promise(ScriptValue::String(body.into()))))
                }
                "json" => match parse_json_value(ctx, &body) {
                    Ok(val) => Ok(Some(make_settled_promise(val))),
                    Err(err) => Ok(Some(make_rejected_promise(err.message))),
                },
                // The body is kept whole, so a copy can be read independently.
                "clone" => {
                    ctx.alloc_heap(body.len().saturating_add(64))?;
                    Ok(Some(ScriptValue::Object(pairs.to_vec().into())))
                }
                _ => Ok(None),
            }
        }
        "headers" => {
            let target = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default()
                .to_ascii_lowercase();
            let entries = pairs
                .iter()
                .find(|(k, _)| k == "__lumen_headers")
                .and_then(|(_, v)| match v {
                    ScriptValue::Array(items) => Some(items.snapshot()),
                    _ => None,
                })
                .unwrap_or_default();
            let found = entries.iter().find_map(|entry| {
                if let ScriptValue::Array(kv) = entry {
                    let kv = kv.items();
                    if kv.first().map(ScriptValue::to_js_string).as_deref() == Some(target.as_str())
                    {
                        return kv.get(1).map(ScriptValue::to_js_string);
                    }
                }
                None
            });
            match method {
                "get" => {
                    Ok(Some(found.map_or(ScriptValue::Null, |s| {
                        ScriptValue::String(s.into())
                    })))
                }
                "has" => Ok(Some(ScriptValue::Bool(found.is_some()))),
                _ => Ok(None),
            }
        }
        "console" => {
            if matches!(method, "log" | "warn" | "error" | "info" | "debug") {
                let line = args
                    .iter()
                    .map(|value| console_text(ctx, value))
                    .collect::<Vec<_>>()
                    .join(" ");
                if method == "error" {
                    let _logged =
                        record(ErrorTier::Medium, Subsystem::Script, "CONSOLE_ERROR", &line);
                }
                ctx.push_console_log(line)?;
            }
            Ok(Some(ScriptValue::Undefined))
        }
        "computed_style" if method == "getPropertyValue" => {
            let key = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            Ok(Some(
                crate::computed_style::read_property(pairs, &key)
                    .unwrap_or_else(|| ScriptValue::String(String::new().into())),
            ))
        }
        "computed_style" if method == "item" => {
            let idx = args.first().map_or(0, |v| v.to_number().max(0.0) as usize);
            Ok(Some(
                crate::computed_style::read_property(pairs, &idx.to_string())
                    .unwrap_or_else(|| ScriptValue::String(String::new().into())),
            ))
        }
        "math" if !MATH_METHODS.contains(&method) => Ok(None),
        "math" => {
            let val = call_math_method(method, &args);
            Ok(Some(val))
        }
        "event" => {
            if let (Some(eid), Some(state)) = (host_event_id(pairs), event_state) {
                if state.id == eid {
                    match method {
                        "preventDefault" => state.default_prevented = true,
                        "stopPropagation" => state.propagation_stopped = true,
                        _ => {}
                    }
                }
            }
            Ok(Some(ScriptValue::Undefined))
        }
        "script_event" => {
            if let Some(ev_id) = host_usize_field(pairs, "__lumen_event_id") {
                match method {
                    "preventDefault" => ctx.prevent_script_event_default(ev_id),
                    "initEvent" | "initCustomEvent" | "initUIEvent" | "initMouseEvent"
                    | "initKeyboardEvent" => {
                        let event_type = args
                            .first()
                            .map(ScriptValue::to_js_string)
                            .unwrap_or_default();
                        check_string_bytes_limit(event_type.len(), ctx.limits().max_string_bytes)?;
                        let detail = match method {
                            "initCustomEvent" => {
                                Some(args.get(3).cloned().unwrap_or(ScriptValue::Null))
                            }
                            "initUIEvent" | "initMouseEvent" => {
                                Some(args.get(4).cloned().unwrap_or(ScriptValue::Number(0.0)))
                            }
                            _ => None,
                        };
                        ctx.init_script_event(
                            ev_id,
                            event_type,
                            args.get(1).is_some_and(ScriptValue::is_truthy),
                            args.get(2).is_some_and(ScriptValue::is_truthy),
                            detail,
                        )?;
                    }
                    "stopPropagation" | "stopImmediatePropagation" => {
                        ctx.stop_script_event_propagation(
                            ev_id,
                            method == "stopImmediatePropagation",
                        );
                    }
                    "composedPath" => {
                        let target = ctx.script_event_state(ev_id).and_then(|ev| ev.target);
                        let path = event_path(doc, target);
                        ctx.charge_array_bytes(&path)?;
                        return Ok(Some(ScriptValue::Array(JsArray::from(path))));
                    }
                    _ => return Ok(None),
                }
                return Ok(Some(ScriptValue::Undefined));
            }
            Ok(None)
        }
        "range" => match method {
            "selectNode" | "selectNodeContents" | "setStart" | "setEnd" | "setStartBefore"
            | "setStartAfter" | "setEndBefore" | "setEndAfter" | "collapse" | "detach"
            | "deleteContents" | "insertNode" | "surroundContents" => {
                Ok(Some(ScriptValue::Undefined))
            }
            "cloneRange" => Ok(Some(make_range_object(doc.root()))),
            "cloneContents" | "extractContents" => {
                let frag = doc.create_element("div", &[])?;
                ctx.register_document_fragment(frag)?;
                Ok(Some(ScriptValue::Element(frag)))
            }
            "createContextualFragment" => {
                let html = args
                    .first()
                    .map(ScriptValue::to_js_string)
                    .unwrap_or_default();
                let frag = doc.create_element("div", &[])?;
                ctx.register_document_fragment(frag)?;
                if !html.is_empty() {
                    set_element_inner_html(ctx, doc, frag, &html)?;
                }
                Ok(Some(ScriptValue::Element(frag)))
            }
            "getBoundingClientRect" => Ok(Some(make_zero_dom_rect())),
            "getClientRects" => Ok(Some(ScriptValue::Array(JsArray::default()))),
            "toString" => Ok(Some(ScriptValue::String(String::new().into()))),
            _ => Ok(None),
        },
        "tree_walker" => {
            let Some(walker_id) = host_usize_field(pairs, "__lumen_walker_id") else {
                return Ok(Some(ScriptValue::Null));
            };
            match WalkerMove::from_method(method) {
                Some(step) => Ok(Some(
                    ctx.walker_move(doc, walker_id, step)
                        .map_or(ScriptValue::Null, |node| node_or_document(doc, node)),
                )),
                None if method == "detach" => Ok(Some(ScriptValue::Undefined)),
                None => Ok(None),
            }
        }
        "iterator" => {
            let Some(iter_id) = host_usize_field(pairs, "__lumen_iter_id") else {
                return Ok(Some(ScriptValue::Undefined));
            };
            if ctx.iterator_property(iter_id, method).is_some() {
                return Ok(None);
            }
            match method {
                "next" => Ok(Some(ctx.iterator_next(iter_id)?)),
                "return" => Ok(Some(ctx.alloc_plain_object(vec![
                    ("value".to_string(), ScriptValue::Undefined),
                    ("done".to_string(), ScriptValue::Bool(true)),
                ])?)),
                _ => Ok(None),
            }
        }
        "abort_signal" => {
            let Some(sig_id) = host_usize_field(pairs, "__lumen_signal_id") else {
                return Ok(Some(ScriptValue::Undefined));
            };
            match method {
                "addEventListener" => {
                    let event_type = args
                        .first()
                        .map(ScriptValue::to_js_string)
                        .unwrap_or_default();
                    let listener = args.get(1).cloned().unwrap_or(ScriptValue::Undefined);
                    if event_type.eq_ignore_ascii_case("abort") {
                        if let Some(fn_id) = ctx.listener_callback(doc, &listener)? {
                            ctx.add_abort_listener(sig_id, fn_id)?;
                        }
                    }
                    Ok(Some(ScriptValue::Undefined))
                }
                "removeEventListener" => Ok(Some(ScriptValue::Undefined)),
                _ => Ok(None),
            }
        }
        "map" | "weak_map" => {
            let kind = if tag == "weak_map" {
                Collection::WeakMap
            } else {
                Collection::Map
            };
            let Some(map_id) = host_usize_field(pairs, "__lumen_map_id") else {
                return Ok(Some(ScriptValue::Undefined));
            };
            if !kind.has_method(method) {
                return Ok(None);
            }
            match method {
                "set" => {
                    let k = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                    let v = args.get(1).cloned().unwrap_or(ScriptValue::Undefined);
                    if let Some(error) = kind.reject_key(&k) {
                        return Err(error);
                    }
                    ctx.map_set(map_id, k, v)?;
                    Ok(Some(make_collection_object(kind, map_id)))
                }
                "get" => {
                    let k = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                    Ok(Some(ctx.map_get(map_id, &k)))
                }
                "has" => {
                    let k = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                    Ok(Some(ScriptValue::Bool(ctx.map_has(map_id, &k))))
                }
                "delete" => {
                    let k = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                    Ok(Some(ScriptValue::Bool(ctx.map_delete(map_id, &k))))
                }
                "clear" => {
                    ctx.map_clear(map_id);
                    Ok(Some(ScriptValue::Undefined))
                }
                "keys" => Ok(Some(ctx.collection_iterator_over(
                    CollectionSlot::Map(map_id),
                    CollectionProjection::Keys,
                    "map_iterator",
                ))),
                "values" => Ok(Some(ctx.collection_iterator_over(
                    CollectionSlot::Map(map_id),
                    CollectionProjection::Values,
                    "map_iterator",
                ))),
                "entries" => Ok(Some(ctx.collection_iterator_over(
                    CollectionSlot::Map(map_id),
                    CollectionProjection::Entries,
                    "map_iterator",
                ))),
                _ => Ok(None),
            }
        }
        "set" | "weak_set" => {
            let kind = if tag == "weak_set" {
                Collection::WeakSet
            } else {
                Collection::Set
            };
            let Some(set_id) = host_usize_field(pairs, "__lumen_set_id") else {
                return Ok(Some(ScriptValue::Undefined));
            };
            if !kind.has_method(method) {
                return Ok(None);
            }
            match method {
                "add" => {
                    let v = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                    if let Some(error) = kind.reject_key(&v) {
                        return Err(error);
                    }
                    ctx.set_add(set_id, v)?;
                    Ok(Some(make_collection_object(kind, set_id)))
                }
                "has" => {
                    let v = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                    Ok(Some(ScriptValue::Bool(ctx.set_has(set_id, &v))))
                }
                "delete" => {
                    let v = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                    Ok(Some(ScriptValue::Bool(ctx.set_delete(set_id, &v))))
                }
                "clear" => {
                    ctx.set_clear(set_id);
                    Ok(Some(ScriptValue::Undefined))
                }
                "values" | "keys" => Ok(Some(ctx.collection_iterator_over(
                    CollectionSlot::Set(set_id),
                    CollectionProjection::Values,
                    "set_iterator",
                ))),
                "entries" => Ok(Some(ctx.collection_iterator_over(
                    CollectionSlot::Set(set_id),
                    CollectionProjection::Entries,
                    "set_iterator",
                ))),
                _ => Ok(None),
            }
        }
        _ => Ok(None),
    }
}

/// Element methods that can be read as function values from `Element.prototype`.
pub(crate) const ELEMENT_PROTOTYPE_METHODS: &[&str] = &[
    "getAttributeNS",
    "setAttributeNS",
    "hasAttributeNS",
    "removeAttributeNS",
    "getAttribute",
    "setAttribute",
    "removeAttribute",
    "hasAttribute",
    "hasAttributes",
    "getAttributeNames",
    "remove",
    "addEventListener",
    "removeEventListener",
    "getBoundingClientRect",
    "cloneNode",
    "querySelector",
    "querySelectorAll",
    "getElementsByTagName",
    "getElementsByClassName",
    "replaceChild",
    "getRootNode",
    "attachShadow",
    "dispatchEvent",
    "focus",
    "blur",
    "click",
    "matches",
    "closest",
    "append",
    "prepend",
    "before",
    "after",
    "replaceWith",
    "replaceChildren",
    "toggleAttribute",
    "insertAdjacentHTML",
    "insertAdjacentElement",
    "insertAdjacentText",
    "scroll",
    "scrollTo",
    "scrollBy",
    "scrollIntoView",
];

/// Slot methods that belong on `HTMLSlotElement.prototype` rather than `Element.prototype`.
pub(crate) const SLOT_PROTOTYPE_METHODS: &[&str] = &["assignedNodes", "assignedElements"];

/// Document methods that can be read as function values from `Document.prototype`.
pub(crate) const DOCUMENT_PROTOTYPE_METHODS: &[&str] = &[
    "getElementById",
    "querySelector",
    "querySelectorAll",
    "getElementsByTagName",
    "getElementsByClassName",
    "createElement",
    "createElementNS",
    "createTextNode",
    "createComment",
    "createDocumentFragment",
    "createEvent",
    "createRange",
    "getSelection",
    "createTreeWalker",
    "createNodeIterator",
    "importNode",
    "adoptNode",
    "hasFocus",
    "dispatchEvent",
];

/// `tagName`: uppercase for HTML elements, as written for SVG ones.
fn shown_tag_name(tag: &str) -> String {
    if crate::vm::interfaces::is_svg_tag(tag) {
        tag.to_string()
    } else {
        tag.to_ascii_uppercase()
    }
}

pub(crate) fn call_document_method(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    method: &str,
    args: Vec<ScriptValue>,
) -> Result<ScriptValue, LumenError> {
    match method {
        "getElementById" => {
            let id_str = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            Ok(doc
                .get_element_by_id(&id_str)
                .map_or(ScriptValue::Null, ScriptValue::Element))
        }
        "querySelector" | "querySelectorAll" => {
            let selector = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            query_elements(ctx, doc, doc.root(), &selector, method == "querySelector")
        }
        "getElementsByTagName" => {
            let tag = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            let arr: Vec<ScriptValue> = doc
                .elements_by_tag_name(&tag)
                .into_iter()
                .map(ScriptValue::Element)
                .collect();
            ctx.charge_array_bytes(&arr)?;
            Ok(ScriptValue::Array(JsArray::of_kind(
                arr,
                ArrayKind::HtmlCollection,
            )))
        }
        "write" | "writeln" => {
            let mut html: String = args.iter().map(ScriptValue::to_js_string).collect();
            if method == "writeln" {
                html.push('\n');
            }
            document_write(ctx, doc, &html)?;
            Ok(ScriptValue::Undefined)
        }
        "createElement" => {
            let tag = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            if tag.trim().is_empty() {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_DOM_ERROR",
                    "createElement requires non-empty tag name",
                ));
            }
            let id = doc.create_element(&tag, &[])?;
            ctx.queue_created_element(doc, id);
            if tag.eq_ignore_ascii_case("template") {
                template_content(ctx, doc, id)?;
            }
            ctx.mark_dom_mutated();
            Ok(ScriptValue::Element(id))
        }
        "createElementNS" => {
            let tag = args
                .get(1)
                .map(ScriptValue::to_js_string)
                .unwrap_or_else(|| "div".to_string());
            let tag_lower = tag.to_ascii_lowercase();
            let id = doc.create_element(&tag_lower, &[])?;
            ctx.queue_created_element(doc, id);
            ctx.mark_dom_mutated();
            Ok(ScriptValue::Element(id))
        }
        "getElementsByClassName" => {
            let cls = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            let nodes: Vec<ScriptValue> = if cls.is_empty() {
                Vec::new()
            } else {
                let sel = format!(".{cls}");
                query_selector_matches(doc, doc.root(), &sel, ctx.limits(), false)?
                    .into_iter()
                    .map(ScriptValue::Element)
                    .collect()
            };
            Ok(ScriptValue::Array(JsArray::of_kind(
                nodes,
                ArrayKind::HtmlCollection,
            )))
        }
        // `importNode` copies (Polymer stamps every instance from the same template this way);
        // `adoptNode` hands back the node itself, as Lumen has a single document.
        "importNode" => match args.first() {
            Some(&ScriptValue::Element(node)) => {
                let deep = args.get(1).is_some_and(ScriptValue::is_truthy);
                let cloned = clone_dom_node(ctx, doc, node, deep, 0)?;
                ctx.queue_upgrade(cloned);
                ctx.mark_dom_mutated();
                Ok(ScriptValue::Element(cloned))
            }
            other => Ok(other.cloned().unwrap_or(ScriptValue::Null)),
        },
        "adoptNode" => Ok(args.first().cloned().unwrap_or(ScriptValue::Null)),
        // A real event with an empty type, which `initEvent` or `initCustomEvent` sets up.
        "createEvent" => {
            let custom = args
                .first()
                .map(ScriptValue::to_js_string)
                .is_some_and(|interface| interface.eq_ignore_ascii_case("customevent"));
            let event_id = ctx.alloc_script_event(
                String::new(),
                false,
                false,
                custom.then_some(ScriptValue::Null),
            )?;
            Ok(make_script_event_object(event_id))
        }
        "createTextNode" => {
            let text = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            let id = doc.create_text(&text)?;
            ctx.mark_dom_mutated();
            Ok(ScriptValue::Element(id))
        }
        "createComment" => {
            let data = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            let id = doc.create_comment(&data)?;
            Ok(ScriptValue::Element(id))
        }
        "createDocumentFragment" => {
            let id = doc.create_element("div", &[])?;
            ctx.register_document_fragment(id)?;
            Ok(ScriptValue::Element(id))
        }
        "createRange" => Ok(make_range_object(doc.root())),
        "getSelection" => Ok(make_selection_object()),
        "addEventListener" | "removeEventListener" => {
            ctx.document_listener(doc, false, method == "removeEventListener", &args)?;
            Ok(ScriptValue::Undefined)
        }
        "hasFocus" => Ok(ScriptValue::Bool(true)),
        // Listeners are not invoked yet; report the event as not cancelled.
        "dispatchEvent" => Ok(ScriptValue::Bool(true)),
        "createTreeWalker" | "createNodeIterator" => {
            let root = match args.first() {
                Some(ScriptValue::Element(id)) => *id,
                _ => doc.root(),
            };
            let show = args
                .get(1)
                .filter(|v| !matches!(v, ScriptValue::Undefined))
                .map_or(u32::MAX, |v| v.to_number() as u32);
            if matches!(args.get(2), Some(v) if !matches!(v, ScriptValue::Null | ScriptValue::Undefined))
            {
                let _logged = record(
                    ErrorTier::Low,
                    Subsystem::Script,
                    "SCRIPT_TREE_WALKER_FILTER",
                    format!(
                        "{method} was given a filter callback, which Lumen does not call: only \
                         whatToShow selects the nodes it returns"
                    ),
                );
            }
            let walker_id = ctx.walker_new(root, show);
            Ok(ScriptValue::Object(
                vec![
                    (
                        TAG_KEY.to_string(),
                        ScriptValue::String("tree_walker".into()),
                    ),
                    (
                        "__lumen_walker_id".to_string(),
                        ScriptValue::Number(walker_id as f64),
                    ),
                    (
                        "whatToShow".to_string(),
                        ScriptValue::Number(f64::from(show)),
                    ),
                    ("root".to_string(), node_or_document(doc, root)),
                    ("currentNode".to_string(), node_or_document(doc, root)),
                ]
                .into(),
            ))
        }
        "toString" | "toLocaleString" => Ok(ScriptValue::String("[object HTMLDocument]".into())),
        "valueOf" => Ok(make_document_object()),
        "hasOwnProperty" | "propertyIsEnumerable" | "isPrototypeOf" => Ok(ScriptValue::Bool(false)),
        _ => Err(ctx.guarded_record(
            "SCRIPT_TYPE_ERROR",
            "SCRIPT_TYPE_IN_TRY",
            format!("unknown document method '{method}'"),
        )),
    }
}

fn query_elements(
    ctx: &mut ScriptContext,
    doc: &Document,
    root: NodeId,
    source: &str,
    first_only: bool,
) -> Result<ScriptValue, LumenError> {
    let ids = query_selector_matches(doc, root, source, ctx.limits(), first_only)?;
    if first_only {
        return Ok(ids
            .into_iter()
            .next()
            .map_or(ScriptValue::Null, ScriptValue::Element));
    }
    let elements: Vec<_> = ids.into_iter().map(ScriptValue::Element).collect();
    ctx.charge_array_bytes(&elements)?;
    Ok(ScriptValue::Array(JsArray::of_kind(
        elements,
        ArrayKind::NodeList,
    )))
}

/// The selectors of `querySelector`, `matches` and `closest`: invalid ones throw a `SyntaxError`,
/// which libraries rely on to fall back to their own matching.
fn parse_query(
    source: &str,
    limits: &ResourceLimits,
) -> Result<Vec<lumen_css::Selector>, LumenError> {
    let selectors = parse_selector_list(source, limits)?;
    if selectors.is_empty() {
        return Err(record(
            ErrorTier::Low,
            Subsystem::Script,
            "DOM_SELECTOR_SYNTAX",
            format!("'{}' is not a valid selector", clip(source, 80)),
        ));
    }
    Ok(selectors)
}

fn clip(text: &str, most: usize) -> String {
    text.chars().take(most).collect()
}

fn query_selector_matches(
    doc: &Document,
    root: NodeId,
    selector_src: &str,
    limits: &ResourceLimits,
    first_only: bool,
) -> Result<Vec<NodeId>, LumenError> {
    let selectors = parse_query(selector_src, limits)?;
    let mut matches = Vec::new();
    for id in doc.descendants(root) {
        if !matches!(doc.node(id).map(|n| &n.kind), Some(NodeKind::Element(_))) {
            continue;
        }
        if selectors
            .iter()
            .any(|sel| sel.matches_in_scope(doc, id, root))
        {
            matches.push(id);
            if first_only {
                break;
            }
        }
    }
    Ok(matches)
}

/// `delete element.dataset.name`, `delete localStorage.key`.
pub(crate) fn delete_host_object_property(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    pairs: &[(String, ScriptValue)],
    prop: &str,
) -> Result<(), LumenError> {
    if let Some(is_local) = host_storage_is_local(pairs) {
        ctx.storage_remove(is_local, prop);
        return Ok(());
    }
    let Some(node_id) = host_node_id(pairs) else {
        return Ok(());
    };
    if host_object_tag(pairs) == Some("dataset") {
        let attr_name = format!("data-{}", camel_to_kebab(prop));
        if doc.get_attribute(node_id, &attr_name).is_some() {
            doc.remove_attribute(node_id, &attr_name)?;
            ctx.mark_dom_mutated();
            record_attr_mutation(ctx, doc, node_id, &attr_name)?;
        }
    }
    Ok(())
}

fn call_classlist_method(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    node_id: NodeId,
    method: &str,
    args: Vec<ScriptValue>,
) -> Result<ScriptValue, LumenError> {
    match method {
        "add" => {
            let mut changed = false;
            for arg in args {
                if doc.add_class(node_id, &arg.to_js_string())? {
                    ctx.mark_dom_mutated();
                    changed = true;
                }
            }
            if changed {
                record_attr_mutation(ctx, doc, node_id, "class")?;
            }
            Ok(ScriptValue::Undefined)
        }
        "remove" => {
            let mut changed = false;
            for arg in args {
                if doc.remove_class(node_id, &arg.to_js_string())? {
                    ctx.mark_dom_mutated();
                    changed = true;
                }
            }
            if changed {
                record_attr_mutation(ctx, doc, node_id, "class")?;
            }
            Ok(ScriptValue::Undefined)
        }
        "toggle" => {
            let cls = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            let present = doc.has_class(node_id, &cls);
            let wanted = match args.get(1) {
                None | Some(ScriptValue::Undefined) => !present,
                Some(force) => force.is_truthy(),
            };
            if wanted != present {
                doc.toggle_class(node_id, &cls)?;
                ctx.mark_dom_mutated();
                record_attr_mutation(ctx, doc, node_id, "class")?;
            }
            Ok(ScriptValue::Bool(wanted))
        }
        "contains" => {
            let cls = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            Ok(ScriptValue::Bool(doc.has_class(node_id, cls.trim())))
        }
        "item" => {
            let index = args.first().map_or(0.0, ScriptValue::to_number);
            let tokens = class_tokens(doc, node_id);
            Ok(if index >= 0.0 && index.fract() == 0.0 {
                tokens
                    .get(index as usize)
                    .map_or(ScriptValue::Null, |token| {
                        ScriptValue::String(token.clone().into())
                    })
            } else {
                ScriptValue::Null
            })
        }
        "replace" => {
            let old = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            let new = args
                .get(1)
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            let mut tokens = class_tokens(doc, node_id);
            let Some(at) = tokens.iter().position(|token| *token == old) else {
                return Ok(ScriptValue::Bool(false));
            };
            if tokens.contains(&new) {
                tokens.remove(at);
            } else {
                tokens[at] = new;
            }
            doc.set_attribute(node_id, "class", &tokens.join(" "))?;
            ctx.mark_dom_mutated();
            record_attr_mutation(ctx, doc, node_id, "class")?;
            Ok(ScriptValue::Bool(true))
        }
        "toString" => Ok(ScriptValue::String(
            (doc.get_attribute(node_id, "class")
                .unwrap_or_default()
                .to_string())
            .into(),
        )),
        _ => Ok(ScriptValue::Undefined),
    }
}

/// The class names of an element, in attribute order, without duplicates.
/// Whether the element has a `relList` (`<link>`, `<a>`, `<area>`, `<form>`).
fn element_has_rel_list(doc: &Document, node_id: NodeId) -> bool {
    doc.tag_name(node_id).is_some_and(|tag| {
        ["link", "a", "area", "form"]
            .iter()
            .any(|name| tag.eq_ignore_ascii_case(name))
    })
}

fn class_tokens(doc: &Document, node_id: NodeId) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    for token in doc
        .get_attribute(node_id, "class")
        .unwrap_or_default()
        .split_ascii_whitespace()
    {
        if !tokens.iter().any(|seen| seen == token) {
            tokens.push(token.to_string());
        }
    }
    tokens
}

/// Replaces the whole inline `style` of `node_id` with the declarations of `text`.
fn set_inline_css_text(
    ctx: &ScriptContext,
    doc: &mut Document,
    node_id: NodeId,
    text: &str,
) -> Result<(), LumenError> {
    if let Err(violation) = check_limit(
        LimitKind::StringBytes,
        text.len(),
        ctx.limits().max_string_bytes,
    ) {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            violation.kind.as_str(),
            violation.to_string(),
        ));
    }
    let block = lumen_css::declaration_block(text);
    let current = doc.get_attribute(node_id, "style");
    if block.is_empty() {
        if current.is_some() {
            let _ = doc.remove_attribute(node_id, "style")?;
        }
        return Ok(());
    }
    if current == Some(block.as_str()) {
        return Ok(());
    }
    doc.set_attribute(node_id, "style", &block)
}

/// Records a write to an inline style when it changed the document since revision `before`.
fn note_style_change(
    ctx: &mut ScriptContext,
    doc: &Document,
    node_id: NodeId,
    before: u64,
) -> Result<(), LumenError> {
    if doc.revision() == before {
        return Ok(());
    }
    ctx.mark_dom_mutated();
    record_attr_mutation(ctx, doc, node_id, "style")
}

fn call_style_method(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    node_id: NodeId,
    method: &str,
    args: Vec<ScriptValue>,
) -> Result<ScriptValue, LumenError> {
    match method {
        "setProperty" => {
            if args.len() >= 2 {
                let mut value = cssom::written_text(args.get(1));
                let important = match args.get(2) {
                    None | Some(ScriptValue::Undefined | ScriptValue::Null) => false,
                    Some(priority) => {
                        let priority = priority.to_js_string();
                        if !priority.is_empty() && !priority.eq_ignore_ascii_case("important") {
                            return Ok(ScriptValue::Undefined);
                        }
                        !priority.is_empty()
                    }
                };
                if important && !value.trim().is_empty() {
                    value = format!("{} !important", value.trim());
                }
                let before = doc.revision();
                doc.set_inline_style_property(node_id, &args[0].to_js_string(), &value)?;
                note_style_change(ctx, doc, node_id, before)?;
            }
            Ok(ScriptValue::Undefined)
        }
        "getPropertyValue" => {
            let prop = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            Ok(ScriptValue::String(
                (doc.get_inline_style_property(node_id, &prop)
                    .unwrap_or_default())
                .into(),
            ))
        }
        "removeProperty" => {
            let prop = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            let prev = doc
                .get_inline_style_property(node_id, &prop)
                .unwrap_or_default();
            let before = doc.revision();
            doc.set_inline_style_property(node_id, &prop, "")?;
            note_style_change(ctx, doc, node_id, before)?;
            Ok(ScriptValue::String(prev.into()))
        }
        _ => Ok(ScriptValue::Undefined),
    }
}

pub(crate) fn call_storage_method(
    ctx: &mut ScriptContext,
    is_local: bool,
    method: &str,
    args: &[ScriptValue],
) -> Result<ScriptValue, LumenError> {
    match method {
        "getItem" => {
            let Some(key) = args.first().map(ScriptValue::to_js_string) else {
                return Ok(ScriptValue::Null);
            };
            match ctx.storage_get(is_local, &key) {
                Some(val) => {
                    ctx.alloc_heap(val.len())?;
                    Ok(ScriptValue::String(val.into()))
                }
                None => Ok(ScriptValue::Null),
            }
        }
        "setItem" => {
            if args.len() < 2 {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    "storage.setItem expects (key, value)",
                ));
            }
            let key = args[0].to_js_string();
            let val = args[1].to_js_string();
            ctx.storage_set(is_local, key, val)?;
            Ok(ScriptValue::Undefined)
        }
        "removeItem" => {
            if let Some(key) = args.first().map(ScriptValue::to_js_string) {
                ctx.storage_remove(is_local, &key);
            }
            Ok(ScriptValue::Undefined)
        }
        "clear" => {
            ctx.storage_clear(is_local);
            Ok(ScriptValue::Undefined)
        }
        "key" => {
            let raw = args.first().map_or(f64::NAN, ScriptValue::to_number);
            if !raw.is_finite() || raw < 0.0 {
                return Ok(ScriptValue::Null);
            }
            let idx = raw as usize;
            match ctx.storage_key(is_local, idx) {
                Some(k) => {
                    ctx.alloc_heap(k.len())?;
                    Ok(ScriptValue::String(k.into()))
                }
                None => Ok(ScriptValue::Null),
            }
        }
        _ => Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_TYPE_ERROR",
            format!("unknown storage method '{method}'"),
        )),
    }
}

/// The `console` methods; all but `log`, `info`, `debug`, `warn` and `error` do nothing.
pub(crate) const CONSOLE_METHODS: &[&str] = &[
    "log",
    "info",
    "debug",
    "warn",
    "error",
    "trace",
    "dir",
    "dirxml",
    "table",
    "group",
    "groupCollapsed",
    "groupEnd",
    "time",
    "timeEnd",
    "timeLog",
    "timeStamp",
    "count",
    "countReset",
    "assert",
    "clear",
    "profile",
    "profileEnd",
];

pub(crate) const MATH_METHODS: &[&str] = &[
    "abs", "floor", "ceil", "round", "trunc", "sign", "sqrt", "cbrt", "sin", "cos", "tan", "asin",
    "acos", "atan", "atan2", "pow", "exp", "log", "log2", "log10", "min", "max", "random", "hypot",
    "expm1", "log1p", "sinh", "cosh", "tanh", "asinh", "acosh", "atanh", "imul", "clz32", "fround",
];

fn next_math_random() -> f64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static STATE: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
    let mut x = STATE.load(Ordering::Relaxed);
    loop {
        let mut y = x;
        y ^= y >> 12;
        y ^= y << 25;
        y ^= y >> 27;
        let next = if y == 0 { 0x9E37_79B9_7F4A_7C15 } else { y };
        if STATE
            .compare_exchange_weak(x, next, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            let out = next.wrapping_mul(0x2545_F491_4F6C_DD1D);
            return ((out >> 11) as f64) * (1.0 / ((1u64 << 53) as f64));
        }
        x = STATE.load(Ordering::Relaxed);
    }
}

pub(crate) fn call_math_method(method: &str, args: &[ScriptValue]) -> ScriptValue {
    let nums: Vec<f64> = args.iter().map(ScriptValue::to_number).collect();
    let n0 = || nums.first().copied().unwrap_or(f64::NAN);
    let n1 = || nums.get(1).copied().unwrap_or(f64::NAN);
    match method {
        "abs" => ScriptValue::Number(n0().abs()),
        "floor" => ScriptValue::Number(n0().floor()),
        "ceil" => ScriptValue::Number(n0().ceil()),
        // Halves round up: -2.5 to -2.
        "round" => {
            let value = n0();
            let floor = value.floor();
            ScriptValue::Number(if value - floor >= 0.5 {
                floor + 1.0
            } else {
                floor
            })
        }
        "expm1" => ScriptValue::Number(n0().exp_m1()),
        "log1p" => ScriptValue::Number(n0().ln_1p()),
        "sinh" => ScriptValue::Number(n0().sinh()),
        "cosh" => ScriptValue::Number(n0().cosh()),
        "tanh" => ScriptValue::Number(n0().tanh()),
        "asinh" => ScriptValue::Number(n0().asinh()),
        "acosh" => ScriptValue::Number(n0().acosh()),
        "atanh" => ScriptValue::Number(n0().atanh()),
        "min" | "max" if nums.iter().any(|n| n.is_nan()) => ScriptValue::Number(f64::NAN),
        "trunc" => ScriptValue::Number(n0().trunc()),
        "sign" => {
            let v = n0();
            let s = if v.is_nan() || v == 0.0 {
                v
            } else if v > 0.0 {
                1.0
            } else {
                -1.0
            };
            ScriptValue::Number(s)
        }
        "sqrt" => ScriptValue::Number(n0().sqrt()),
        "cbrt" => ScriptValue::Number(n0().cbrt()),
        "sin" => ScriptValue::Number(n0().sin()),
        "cos" => ScriptValue::Number(n0().cos()),
        "tan" => ScriptValue::Number(n0().tan()),
        "asin" => ScriptValue::Number(n0().asin()),
        "acos" => ScriptValue::Number(n0().acos()),
        "atan" => ScriptValue::Number(n0().atan()),
        "atan2" => ScriptValue::Number(n0().atan2(n1())),
        "pow" => ScriptValue::Number(n0().powf(n1())),
        "exp" => ScriptValue::Number(n0().exp()),
        "log" => ScriptValue::Number(n0().ln()),
        "log2" => ScriptValue::Number(n0().log2()),
        "log10" => ScriptValue::Number(n0().log10()),
        "random" => ScriptValue::Number(next_math_random()),
        "hypot" => {
            let sum_sq: f64 = nums.iter().map(|v| v * v).sum();
            ScriptValue::Number(if nums.iter().any(|v| v.is_infinite()) {
                f64::INFINITY
            } else {
                sum_sq.sqrt()
            })
        }
        "imul" => {
            let a = (n0() as i64) as i32;
            let b = (n1() as i64) as i32;
            ScriptValue::Number(f64::from(a.wrapping_mul(b)))
        }
        "clz32" => {
            let a = (n0() as i64) as u32;
            ScriptValue::Number(f64::from(a.leading_zeros()))
        }
        "fround" => ScriptValue::Number(f64::from(n0() as f32)),
        "min" => {
            let m = nums.iter().copied().fold(f64::INFINITY, f64::min);
            ScriptValue::Number(m)
        }
        "max" => {
            let m = nums.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            ScriptValue::Number(m)
        }
        _ => ScriptValue::Undefined,
    }
}

fn call_canvas2d_method(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    node_id: NodeId,
    method: &str,
    args: &[ScriptValue],
) -> Result<ScriptValue, LumenError> {
    let arg_f32 = |i: usize, def: f32| -> f32 {
        args.get(i).map_or(def, |v| {
            let n = v.to_number() as f32;
            if n.is_finite() {
                n
            } else {
                def
            }
        })
    };

    let surface = doc.step_canvas_op(node_id)?;
    match method {
        "clearRect" => {
            surface.clear_rect(
                arg_f32(0, 0.0),
                arg_f32(1, 0.0),
                arg_f32(2, 0.0),
                arg_f32(3, 0.0),
            );
            ctx.mark_dom_mutated();
        }
        "fillRect" => {
            surface.fill_rect(
                arg_f32(0, 0.0),
                arg_f32(1, 0.0),
                arg_f32(2, 0.0),
                arg_f32(3, 0.0),
            );
            ctx.mark_dom_mutated();
        }
        "strokeRect" => {
            surface.stroke_rect(
                arg_f32(0, 0.0),
                arg_f32(1, 0.0),
                arg_f32(2, 0.0),
                arg_f32(3, 0.0),
            );
            ctx.mark_dom_mutated();
        }
        "beginPath" => surface.begin_path(),
        "moveTo" => surface.move_to(arg_f32(0, 0.0), arg_f32(1, 0.0)),
        "lineTo" => surface.line_to(arg_f32(0, 0.0), arg_f32(1, 0.0)),
        "arc" => surface.arc(
            arg_f32(0, 0.0),
            arg_f32(1, 0.0),
            arg_f32(2, 0.0),
            arg_f32(3, 0.0),
            arg_f32(4, std::f32::consts::TAU),
        ),
        "fill" => {
            surface.fill_path();
            ctx.mark_dom_mutated();
        }
        "stroke" => {
            surface.stroke_path();
            ctx.mark_dom_mutated();
        }
        "fillText" => {
            let text = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            let x = arg_f32(1, 0.0);
            let y = arg_f32(2, 0.0);
            let max_w = args
                .get(3)
                .map(|v| v.to_number() as f32)
                .filter(|w| w.is_finite() && *w > 0.0);
            surface.fill_text_bars(&text, x, y, max_w);
            ctx.mark_dom_mutated();
        }
        "measureText" => {
            let text = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            let font_px = 10.0f64;
            let width = text.chars().count() as f64 * (font_px * 0.6);
            let metrics = ctx.alloc_plain_object(vec![
                ("width".to_string(), ScriptValue::Number(width)),
                (
                    "actualBoundingBoxLeft".to_string(),
                    ScriptValue::Number(0.0),
                ),
                (
                    "actualBoundingBoxRight".to_string(),
                    ScriptValue::Number(width),
                ),
                (
                    "actualBoundingBoxAscent".to_string(),
                    ScriptValue::Number(font_px * 0.8),
                ),
                (
                    "actualBoundingBoxDescent".to_string(),
                    ScriptValue::Number(font_px * 0.2),
                ),
                (
                    "fontBoundingBoxAscent".to_string(),
                    ScriptValue::Number(font_px * 0.8),
                ),
                (
                    "fontBoundingBoxDescent".to_string(),
                    ScriptValue::Number(font_px * 0.2),
                ),
            ])?;
            return Ok(metrics);
        }
        "drawImage" => {
            // Standard 3/5/9-argument forms: drawImage(image, dx, dy[, dw, dh]) or
            // drawImage(image, sx, sy, sw, sh, dx, dy, dw, dh). Mark dirty when a valid
            // source is supplied; unloaded or external images gracefully no-op.
            if args.len() < 3 {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    format!(
                        "CanvasRenderingContext2D.drawImage requires at least 3 arguments, got {}",
                        args.len()
                    ),
                ));
            }
            ctx.mark_dom_mutated();
        }
        "save" | "restore" | "scale" | "translate" | "rotate" | "transform" | "setTransform"
        | "resetTransform" | "closePath" | "clip" | "strokeText" | "setLineDash"
        | "quadraticCurveTo" | "bezierCurveTo" | "arcTo" | "ellipse" | "reset" => {}
        "rect" | "roundRect" => {
            let x = arg_f32(0, 0.0);
            let y = arg_f32(1, 0.0);
            let w = arg_f32(2, 0.0);
            let h = arg_f32(3, 0.0);
            surface.move_to(x, y);
            surface.line_to(x + w, y);
            surface.line_to(x + w, y + h);
            surface.line_to(x, y + h);
            surface.line_to(x, y);
        }
        "getLineDash" => {
            return Ok(ScriptValue::Array(JsArray::from(Vec::new())));
        }
        "getTransform" => {
            let m = ctx.alloc_plain_object(vec![
                ("a".to_string(), ScriptValue::Number(1.0)),
                ("b".to_string(), ScriptValue::Number(0.0)),
                ("c".to_string(), ScriptValue::Number(0.0)),
                ("d".to_string(), ScriptValue::Number(1.0)),
                ("e".to_string(), ScriptValue::Number(0.0)),
                ("f".to_string(), ScriptValue::Number(0.0)),
            ])?;
            return Ok(m);
        }
        "createLinearGradient" | "createRadialGradient" | "createConicGradient" => {
            let add_stop = ctx.noop_host_fn();
            let grad = ctx.alloc_plain_object(vec![(
                "addColorStop".to_string(),
                ScriptValue::Function(add_stop),
            )])?;
            return Ok(grad);
        }
        "createPattern" => {
            let set_tf = ctx.noop_host_fn();
            let pat = ctx.alloc_plain_object(vec![(
                "setTransform".to_string(),
                ScriptValue::Function(set_tf),
            )])?;
            return Ok(pat);
        }
        "getImageData" | "createImageData" => {
            let (w, h) = if method == "getImageData" {
                (
                    arg_f32(2, 1.0).abs().max(1.0) as u32,
                    arg_f32(3, 1.0).abs().max(1.0) as u32,
                )
            } else {
                (
                    arg_f32(0, 1.0).abs().max(1.0) as u32,
                    arg_f32(1, 1.0).abs().max(1.0) as u32,
                )
            };
            let clamped_w = w.min(ctx.limits().max_image_width);
            let clamped_h = h.min(ctx.limits().max_image_height);
            let data = ScriptValue::Array(JsArray::from(Vec::new()));
            let img = ctx.alloc_plain_object(vec![
                (
                    "width".to_string(),
                    ScriptValue::Number(f64::from(clamped_w)),
                ),
                (
                    "height".to_string(),
                    ScriptValue::Number(f64::from(clamped_h)),
                ),
                ("data".to_string(), data),
            ])?;
            return Ok(img);
        }
        "putImageData" => {
            ctx.mark_dom_mutated();
        }
        "isPointInPath" | "isPointInStroke" => {
            return Ok(ScriptValue::Bool(false));
        }
        _ => {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                format!("unknown Canvas2D method '{method}'"),
            ));
        }
    }
    Ok(ScriptValue::Undefined)
}

/// The `MediaQueryList` `matchMedia(query)` returns, evaluated against the viewport.
pub(crate) fn make_media_query_list(ctx: &ScriptContext, query: String) -> ScriptValue {
    let (width, height) = ctx.viewport_size();
    let matches =
        lumen_css::media_query_matches(&query, &lumen_css::MediaContext::new(width, height));
    ScriptValue::Object(
        vec![
            (
                TAG_KEY.to_string(),
                ScriptValue::String("media_query_list".into()),
            ),
            new_identity(),
            ("matches".to_string(), ScriptValue::Bool(matches)),
            ("media".to_string(), ScriptValue::String(query.into())),
            ("onchange".to_string(), ScriptValue::Null),
        ]
        .into(),
    )
}

pub(crate) fn parse_json_value(
    ctx: &mut ScriptContext,
    input: &str,
) -> Result<ScriptValue, LumenError> {
    let mut parser = JsonParser {
        src: input,
        bytes: input.as_bytes(),
        pos: 0,
    };
    let parsed = parser.parse_value(ctx, 0).and_then(|val| {
        parser.skip_ws();
        if parser.pos == parser.bytes.len() {
            Ok(val)
        } else {
            Err(parser.syntax_err("unexpected trailing tokens in JSON input"))
        }
    });
    // Syntax errors are recorded here, with the script code that called `JSON.parse`.
    parsed.map_err(|err| {
        if err.code == "JSON_SYNTAX_ERROR" {
            // Pages test whether a string is JSON by parsing it inside `try`.
            ctx.guarded_record(
                "JSON_SYNTAX_ERROR",
                "JSON_SYNTAX_IN_TRY",
                format!("{} {}", err.message, ctx.describe_origin()),
            )
        } else {
            err
        }
    })
}

struct JsonParser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n')
        {
            self.pos += 1;
        }
    }

    /// Says where parsing stopped, never what the input contains.
    fn syntax_err(&self, msg: &str) -> LumenError {
        LumenError::new(
            ErrorTier::Medium,
            Subsystem::Script,
            "JSON_SYNTAX_ERROR",
            format!("{msg} at byte {} of {}", self.pos, self.bytes.len()),
        )
    }

    fn parse_value(
        &mut self,
        ctx: &mut ScriptContext,
        depth: usize,
    ) -> Result<ScriptValue, LumenError> {
        self.skip_ws();
        let &first = self
            .bytes
            .get(self.pos)
            .ok_or_else(|| self.syntax_err("unexpected end of JSON input"))?;
        match first {
            b'{' => self.parse_object(ctx, depth),
            b'[' => self.parse_array(ctx, depth),
            b'"' => {
                let s = self.parse_string(ctx)?;
                Ok(ScriptValue::String(s.into()))
            }
            b't' if self.src[self.pos..].starts_with("true") => {
                self.pos += 4;
                Ok(ScriptValue::Bool(true))
            }
            b'f' if self.src[self.pos..].starts_with("false") => {
                self.pos += 5;
                Ok(ScriptValue::Bool(false))
            }
            b'n' if self.src[self.pos..].starts_with("null") => {
                self.pos += 4;
                Ok(ScriptValue::Null)
            }
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => Err(self.syntax_err("unexpected token in JSON input")),
        }
    }

    fn parse_object(
        &mut self,
        ctx: &mut ScriptContext,
        depth: usize,
    ) -> Result<ScriptValue, LumenError> {
        let next_depth = depth.saturating_add(1);
        if let Err(violation) = check_limit(
            LimitKind::JsonDepth,
            next_depth,
            ctx.limits().max_json_depth,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }
        self.pos += 1;
        self.skip_ws();
        let mut pairs = Vec::new();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            return ctx.store_charged_object(pairs);
        }

        loop {
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b'"') {
                return Err(self.syntax_err("expected string key in JSON object"));
            }
            let key = self.parse_string(ctx)?;
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b':') {
                return Err(self.syntax_err("expected ':' after JSON object key"));
            }
            self.pos += 1;
            let val = self.parse_value(ctx, next_depth)?;
            ctx.alloc_heap(key.len().saturating_add(24))?;
            if let Some((_, existing)) = pairs.iter_mut().find(|(k, _)| *k == key) {
                *existing = val;
            } else {
                pairs.push((key, val));
            }
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(&b',') => self.pos += 1,
                Some(&b'}') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err(self.syntax_err("expected ',' or '}' in JSON object")),
            }
        }
        ctx.store_charged_object(pairs)
    }

    fn parse_array(
        &mut self,
        ctx: &mut ScriptContext,
        depth: usize,
    ) -> Result<ScriptValue, LumenError> {
        let next_depth = depth.saturating_add(1);
        if let Err(violation) = check_limit(
            LimitKind::JsonDepth,
            next_depth,
            ctx.limits().max_json_depth,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }
        self.pos += 1;
        self.skip_ws();
        let mut items = Vec::new();
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos += 1;
            ctx.alloc_heap(24)?;
            return Ok(ScriptValue::Array(JsArray::from(items)));
        }

        loop {
            let val = self.parse_value(ctx, next_depth)?;
            ctx.alloc_heap(16)?;
            items.push(val);
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(&b',') => self.pos += 1,
                Some(&b']') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err(self.syntax_err("expected ',' or ']' in JSON array")),
            }
        }
        Ok(ScriptValue::Array(JsArray::from(items)))
    }

    fn parse_string(&mut self, ctx: &mut ScriptContext) -> Result<String, LumenError> {
        self.pos += 1;
        let mut out = String::new();
        let max_bytes = ctx.limits().max_string_bytes;

        while self.pos < self.bytes.len() {
            let Some(ch) = self.src[self.pos..].chars().next() else {
                break;
            };
            self.pos += ch.len_utf8();
            match ch {
                '"' => {
                    if let Err(violation) =
                        check_limit(LimitKind::StringBytes, out.len(), max_bytes)
                    {
                        return Err(record(
                            ErrorTier::Medium,
                            Subsystem::Script,
                            violation.kind.as_str(),
                            violation.to_string(),
                        ));
                    }
                    ctx.alloc_heap(out.len().saturating_add(16))?;
                    return Ok(out);
                }
                '\\' => {
                    let Some(esc) = self.src[self.pos..].chars().next() else {
                        return Err(self.syntax_err("unterminated JSON string escape"));
                    };
                    self.pos += esc.len_utf8();
                    let decoded = match esc {
                        '"' => '"',
                        '\\' => '\\',
                        '/' => '/',
                        'b' => '\u{0008}',
                        'f' => '\u{000c}',
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        'u' => {
                            let hex = self
                                .src
                                .get(self.pos..self.pos + 4)
                                .ok_or_else(|| self.syntax_err("short \\uXXXX escape in JSON"))?;
                            let code = u32::from_str_radix(hex, 16)
                                .map_err(|_| self.syntax_err("invalid \\uXXXX escape in JSON"))?;
                            self.pos += 4;
                            char::from_u32(code).unwrap_or('\u{FFFD}')
                        }
                        _ => return Err(self.syntax_err("invalid escape sequence in JSON string")),
                    };
                    out.push(decoded);
                }
                c if c.is_control() => {
                    return Err(self.syntax_err("unescaped control character in JSON string"));
                }
                c => out.push(c),
            }
            if out.len() > max_bytes {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    LimitKind::StringBytes.as_str(),
                    format!("JSON string exceeds max_string_bytes ({max_bytes})"),
                ));
            }
        }
        Err(self.syntax_err("unterminated JSON string"))
    }

    fn parse_number(&mut self) -> Result<ScriptValue, LumenError> {
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        while self.pos < self.bytes.len()
            && matches!(
                self.bytes[self.pos],
                b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'
            )
        {
            self.pos += 1;
        }
        let slice = &self.src[start..self.pos];
        let num = slice
            .parse::<f64>()
            .map_err(|_| self.syntax_err("invalid JSON number"))?;
        if !num.is_finite() {
            return Err(self.syntax_err("non-finite JSON number"));
        }
        Ok(ScriptValue::Number(num))
    }
}

pub(crate) fn push_json_escaped_str(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Properties of `window` that pages cannot replace. Everything else (`fetch`, `Promise`,
/// `localStorage`, ...) is an ordinary global they may wrap or polyfill.
pub(crate) fn is_protected_window_prop(prop: &str) -> bool {
    matches!(prop, "window" | "document" | "location" | "top")
}

fn check_string_bytes_limit(len: usize, max_string_bytes: usize) -> Result<(), LumenError> {
    if let Err(violation) = check_limit(LimitKind::StringBytes, len, max_string_bytes) {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            violation.kind.as_str(),
            violation.to_string(),
        ));
    }
    Ok(())
}

const fn hex_digit_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_plus(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_digit_val(bytes[i + 1]), hex_digit_val(bytes[i + 2]))
            {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
            out.push(b'%');
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn push_form_urlencoded(input: &str, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &b in input.as_bytes() {
        match b {
            b' ' => out.push('+'),
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                out.push(b as char);
            }
            _ => {
                out.push('%');
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0x0f) as usize] as char);
            }
        }
    }
}

pub(crate) fn serialize_query_entries(entries: &[(String, String)]) -> String {
    let mut out = String::new();
    for (idx, (k, v)) in entries.iter().enumerate() {
        if idx > 0 {
            out.push('&');
        }
        push_form_urlencoded(k, &mut out);
        out.push('=');
        push_form_urlencoded(v, &mut out);
    }
    out
}

pub(crate) fn parse_query_entries(
    raw: &str,
    max_url_bytes: usize,
    max_string_bytes: usize,
) -> Result<Vec<(String, String)>, LumenError> {
    check_url_bytes_limit(raw.len(), max_url_bytes)?;
    let query = raw.strip_prefix('?').unwrap_or(raw);
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let mut entries = Vec::new();
    for part in query.split('&') {
        if part.is_empty() {
            continue;
        }
        let (raw_k, raw_v) = match part.split_once('=') {
            Some((k, v)) => (k, v),
            None => (part, ""),
        };
        let k = percent_decode_plus(raw_k);
        let v = percent_decode_plus(raw_v);
        check_string_bytes_limit(k.len(), max_string_bytes)?;
        check_string_bytes_limit(v.len(), max_string_bytes)?;
        entries.push((k, v));
    }
    Ok(entries)
}

pub(crate) fn value_to_url_string(ctx: &ScriptContext, val: &ScriptValue) -> String {
    let mut cur = val.clone();
    for _ in 0..8 {
        if let Some((target, _)) = ctx.proxy_target_handler(&cur) {
            cur = target;
        } else {
            break;
        }
    }
    match &cur {
        ScriptValue::Object(pairs) => match host_object_tag(pairs) {
            Some("url") => {
                if let Some(id) = host_usize_field(pairs, "__lumen_url_id") {
                    if let Some(state) = ctx.url_state(id) {
                        return state.parsed.href.clone();
                    }
                }
            }
            Some("location") => return ctx.location_href().to_string(),
            Some("instance") => {
                if let Some(id) = host_usize_field(pairs, "__lumen_instance_id") {
                    if let Some(fields) = ctx.instance_fields(id) {
                        if let Some((_, ScriptValue::String(href))) =
                            fields.iter().find(|(k, _)| k == "href")
                        {
                            return href.clone().to_string();
                        }
                    }
                }
            }
            _ => {}
        },
        ScriptValue::ObjectRef(_) => {
            if let Some(props) = ctx.object_properties(&cur) {
                if let Some((_, ScriptValue::String(href))) =
                    props.iter().find(|(k, _)| k == "href")
                {
                    return href.clone().to_string();
                }
            }
        }
        _ => {}
    }
    cur.to_js_string()
}

pub(crate) fn can_parse_url(ctx: &ScriptContext, args: &[ScriptValue]) -> bool {
    let Some(first) = args.first() else {
        return false;
    };
    let raw = value_to_url_string(ctx, first);
    let base = args
        .get(1)
        .filter(|v| !matches!(v, ScriptValue::Undefined))
        .map(|v| value_to_url_string(ctx, v));
    crate::url_api::can_parse(&raw, base.as_deref(), ctx.limits().max_url_bytes)
}

pub(crate) fn construct_url(
    ctx: &mut ScriptContext,
    args: &[ScriptValue],
) -> Result<ScriptValue, LumenError> {
    // Pages test addresses with `try { new URL(text) } catch {}`: a caught failure is
    // theirs to handle.
    let invalid = |ctx: &ScriptContext, message: String| {
        ctx.guarded_record(
            "INVALID_URL",
            "INVALID_URL_IN_TRY",
            format!("{message} ({})", ctx.describe_origin()),
        )
    };
    let Some(first) = args.first() else {
        return Err(invalid(
            ctx,
            "URL constructor requires an input URL".to_owned(),
        ));
    };
    if matches!(first, ScriptValue::Undefined) {
        return Err(invalid(ctx, "URL input must not be undefined".to_owned()));
    }
    let raw_input = value_to_url_string(ctx, first);
    let base_str = args
        .get(1)
        .filter(|v| !matches!(v, ScriptValue::Undefined))
        .map(|v| value_to_url_string(ctx, v));
    // Without a base the input has to be absolute: relative URLs fail here, as in browsers.
    let parsed = crate::url_api::constructor_url(
        &raw_input,
        base_str.as_deref(),
        ctx.limits().max_url_bytes,
        |message| invalid(ctx, message),
    )?;
    let entries = parse_query_entries(
        &parsed.search(),
        ctx.limits().max_url_bytes,
        ctx.limits().max_string_bytes,
    )?;
    let url_id = ctx.alloc_url_state(parsed, entries)?;
    Ok(make_url_object(url_id))
}

pub(crate) fn construct_url_search_params(
    ctx: &mut ScriptContext,
    args: &[ScriptValue],
) -> Result<ScriptValue, LumenError> {
    let max_url = ctx.limits().max_url_bytes;
    let max_str = ctx.limits().max_string_bytes;
    let entries = match args.first() {
        None | Some(ScriptValue::Undefined | ScriptValue::Null) => Vec::new(),
        Some(ScriptValue::Array(items)) => {
            let items = items.snapshot();
            let mut parsed = Vec::with_capacity(items.len());
            let mut total_bytes = 0usize;
            for item in items {
                let ScriptValue::Array(pair) = item else {
                    return Err(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_TYPE_ERROR",
                        "URLSearchParams array initializer expects [key, value] pairs",
                    ));
                };
                let pair = pair.snapshot();
                if pair.len() != 2 {
                    return Err(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_TYPE_ERROR",
                        "URLSearchParams pair must contain exactly 2 elements",
                    ));
                }
                let k = pair[0].to_js_string();
                let v = pair[1].to_js_string();
                check_string_bytes_limit(k.len(), max_str)?;
                check_string_bytes_limit(v.len(), max_str)?;
                total_bytes = total_bytes
                    .saturating_add(k.len())
                    .saturating_add(v.len())
                    .saturating_add(2);
                check_url_bytes_limit(total_bytes, max_url)?;
                parsed.push((k, v));
            }
            parsed
        }
        Some(value @ (ScriptValue::Object(_) | ScriptValue::ObjectRef(_))) => {
            let pairs = ctx.object_properties(value).unwrap_or_default();
            if matches!(value, ScriptValue::Object(_))
                && host_object_tag(pairs) == Some("url_search_params")
            {
                if let Some(other_id) = host_usize_field(pairs, "__lumen_sp_id") {
                    ctx.search_params_entries(other_id)
                        .map(<[(String, String)]>::to_vec)
                        .unwrap_or_default()
                } else {
                    Vec::new()
                }
            } else {
                let mut parsed = Vec::new();
                let mut total_bytes = 0usize;
                for (k, v_val) in pairs {
                    if k.starts_with("__lumen_") {
                        continue;
                    }
                    let v = v_val.to_js_string();
                    check_string_bytes_limit(k.len(), max_str)?;
                    check_string_bytes_limit(v.len(), max_str)?;
                    total_bytes = total_bytes
                        .saturating_add(k.len())
                        .saturating_add(v.len())
                        .saturating_add(2);
                    check_url_bytes_limit(total_bytes, max_url)?;
                    parsed.push((k.clone(), v));
                }
                parsed
            }
        }
        Some(other) => {
            let s = other.to_js_string();
            parse_query_entries(&s, max_url, max_str)?
        }
    };
    let sp_id = ctx.alloc_search_params_state(entries)?;
    Ok(make_url_search_params_object(sp_id))
}

fn set_url_component(
    ctx: &mut ScriptContext,
    url_id: usize,
    name: &str,
    value: &str,
) -> Result<(), LumenError> {
    let Some(cur) = ctx.url_state(url_id) else {
        return Ok(());
    };
    let next = cur
        .parsed
        .with_component(name, value, ctx.limits().max_url_bytes)?;
    let sp_id = cur.search_params_id;
    ctx.alloc_heap(next.href.len().saturating_add(32))?;
    if name == "search" {
        let entries = parse_query_entries(
            &next.search(),
            ctx.limits().max_url_bytes,
            ctx.limits().max_string_bytes,
        )?;
        ctx.replace_search_params_entries(sp_id, entries);
    }
    ctx.update_url_parsed(url_id, next);
    Ok(())
}

fn set_url_href(ctx: &mut ScriptContext, url_id: usize, raw: &str) -> Result<(), LumenError> {
    let Some(cur) = ctx.url_state(url_id) else {
        return Ok(());
    };
    let sp_id = cur.search_params_id;
    let next = parse_absolute_url(raw, ctx.limits().max_url_bytes)?;
    let entries = parse_query_entries(
        &next.search(),
        ctx.limits().max_url_bytes,
        ctx.limits().max_string_bytes,
    )?;
    ctx.alloc_heap(next.href.len().saturating_add(32))?;
    ctx.update_url_parsed(url_id, next);
    ctx.replace_search_params_entries(sp_id, entries);
    Ok(())
}

/// Whether the `open` property of `node` reflects its attribute.
fn has_open_state(doc: &Document, node: NodeId) -> bool {
    doc.tag_name(node)
        .is_some_and(|tag| matches!(tag, "details" | "dialog"))
}

fn set_location_hash(ctx: &mut ScriptContext, raw: &str) -> Result<(), LumenError> {
    let cur = parse_location_or_fallback(ctx.location_href());
    let next = cur.with_component("hash", raw, ctx.limits().max_url_bytes)?;
    let fragment = next.href.split_once('#').map_or("", |(_, f)| f).to_owned();
    ctx.set_runtime_location_href(next.href);
    ctx.request_fragment_navigation(fragment);
    Ok(())
}

fn set_location_search(ctx: &mut ScriptContext, raw: &str) -> Result<(), LumenError> {
    let cur = parse_location_or_fallback(ctx.location_href());
    let next = cur.with_component("search", raw, ctx.limits().max_url_bytes)?;
    ctx.request_location_navigation(&next.href, false)
}

fn set_location_pathname(ctx: &mut ScriptContext, raw: &str) -> Result<(), LumenError> {
    let cur = parse_location_or_fallback(ctx.location_href());
    let next = cur.with_component("pathname", raw, ctx.limits().max_url_bytes)?;
    ctx.request_location_navigation(&next.href, false)
}

fn set_location_href_checked(
    ctx: &mut ScriptContext,
    raw: &str,
    replace: bool,
) -> Result<(), LumenError> {
    ctx.request_location_navigation(raw, replace)
}

fn call_url_search_params_method(
    ctx: &mut ScriptContext,
    sp_id: usize,
    method: &str,
    args: &[ScriptValue],
) -> Result<ScriptValue, LumenError> {
    match method {
        "get" => {
            let Some(key) = args.first().map(ScriptValue::to_js_string) else {
                return Ok(ScriptValue::Null);
            };
            let val = ctx
                .search_params_entries(sp_id)
                .and_then(|entries| entries.iter().find(|(k, _)| k == &key))
                .map(|(_, v)| v.clone());
            match val {
                Some(s) => {
                    ctx.alloc_heap(s.len())?;
                    Ok(ScriptValue::String(s.into()))
                }
                None => Ok(ScriptValue::Null),
            }
        }
        "getAll" => {
            let Some(key) = args.first().map(ScriptValue::to_js_string) else {
                return Ok(ScriptValue::Array(JsArray::from(Vec::new())));
            };
            let vals: Vec<ScriptValue> = ctx
                .search_params_entries(sp_id)
                .map(|entries| {
                    entries
                        .iter()
                        .filter(|(k, _)| k == &key)
                        .map(|(_, v)| ScriptValue::String(v.clone().into()))
                        .collect()
                })
                .unwrap_or_default();
            ctx.charge_array_bytes(&vals)?;
            Ok(ScriptValue::Array(JsArray::from(vals)))
        }
        "has" => {
            let Some(key) = args.first().map(ScriptValue::to_js_string) else {
                return Ok(ScriptValue::Bool(false));
            };
            let val_filter = args
                .get(1)
                .filter(|v| !matches!(v, ScriptValue::Undefined))
                .map(ScriptValue::to_js_string);
            let found = ctx.search_params_entries(sp_id).is_some_and(|entries| {
                entries
                    .iter()
                    .any(|(k, v)| k == &key && val_filter.as_ref().is_none_or(|vf| v == vf))
            });
            Ok(ScriptValue::Bool(found))
        }
        "set" => {
            if args.len() < 2 {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    "URLSearchParams.set expects (name, value)",
                ));
            }
            let key = args[0].to_js_string();
            let val = args[1].to_js_string();
            check_string_bytes_limit(key.len(), ctx.limits().max_string_bytes)?;
            check_string_bytes_limit(val.len(), ctx.limits().max_string_bytes)?;
            ctx.alloc_heap(key.len().saturating_add(val.len()).saturating_add(16))?;
            ctx.mutate_search_params(sp_id, |entries| {
                if let Some(first_idx) = entries.iter().position(|(k, _)| k == &key) {
                    entries[first_idx].1 = val;
                    let mut idx = 0usize;
                    entries.retain(|(k, _)| {
                        let keep = idx == first_idx || k != &key;
                        idx += 1;
                        keep
                    });
                } else {
                    entries.push((key, val));
                }
            })?;
            Ok(ScriptValue::Undefined)
        }
        "append" => {
            if args.len() < 2 {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    "URLSearchParams.append expects (name, value)",
                ));
            }
            let key = args[0].to_js_string();
            let val = args[1].to_js_string();
            check_string_bytes_limit(key.len(), ctx.limits().max_string_bytes)?;
            check_string_bytes_limit(val.len(), ctx.limits().max_string_bytes)?;
            ctx.alloc_heap(key.len().saturating_add(val.len()).saturating_add(16))?;
            ctx.mutate_search_params(sp_id, |entries| {
                entries.push((key, val));
            })?;
            Ok(ScriptValue::Undefined)
        }
        "delete" => {
            if let Some(key) = args.first().map(ScriptValue::to_js_string) {
                let val_filter = args
                    .get(1)
                    .filter(|v| !matches!(v, ScriptValue::Undefined))
                    .map(ScriptValue::to_js_string);
                ctx.mutate_search_params(sp_id, |entries| {
                    entries.retain(|(k, v)| {
                        !(k == &key && val_filter.as_ref().is_none_or(|vf| v == vf))
                    });
                })?;
            }
            Ok(ScriptValue::Undefined)
        }
        "toString" => {
            let serialized = ctx
                .search_params_entries(sp_id)
                .map(serialize_query_entries)
                .unwrap_or_default();
            check_string_bytes_limit(serialized.len(), ctx.limits().max_string_bytes)?;
            ctx.alloc_heap(serialized.len())?;
            Ok(ScriptValue::String(serialized.into()))
        }
        "keys" => {
            let items: Vec<ScriptValue> = ctx
                .search_params_entries(sp_id)
                .map(|entries| {
                    entries
                        .iter()
                        .map(|(k, _)| ScriptValue::String(k.clone().into()))
                        .collect()
                })
                .unwrap_or_default();
            Ok(ctx.iterator_over(items, "array_iterator"))
        }
        "values" => {
            let items: Vec<ScriptValue> = ctx
                .search_params_entries(sp_id)
                .map(|entries| {
                    entries
                        .iter()
                        .map(|(_, v)| ScriptValue::String(v.clone().into()))
                        .collect()
                })
                .unwrap_or_default();
            Ok(ctx.iterator_over(items, "array_iterator"))
        }
        "entries" | "@@iterator" => {
            let items: Vec<ScriptValue> = ctx
                .search_params_entries(sp_id)
                .map(|entries| {
                    entries
                        .iter()
                        .map(|(k, v)| {
                            ScriptValue::Array(crate::array::JsArray::from(vec![
                                ScriptValue::String(k.clone().into()),
                                ScriptValue::String(v.clone().into()),
                            ]))
                        })
                        .collect()
                })
                .unwrap_or_default();
            Ok(ctx.iterator_over(items, "array_iterator"))
        }
        "sort" => {
            ctx.mutate_search_params(sp_id, |entries| {
                entries.sort_by(|(a, _), (b, _)| a.cmp(b));
            })?;
            Ok(ScriptValue::Undefined)
        }
        _ => Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_TYPE_ERROR",
            format!("unknown URLSearchParams method '{method}'"),
        )),
    }
}

fn resolve_history_url(
    ctx: &ScriptContext,
    url_arg: Option<&ScriptValue>,
) -> Result<String, LumenError> {
    let Some(val) = url_arg else {
        return Ok(ctx.location_href().to_string());
    };
    if matches!(val, ScriptValue::Undefined | ScriptValue::Null) {
        return Ok(ctx.location_href().to_string());
    }
    let raw = value_to_url_string(ctx, val);
    check_url_bytes_limit(raw.len(), ctx.limits().max_url_bytes)?;
    if raw.trim_matches(' ').is_empty() {
        return Ok(ctx.location_href().to_string());
    }
    let resolved = resolve_url(&raw, None, ctx.location_href(), ctx.limits().max_url_bytes)?;
    if resolved.origin != ctx.origin() {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "HISTORY_ORIGIN_DENIED",
            format!(
                "history URL origin '{}' does not match active origin '{}'",
                resolved.origin,
                ctx.origin()
            ),
        ));
    }
    Ok(resolved.href)
}

pub(crate) fn call_history_method(
    ctx: &mut ScriptContext,
    method: &str,
    args: &[ScriptValue],
) -> Result<ScriptValue, LumenError> {
    match method {
        "pushState" => {
            let state = match args.first() {
                None | Some(ScriptValue::Undefined) => ScriptValue::Null,
                Some(value) => ctx.snapshot_history_state(value)?,
            };
            let next_url = resolve_history_url(ctx, args.get(2))?;
            ctx.push_history_state(state, next_url)?;
            Ok(ScriptValue::Undefined)
        }
        "replaceState" => {
            let state = match args.first() {
                None | Some(ScriptValue::Undefined) => ScriptValue::Null,
                Some(value) => ctx.snapshot_history_state(value)?,
            };
            let next_url = resolve_history_url(ctx, args.get(2))?;
            ctx.replace_history_state(state, next_url)?;
            Ok(ScriptValue::Undefined)
        }
        "back" => {
            ctx.go_history(-1);
            Ok(ScriptValue::Undefined)
        }
        "forward" => {
            ctx.go_history(1);
            Ok(ScriptValue::Undefined)
        }
        "go" => {
            let raw = args.first().map_or(0.0, ScriptValue::to_number);
            let delta = if raw.is_finite() {
                raw.trunc().clamp(isize::MIN as f64, isize::MAX as f64) as isize
            } else {
                0
            };
            ctx.go_history(delta);
            Ok(ScriptValue::Undefined)
        }
        _ => Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_TYPE_ERROR",
            format!("unknown history method '{method}'"),
        )),
    }
}

pub(crate) fn construct_mutation_observer(
    ctx: &mut ScriptContext,
    args: &[ScriptValue],
) -> Result<ScriptValue, LumenError> {
    let Some(&ScriptValue::Function(fn_id)) = args.first() else {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_TYPE_ERROR",
            "MutationObserver constructor expects a callback function",
        ));
    };
    let obs_id = ctx.alloc_mutation_observer(fn_id)?;
    Ok(make_mutation_observer_object(obs_id))
}

fn opt_bool(pairs: &[(String, ScriptValue)], key: &str) -> bool {
    pairs
        .iter()
        .find(|(k, _)| k == key)
        .is_some_and(|(_, v)| v.is_truthy())
}

fn call_mutation_observer_method(
    ctx: &mut ScriptContext,
    doc: &Document,
    obs_id: usize,
    method: &str,
    args: &[ScriptValue],
) -> Result<ScriptValue, LumenError> {
    match method {
        "observe" => {
            let target = match args.first() {
                Some(ScriptValue::Element(id)) => *id,
                Some(val @ (ScriptValue::Object(_) | ScriptValue::ObjectRef(_))) => {
                    let resolved = ctx.object_properties(val).and_then(|pairs| {
                        if host_object_tag(pairs) == Some("document") {
                            Some(doc.root())
                        } else {
                            pairs.iter().find_map(|(k, v)| {
                                if k == "__lib_holder" {
                                    if let ScriptValue::Element(id) = v {
                                        return Some(*id);
                                    }
                                }
                                None
                            })
                        }
                    });
                    match resolved {
                        Some(id) => id,
                        None => {
                            return Err(record(
                                ErrorTier::Medium,
                                Subsystem::Script,
                                "SCRIPT_TYPE_ERROR",
                                "MutationObserver.observe expects a DOM node target",
                            ));
                        }
                    }
                }
                _ => {
                    return Err(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_TYPE_ERROR",
                        "MutationObserver.observe expects a DOM node target",
                    ));
                }
            };
            let opts_pairs = args
                .get(1)
                .and_then(|value| ctx.object_properties(value))
                .unwrap_or_default();
            let attribute_old_value = opt_bool(opts_pairs, "attributeOldValue");
            let attribute_filter = opts_pairs
                .iter()
                .find(|(k, _)| k == "attributeFilter")
                .and_then(|(_, v)| match v {
                    ScriptValue::Array(arr) => Some(
                        arr.items()
                            .iter()
                            .map(ScriptValue::to_js_string)
                            .collect::<Vec<_>>(),
                    ),
                    _ => None,
                });
            let attributes_explicit = opts_pairs.iter().any(|(k, _)| k == "attributes");
            let mut options = MutationObserverOptions {
                child_list: opt_bool(opts_pairs, "childList"),
                attributes: if attributes_explicit {
                    opt_bool(opts_pairs, "attributes")
                } else {
                    attribute_old_value || attribute_filter.is_some()
                },
                character_data: opt_bool(opts_pairs, "characterData"),
                subtree: opt_bool(opts_pairs, "subtree"),
                attribute_old_value,
                attribute_filter,
            };
            if !options.child_list && !options.attributes && !options.character_data {
                options.child_list = true;
                options.attributes = true;
            }
            ctx.observe_mutation_target(obs_id, target, options)?;
            Ok(ScriptValue::Undefined)
        }
        "disconnect" => {
            ctx.disconnect_mutation_observer(obs_id);
            Ok(ScriptValue::Undefined)
        }
        "takeRecords" => {
            let records = ctx.take_mutation_records(obs_id);
            let vals: Vec<ScriptValue> = records
                .into_iter()
                .map(build_mutation_record_object)
                .collect();
            ctx.charge_array_bytes(&vals)?;
            Ok(ScriptValue::Array(JsArray::from(vals)))
        }
        _ => Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_TYPE_ERROR",
            format!("unknown MutationObserver method '{method}'"),
        )),
    }
}

/// Converts a queued mutation record into the JS `MutationRecord` object shape.
pub(crate) fn build_mutation_record_object(rec: QueuedMutationRecord) -> ScriptValue {
    let (kind_str, attr_name, old_val, added, removed) = match rec.kind {
        MutationKind::ChildList {
            added_nodes,
            removed_nodes,
        } => (
            "childList",
            ScriptValue::Null,
            ScriptValue::Null,
            added_nodes.into_iter().map(ScriptValue::Element).collect(),
            removed_nodes
                .into_iter()
                .map(ScriptValue::Element)
                .collect(),
        ),
        MutationKind::Attributes {
            attribute_name,
            old_value,
        } => (
            "attributes",
            ScriptValue::String(attribute_name.into()),
            old_value.map_or(ScriptValue::Null, |v| ScriptValue::String(v.into())),
            Vec::new(),
            Vec::new(),
        ),
        MutationKind::CharacterData => (
            "characterData",
            ScriptValue::Null,
            ScriptValue::Null,
            Vec::new(),
            Vec::new(),
        ),
    };
    ScriptValue::Object(
        vec![
            (
                "type".to_string(),
                ScriptValue::String(kind_str.to_string().into()),
            ),
            ("target".to_string(), ScriptValue::Element(rec.target)),
            ("attributeName".to_string(), attr_name),
            ("oldValue".to_string(), old_val),
            (
                "addedNodes".to_string(),
                ScriptValue::Array(JsArray::from(added)),
            ),
            (
                "removedNodes".to_string(),
                ScriptValue::Array(JsArray::from(removed)),
            ),
        ]
        .into(),
    )
}

pub(crate) fn construct_event(
    ctx: &mut ScriptContext,
    args: &[ScriptValue],
    is_custom: bool,
) -> Result<ScriptValue, LumenError> {
    let Some(first) = args.first() else {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_TYPE_ERROR",
            if is_custom {
                "CustomEvent constructor requires a type argument"
            } else {
                "Event constructor requires a type argument"
            },
        ));
    };
    // Per WebIDL `DOMString`, an explicit `undefined` argument coerces to `"undefined"`;
    // only a missing argument (0 args, handled above) throws TypeError.
    let event_type = first.to_js_string();
    check_string_bytes_limit(event_type.len(), ctx.limits().max_string_bytes)?;
    let opts_pairs = args
        .get(1)
        .and_then(|value| ctx.object_properties(value))
        .unwrap_or_default();
    let bubbles = opt_bool(opts_pairs, "bubbles");
    let cancelable = opt_bool(opts_pairs, "cancelable");
    let detail = if is_custom {
        Some(
            opts_pairs
                .iter()
                .find(|(k, _)| k == "detail")
                .map_or(ScriptValue::Null, |(_, v)| v.clone()),
        )
    } else {
        None
    };
    let event_id = ctx.alloc_script_event(event_type, bubbles, cancelable, detail)?;
    Ok(make_script_event_object(event_id))
}

pub(crate) fn construct_abort_controller(
    ctx: &mut ScriptContext,
) -> Result<ScriptValue, LumenError> {
    let signal_id = ctx.alloc_abort_signal()?;
    Ok(make_abort_controller_object(signal_id))
}

fn is_void_html_tag(tag: &str) -> bool {
    matches!(
        tag.to_ascii_lowercase().as_str(),
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn push_html_escaped_text(input: &str, out: &mut String) {
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

fn push_html_escaped_attr(input: &str, out: &mut String) {
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

pub(crate) fn outer_html(
    ctx: &ScriptContext,
    doc: &Document,
    node: NodeId,
) -> Result<ScriptValue, LumenError> {
    let html = serialize_html(
        doc,
        node,
        true,
        &ctx.template_contents,
        ctx.limits().inner_html_limit(),
    )?;
    Ok(ScriptValue::String(html.into()))
}

/// Check the actual expanded length only when the worst case would not fit.
fn check_escaped_length(
    text: &str,
    attribute: bool,
    used: usize,
    limit: usize,
) -> Result<(), LumenError> {
    if text.len() <= limit.saturating_sub(used) / 6 {
        return Ok(());
    }
    let size = text.bytes().fold(used, |count, b| {
        count.saturating_add(match b {
            b'&' => 5,
            b'<' | b'>' => 4,
            b'"' if attribute => 6,
            _ => 1,
        })
    });
    check_string_bytes_limit(size, limit)
}

/// Serialize a subtree or just its children without invoking any script-visible
/// DOM methods. A template's children come from its content fragment.
fn serialize_html(
    doc: &Document,
    node_id: NodeId,
    include_root: bool,
    template_contents: &std::collections::HashMap<NodeId, NodeId>,
    max_string_bytes: usize,
) -> Result<String, LumenError> {
    enum Frame {
        Node(NodeId),
        CloseTag(NodeId),
    }

    let mut out = String::new();
    let mut stack = if include_root {
        vec![Frame::Node(node_id)]
    } else {
        let source = template_contents.get(&node_id).copied().unwrap_or(node_id);
        direct_child_nodes(doc, source)
            .into_iter()
            .rev()
            .map(Frame::Node)
            .collect()
    };
    // Template content links are separate from the DOM parent chain. Even a
    // malformed cycle must not enqueue more nodes than the arena contains.
    let mut remaining = doc.node_count();

    while let Some(frame) = stack.pop() {
        match frame {
            Frame::CloseTag(id) => {
                let tag = doc.tag_name(id).unwrap_or_default();
                check_string_bytes_limit(
                    out.len().saturating_add(tag.len()).saturating_add(3),
                    max_string_bytes,
                )?;
                out.push_str("</");
                out.push_str(tag);
                out.push('>');
            }
            Frame::Node(id) => {
                let Some(rest) = remaining.checked_sub(1) else {
                    return Err(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "DOM_CYCLE",
                        "cyclic template content during HTML serialization",
                    ));
                };
                remaining = rest;
                let Some(node) = doc.node(id) else {
                    continue;
                };
                match &node.kind {
                    NodeKind::Text(text) => {
                        let raw = node.parent.and_then(|parent| doc.tag_name(parent));
                        if matches!(
                            raw,
                            Some(
                                "script"
                                    | "style"
                                    | "xmp"
                                    | "iframe"
                                    | "noembed"
                                    | "noframes"
                                    | "noscript"
                            )
                        ) {
                            check_string_bytes_limit(
                                out.len().saturating_add(text.len()),
                                max_string_bytes,
                            )?;
                            out.push_str(text);
                        } else {
                            check_escaped_length(text, false, out.len(), max_string_bytes)?;
                            push_html_escaped_text(text, &mut out);
                        }
                    }
                    NodeKind::Comment(comment) => {
                        check_string_bytes_limit(
                            out.len().saturating_add(comment.len()).saturating_add(7),
                            max_string_bytes,
                        )?;
                        out.push_str("<!--");
                        out.push_str(comment);
                        out.push_str("-->");
                    }
                    NodeKind::Element(el) => {
                        let tag = doc.tag_name(id).unwrap_or("");
                        check_string_bytes_limit(
                            out.len().saturating_add(tag.len()).saturating_add(2),
                            max_string_bytes,
                        )?;
                        out.push('<');
                        out.push_str(tag);
                        for attr in &el.attributes {
                            let name = doc.resolve_atom(attr.name);
                            let used = out.len().saturating_add(name.len()).saturating_add(5);
                            check_string_bytes_limit(used, max_string_bytes)?;
                            check_escaped_length(&attr.value, true, used, max_string_bytes)?;
                            out.push(' ');
                            out.push_str(name);
                            out.push_str("=\"");
                            push_html_escaped_attr(&attr.value, &mut out);
                            out.push('"');
                        }
                        out.push('>');
                        if !is_void_html_tag(tag) {
                            stack.push(Frame::CloseTag(id));
                            let source = template_contents.get(&id).copied().unwrap_or(id);
                            let children = direct_child_nodes(doc, source);
                            if children.len() > remaining
                                || stack.len().saturating_add(children.len()) > doc.node_count()
                            {
                                return Err(record(
                                    ErrorTier::Medium,
                                    Subsystem::Script,
                                    "DOM_CYCLE",
                                    "cyclic template content during HTML serialization",
                                ));
                            }
                            for child_id in children.into_iter().rev() {
                                stack.push(Frame::Node(child_id));
                            }
                        }
                    }
                    NodeKind::Document => {
                        let children = direct_child_nodes(doc, id);
                        for child_id in children.into_iter().rev() {
                            stack.push(Frame::Node(child_id));
                        }
                    }
                }
            }
        }
        check_string_bytes_limit(out.len(), max_string_bytes)?;
    }

    Ok(out)
}

/// `document.write(html)` while the document's scripts run: the markup goes right after the
/// running `<script>` (or at the end of `<body>`). Scripts written this way are recreated as
/// new elements, so they run as inserted scripts once the writing script returns; the rest of
/// the markup is inserted as `innerHTML` would parse it.
fn document_write(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    html: &str,
) -> Result<(), LumenError> {
    if html.trim().is_empty() {
        return Ok(());
    }
    let (parent, before) = match ctx.current_script_element() {
        Some(script) => match doc.node(script) {
            Some(node) if node.parent.is_some() => (node.parent, node.next_sibling),
            _ => (None, None),
        },
        None => (None, None),
    };
    let Some(parent) =
        parent.or_else(|| doc.first_document_element(lumen_dom::DocumentElement::Body))
    else {
        return Ok(());
    };
    let wrapped = format!("<!DOCTYPE html><html><body>{html}</body></html>");
    let parsed = lumen_html::parse_html_with_scripting(&wrapped, ctx.limits(), true)?;
    let frag_doc = &parsed.document;
    let mut added = Vec::new();
    // The markup without its scripts, parsed as `innerHTML` does.
    let holder = doc.create_element("div", &[])?;
    parse_element_inner_html(ctx, doc, holder, html, true)?;
    for node in doc.children(holder) {
        doc.insert_before(parent, node, before)?;
        added.push(node);
    }
    for written in frag_doc.elements_by_tag_name("script") {
        let attrs = element_attributes(frag_doc, written);
        let attr_refs: Vec<(&str, &str)> = attrs
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let script = doc.create_element("script", &attr_refs)?;
        let code = frag_doc.text_content(written);
        if !code.is_empty() {
            let text = doc.create_text(&code)?;
            doc.insert_before(script, text, None)?;
        }
        doc.insert_before(parent, script, before)?;
        added.push(script);
    }
    if !added.is_empty() {
        ctx.mark_dom_mutated();
        ctx.record_mutation(
            doc,
            parent,
            MutationKind::ChildList {
                added_nodes: added,
                removed_nodes: Vec::new(),
            },
        )?;
    }
    Ok(())
}

fn set_element_inner_html(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    node_id: NodeId,
    frag: &str,
) -> Result<(), LumenError> {
    parse_element_inner_html(ctx, doc, node_id, frag, false)
}

/// Replaces the children of `node_id` with the parsed `frag`. `<script>` elements are kept
/// and marked as already started, so they never run; with `drop_scripts` the ones outside a
/// `<template>` are left out, for `document.write`, which makes its own.
fn parse_element_inner_html(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    node_id: NodeId,
    frag: &str,
    drop_scripts: bool,
) -> Result<(), LumenError> {
    if let Err(violation) = check_limit(
        LimitKind::StringBytes,
        frag.len(),
        ctx.limits().inner_html_limit(),
    ) {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            violation.kind.as_str(),
            format!("setting innerHTML: {violation}"),
        ));
    }
    let is_element = matches!(
        doc.node(node_id).map(|n| &n.kind),
        Some(NodeKind::Element(_))
    );
    if !is_element {
        return Ok(());
    }

    let removed_nodes = direct_child_nodes(doc, node_id);
    for &cid in &removed_nodes {
        doc.remove_child(node_id, cid)?;
    }

    let mut added_nodes = Vec::new();
    if !frag.is_empty() {
        let is_html_context = doc
            .tag_name(node_id)
            .is_some_and(|tag| tag.eq_ignore_ascii_case("html"));
        let wrapped = if is_html_context {
            format!("<!DOCTYPE html><html>{frag}</html>")
        } else {
            format!("<!DOCTYPE html><html><body>{frag}</body></html>")
        };
        // Template contents belong to an inert document, where scripting is off.
        let scripting = !ctx.in_template_content(doc, node_id);
        let parsed = lumen_html::parse_html_with_scripting(&wrapped, ctx.limits(), scripting)?;
        let frag_doc = &parsed.document;
        let target_element = if is_html_context {
            lumen_dom::DocumentElement::Html
        } else {
            lumen_dom::DocumentElement::Body
        };
        let container = frag_doc
            .first_document_element(target_element)
            .unwrap_or_else(|| frag_doc.root());

        // Iteratively clone parsed fragment children. As in HTML fragment parsing, <script>
        // elements stay in the tree marked as already started: they never run, even when
        // moved into the document later.
        let target_in_template = ctx.template_content_roots.contains(&node_id);
        let mut stack: Vec<(NodeId, NodeId, bool, bool)> = direct_child_nodes(frag_doc, container)
            .into_iter()
            .rev()
            .map(|cid| (cid, node_id, true, target_in_template))
            .collect();

        while let Some((src_id, dst_parent, is_top_level, in_template)) = stack.pop() {
            let Some(src_node) = frag_doc.node(src_id) else {
                continue;
            };
            let new_id = match &src_node.kind {
                NodeKind::Element(el) => {
                    let tag = frag_doc.tag_name(src_id).unwrap_or("");
                    let is_script = tag.eq_ignore_ascii_case("script");
                    if is_script && drop_scripts && !in_template {
                        continue;
                    }
                    let attrs: Vec<(&str, &str)> = el
                        .attributes
                        .iter()
                        .map(|attr| (frag_doc.resolve_atom(attr.name), attr.value.as_str()))
                        .collect();
                    let created = doc.create_element(tag, &attrs)?;
                    if is_script {
                        ctx.mark_scripts_started([created]);
                    }
                    doc.append_child(dst_parent, created)?;
                    // A nested `<template>` keeps its children in its own content fragment,
                    // as the HTML parser does, not as child nodes.
                    let is_nested_template = tag.eq_ignore_ascii_case("template");
                    let children_parent = if is_nested_template {
                        template_content(ctx, doc, created)?
                    } else {
                        created
                    };
                    let child_in_template = in_template || is_nested_template;
                    let children = direct_child_nodes(frag_doc, src_id);
                    for child_id in children.into_iter().rev() {
                        stack.push((child_id, children_parent, false, child_in_template));
                    }
                    created
                }
                NodeKind::Text(text) => {
                    let created = doc.create_text(text)?;
                    doc.append_child(dst_parent, created)?;
                    created
                }
                NodeKind::Comment(comment) => {
                    let created = doc.create_comment(comment)?;
                    doc.append_child(dst_parent, created)?;
                    created
                }
                NodeKind::Document => continue,
            };
            if is_top_level {
                added_nodes.push(new_id);
            }
        }
    }

    ctx.mark_dom_mutated();
    if !added_nodes.is_empty() || !removed_nodes.is_empty() {
        ctx.record_mutation(
            doc,
            node_id,
            MutationKind::ChildList {
                added_nodes,
                removed_nodes,
            },
        )?;
    }
    Ok(())
}

fn make_zero_dom_rect() -> ScriptValue {
    ScriptValue::Object(
        vec![
            new_identity(),
            ("x".to_string(), ScriptValue::Number(0.0)),
            ("y".to_string(), ScriptValue::Number(0.0)),
            ("width".to_string(), ScriptValue::Number(0.0)),
            ("height".to_string(), ScriptValue::Number(0.0)),
            ("top".to_string(), ScriptValue::Number(0.0)),
            ("left".to_string(), ScriptValue::Number(0.0)),
            ("right".to_string(), ScriptValue::Number(0.0)),
            ("bottom".to_string(), ScriptValue::Number(0.0)),
        ]
        .into(),
    )
}

pub(crate) fn make_selection_object() -> ScriptValue {
    ScriptValue::Object(
        vec![
            (TAG_KEY.to_string(), ScriptValue::String("selection".into())),
            ("anchorNode".to_string(), ScriptValue::Null),
            ("focusNode".to_string(), ScriptValue::Null),
            ("anchorOffset".to_string(), ScriptValue::Number(0.0)),
            ("focusOffset".to_string(), ScriptValue::Number(0.0)),
            ("isCollapsed".to_string(), ScriptValue::Bool(true)),
            ("rangeCount".to_string(), ScriptValue::Number(0.0)),
            ("type".to_string(), ScriptValue::String("None".into())),
        ]
        .into(),
    )
}

fn make_range_object(root: NodeId) -> ScriptValue {
    ScriptValue::Object(
        vec![
            (TAG_KEY.to_string(), ScriptValue::String("range".into())),
            new_identity(),
            ("collapsed".to_string(), ScriptValue::Bool(true)),
            ("startContainer".to_string(), ScriptValue::Element(root)),
            ("startOffset".to_string(), ScriptValue::Number(0.0)),
            ("endContainer".to_string(), ScriptValue::Element(root)),
            ("endOffset".to_string(), ScriptValue::Number(0.0)),
            (
                "commonAncestorContainer".to_string(),
                ScriptValue::Element(root),
            ),
        ]
        .into(),
    )
}
