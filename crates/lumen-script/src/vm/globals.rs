//! Global functions and the host objects scripts find on `window`.

use super::*;

pub(super) fn call_global_builtin(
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
                .map_or_else(String::new, |value| ctx.coerce_string(value));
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
        "serviceWorker.register" => {
            let error = ScriptValue::Object(vec![
                (
                    "name".to_string(),
                    ScriptValue::String("NotSupportedError".to_string()),
                ),
                (
                    "message".to_string(),
                    ScriptValue::String("Service workers are not supported".to_string()),
                ),
            ]);
            let pid = ctx.alloc_promise(PromiseStatus::Rejected(error))?;
            Ok(Some(make_arena_promise_object(pid)))
        }
        "serviceWorker.getRegistration" => {
            let pid = ctx.alloc_promise(PromiseStatus::Fulfilled(ScriptValue::Undefined))?;
            Ok(Some(make_arena_promise_object(pid)))
        }
        "serviceWorker.getRegistrations" => {
            let empty = ScriptValue::Array(JsArray::from(Vec::new()));
            let pid = ctx.alloc_promise(PromiseStatus::Fulfilled(empty))?;
            Ok(Some(make_arena_promise_object(pid)))
        }
        "serviceWorker.noop" => Ok(Some(ScriptValue::Undefined)),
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

pub(super) fn current_epoch_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

pub(super) fn make_date_object(ms: f64) -> ScriptValue {
    ScriptValue::Object(vec![
        (
            "__lumen_kind".to_string(),
            ScriptValue::String("date".to_string()),
        ),
        ("__lumen_epoch_ms".to_string(), ScriptValue::Number(ms)),
    ])
}

pub(super) fn make_regexp_object(pattern: String, flags: String) -> ScriptValue {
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

pub(super) fn extract_regexp_parts(pairs: &[(String, ScriptValue)]) -> (String, String) {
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
pub(super) fn dispatches_at_document_root(pairs: &[(String, ScriptValue)]) -> bool {
    match host_object_tag(pairs) {
        Some("window") => true,
        Some("document") => !crate::dom_api::is_inert_document(pairs),
        _ => false,
    }
}

pub(super) fn make_fn_prototype_object(fn_id: usize) -> ScriptValue {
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

pub(super) fn make_custom_elements_object(
    register: &mut impl FnMut(HostBuiltin) -> usize,
) -> ScriptValue {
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

pub(super) fn make_performance_object() -> ScriptValue {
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

pub(super) fn make_navigator_object() -> ScriptValue {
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

/// The script exception a Lumen error becomes inside `try`, or `None` when it must stop the
/// script: resource limits and internal failures are never catchable. The error has already
/// been written to the log when it was raised.
/// `CSS.supports(property, value)` or `CSS.supports("(property: value)")`: whether Lumen's
/// style engine knows the property. Values are not checked.
pub(super) fn css_supports(args: &[ScriptValue]) -> bool {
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

/// The node type and document position constants of `Node`, found on the constructor and on
/// every node (`Node.ELEMENT_NODE`, `node.DOCUMENT_FRAGMENT_NODE`).
pub(super) fn node_type_constants() -> ObjectProperties {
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
pub(super) fn make_node_filter_object() -> ScriptValue {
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

/// Turns malformed JSON into a catchable `SyntaxError`; other failures stay engine errors.
/// Most custom element definitions one page may register. Large applications
/// register well over a thousand; each definition is also charged to the heap.
pub(super) const MAX_CUSTOM_ELEMENT_DEFINITIONS: usize = 16_384;
