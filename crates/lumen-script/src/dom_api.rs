#![forbid(unsafe_code)]

//! Safe arena DOM and CSS selector bindings exposed to `lumen-script`.

use lumen_css::parse_selector_list;
use lumen_dom::{Document, NodeId, NodeKind};
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::ResourceLimits;

use crate::vm::{EventRuntimeState, ScriptContext, ScriptValue};

const TAG_KEY: &str = "__lumen_kind";

pub(crate) fn make_document_object() -> ScriptValue {
    ScriptValue::Object(vec![(
        TAG_KEY.to_string(),
        ScriptValue::String("document".to_string()),
    )])
}

pub(crate) fn make_console_object() -> ScriptValue {
    ScriptValue::Object(vec![(
        TAG_KEY.to_string(),
        ScriptValue::String("console".to_string()),
    )])
}

pub(crate) fn make_math_object() -> ScriptValue {
    ScriptValue::Object(vec![(
        TAG_KEY.to_string(),
        ScriptValue::String("math".to_string()),
    )])
}

pub(crate) fn make_classlist_object(node_id: NodeId) -> ScriptValue {
    ScriptValue::Object(vec![
        (
            TAG_KEY.to_string(),
            ScriptValue::String("classList".to_string()),
        ),
        ("__lumen_node".to_string(), ScriptValue::Element(node_id)),
    ])
}

pub(crate) fn make_style_object(node_id: NodeId) -> ScriptValue {
    ScriptValue::Object(vec![
        (
            TAG_KEY.to_string(),
            ScriptValue::String("style".to_string()),
        ),
        ("__lumen_node".to_string(), ScriptValue::Element(node_id)),
    ])
}

pub(crate) fn make_event_object(
    event_id: usize,
    event_type: &str,
    target: NodeId,
    current_target: NodeId,
    key: Option<&str>,
    value: Option<&str>,
) -> ScriptValue {
    ScriptValue::Object(vec![
        (
            TAG_KEY.to_string(),
            ScriptValue::String("event".to_string()),
        ),
        (
            "__lumen_event_id".to_string(),
            ScriptValue::Number(event_id as f64),
        ),
        (
            "type".to_string(),
            ScriptValue::String(event_type.to_string()),
        ),
        ("target".to_string(), ScriptValue::Element(target)),
        (
            "currentTarget".to_string(),
            ScriptValue::Element(current_target),
        ),
        (
            "key".to_string(),
            key.map_or(ScriptValue::Undefined, |k| {
                ScriptValue::String(k.to_string())
            }),
        ),
        (
            "value".to_string(),
            value.map_or(ScriptValue::Undefined, |v| {
                ScriptValue::String(v.to_string())
            }),
        ),
    ])
}

pub(crate) fn host_object_tag(pairs: &[(String, ScriptValue)]) -> Option<&str> {
    pairs
        .iter()
        .find(|(k, _)| k == TAG_KEY)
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

pub(crate) fn get_element_property(
    doc: &Document,
    node_id: NodeId,
    prop: &str,
) -> Result<ScriptValue, LumenError> {
    match prop {
        "id" => Ok(ScriptValue::String(
            doc.get_attribute(node_id, "id").unwrap_or("").to_string(),
        )),
        "tagName" => Ok(doc
            .tag_name(node_id)
            .map(|t| ScriptValue::String(t.to_ascii_uppercase()))
            .unwrap_or(ScriptValue::Undefined)),
        "textContent" | "innerText" | "innerHTML" => {
            Ok(ScriptValue::String(doc.text_content(node_id)))
        }
        "value" => Ok(ScriptValue::String(
            doc.get_attribute(node_id, "value")
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    if doc
                        .tag_name(node_id)
                        .is_some_and(|t| t.eq_ignore_ascii_case("textarea"))
                    {
                        doc.text_content(node_id)
                    } else {
                        String::new()
                    }
                }),
        )),
        "checked" => Ok(ScriptValue::Bool(
            doc.get_attribute(node_id, "checked").is_some(),
        )),
        "disabled" => Ok(ScriptValue::Bool(
            doc.get_attribute(node_id, "disabled").is_some(),
        )),
        "parentElement" | "parentNode" => {
            let parent = doc.node(node_id).and_then(|n| n.parent);
            match parent {
                Some(pid)
                    if matches!(doc.node(pid).map(|n| &n.kind), Some(NodeKind::Element(_))) =>
                {
                    Ok(ScriptValue::Element(pid))
                }
                _ => Ok(ScriptValue::Null),
            }
        }
        "children" => {
            let children = doc
                .children(node_id)
                .into_iter()
                .filter(|&cid| matches!(doc.node(cid).map(|n| &n.kind), Some(NodeKind::Element(_))))
                .map(ScriptValue::Element)
                .collect();
            Ok(ScriptValue::Array(children))
        }
        "className" => Ok(ScriptValue::String(
            doc.get_attribute(node_id, "class")
                .unwrap_or("")
                .to_string(),
        )),
        "classList" => Ok(make_classlist_object(node_id)),
        "style" => Ok(make_style_object(node_id)),
        _ => Ok(ScriptValue::Undefined),
    }
}

pub(crate) fn set_element_property(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    node_id: NodeId,
    prop: &str,
    val: ScriptValue,
) -> Result<(), LumenError> {
    match prop {
        "id" => {
            let s = val.to_js_string();
            doc.set_attribute(node_id, "id", &s)?;
            ctx.mark_dom_mutated();
        }
        "textContent" | "innerText" | "innerHTML" => {
            let s = val.to_js_string();
            doc.set_text_content(node_id, &s)?;
            ctx.mark_dom_mutated();
        }
        "value" => {
            let s = val.to_js_string();
            doc.set_attribute(node_id, "value", &s)?;
            if doc
                .tag_name(node_id)
                .is_some_and(|t| t.eq_ignore_ascii_case("textarea"))
            {
                doc.set_text_content(node_id, &s)?;
            }
            ctx.mark_dom_mutated();
        }
        "checked" => {
            if val.is_truthy() {
                doc.set_attribute(node_id, "checked", "")?;
            } else {
                let _ = doc.remove_attribute(node_id, "checked")?;
            }
            ctx.mark_dom_mutated();
        }
        "disabled" => {
            if val.is_truthy() {
                doc.set_attribute(node_id, "disabled", "")?;
            } else {
                let _ = doc.remove_attribute(node_id, "disabled")?;
            }
            ctx.mark_dom_mutated();
        }
        "className" => {
            let s = val.to_js_string();
            if s.trim().is_empty() {
                let _ = doc.remove_attribute(node_id, "class")?;
            } else {
                doc.set_attribute(node_id, "class", &s)?;
            }
            ctx.mark_dom_mutated();
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn call_element_method(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    node_id: NodeId,
    method: &str,
    args: Vec<ScriptValue>,
) -> Result<ScriptValue, LumenError> {
    match method {
        "getAttribute" => {
            let Some(attr_name) = args.first().map(ScriptValue::to_js_string) else {
                return Ok(ScriptValue::Null);
            };
            Ok(doc
                .get_attribute(node_id, &attr_name)
                .map(|s| ScriptValue::String(s.to_string()))
                .unwrap_or(ScriptValue::Null))
        }
        "setAttribute" => {
            if args.len() >= 2 {
                let name = args[0].to_js_string();
                let value = args[1].to_js_string();
                doc.set_attribute(node_id, &name, &value)?;
                ctx.mark_dom_mutated();
            }
            Ok(ScriptValue::Undefined)
        }
        "removeAttribute" => {
            if let Some(name) = args.first().map(ScriptValue::to_js_string) {
                if doc.remove_attribute(node_id, &name)? {
                    ctx.mark_dom_mutated();
                }
            }
            Ok(ScriptValue::Undefined)
        }
        "hasAttribute" => {
            let found = args
                .first()
                .map(ScriptValue::to_js_string)
                .is_some_and(|name| doc.get_attribute(node_id, &name).is_some());
            Ok(ScriptValue::Bool(found))
        }
        "appendChild" => {
            let Some(&ScriptValue::Element(child_id)) = args.first() else {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    "appendChild expects an Element or Node argument",
                ));
            };
            doc.append_child(node_id, child_id)?;
            ctx.mark_dom_mutated();
            Ok(ScriptValue::Element(child_id))
        }
        "removeChild" => {
            let Some(&ScriptValue::Element(child_id)) = args.first() else {
                return Ok(ScriptValue::Null);
            };
            let removed = doc.remove_child(node_id, child_id)?;
            if removed {
                ctx.mark_dom_mutated();
                Ok(ScriptValue::Element(child_id))
            } else {
                Ok(ScriptValue::Null)
            }
        }
        "remove" => {
            if let Some(parent) = doc.node(node_id).and_then(|n| n.parent) {
                if doc.remove_child(parent, node_id)? {
                    ctx.mark_dom_mutated();
                }
            }
            Ok(ScriptValue::Undefined)
        }
        "addEventListener" => {
            let event_type = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default()
                .to_ascii_lowercase();
            let Some(ScriptValue::Function(fn_id)) = args.get(1) else {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    "addEventListener expects (type, function)",
                ));
            };
            if !event_type.is_empty() {
                ctx.register_listener(node_id, event_type, *fn_id);
            }
            Ok(ScriptValue::Undefined)
        }
        _ => Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_TYPE_ERROR",
            format!("unknown element method '{method}'"),
        )),
    }
}

pub(crate) fn get_host_object_property(
    doc: &Document,
    pairs: &[(String, ScriptValue)],
    prop: &str,
) -> Result<Option<ScriptValue>, LumenError> {
    let Some(tag) = host_object_tag(pairs) else {
        return Ok(None);
    };
    match tag {
        "document" => match prop {
            "body" => Ok(Some(
                doc.elements_by_tag_name("body")
                    .into_iter()
                    .next()
                    .map_or(ScriptValue::Null, ScriptValue::Element),
            )),
            "documentElement" => Ok(Some(
                doc.elements_by_tag_name("html")
                    .into_iter()
                    .next()
                    .map_or(ScriptValue::Null, ScriptValue::Element),
            )),
            "title" => {
                let title = doc
                    .elements_by_tag_name("title")
                    .into_iter()
                    .next()
                    .map(|tid| doc.text_content(tid))
                    .unwrap_or_default();
                Ok(Some(ScriptValue::String(title)))
            }
            _ => Ok(None),
        },
        "style" => {
            let Some(node_id) = host_node_id(pairs) else {
                return Ok(Some(ScriptValue::Undefined));
            };
            let val = doc
                .get_inline_style_property(node_id, prop)
                .unwrap_or_default();
            Ok(Some(ScriptValue::String(val)))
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
        "document" if prop == "title" => {
            let title_text = val.to_js_string();
            if let Some(tid) = doc.elements_by_tag_name("title").into_iter().next() {
                doc.set_text_content(tid, &title_text)?;
            } else if let Some(head) = doc.elements_by_tag_name("head").into_iter().next() {
                let tid = doc.create_element("title", &[])?;
                doc.append_child(head, tid)?;
                doc.set_text_content(tid, &title_text)?;
            }
            Ok(true)
        }
        "style" => {
            let Some(node_id) = host_node_id(pairs) else {
                return Ok(true);
            };
            let s = val.to_js_string();
            doc.set_inline_style_property(node_id, prop, &s)?;
            ctx.mark_dom_mutated();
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
        "document" => {
            let val = call_document_method(ctx, doc, method, args)?;
            Ok(Some(val))
        }
        "classList" => {
            let Some(node_id) = host_node_id(pairs) else {
                return Ok(Some(ScriptValue::Undefined));
            };
            let res = call_classlist_method(ctx, doc, node_id, method, args)?;
            Ok(Some(res))
        }
        "style" => {
            let Some(node_id) = host_node_id(pairs) else {
                return Ok(Some(ScriptValue::Undefined));
            };
            let res = call_style_method(ctx, doc, node_id, method, args)?;
            Ok(Some(res))
        }
        "console" => {
            if matches!(method, "log" | "warn" | "error" | "info") {
                let line = args
                    .iter()
                    .map(ScriptValue::to_js_string)
                    .collect::<Vec<_>>()
                    .join(" ");
                ctx.push_console_log(line)?;
            }
            Ok(Some(ScriptValue::Undefined))
        }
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
        _ => Ok(None),
    }
}

fn call_document_method(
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
        "querySelector" => {
            let sel_str = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            let found = query_selector_matches(doc, &sel_str, ctx.limits(), true)?;
            Ok(found
                .into_iter()
                .next()
                .map_or(ScriptValue::Null, ScriptValue::Element))
        }
        "querySelectorAll" => {
            let sel_str = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            let matches = query_selector_matches(doc, &sel_str, ctx.limits(), false)?;
            let arr: Vec<ScriptValue> = matches.into_iter().map(ScriptValue::Element).collect();
            ctx.charge_array_bytes(&arr)?;
            Ok(ScriptValue::Array(arr))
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
            Ok(ScriptValue::Array(arr))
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
            ctx.mark_dom_mutated();
            Ok(ScriptValue::Element(id))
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
        _ => Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_TYPE_ERROR",
            format!("unknown document method '{method}'"),
        )),
    }
}

fn query_selector_matches(
    doc: &Document,
    selector_src: &str,
    limits: &ResourceLimits,
    first_only: bool,
) -> Result<Vec<NodeId>, LumenError> {
    let selectors = parse_selector_list(selector_src, limits)?;
    if selectors.is_empty() {
        return Ok(Vec::new());
    }
    let mut matches = Vec::new();
    for id in doc.descendants(doc.root()) {
        if !matches!(doc.node(id).map(|n| &n.kind), Some(NodeKind::Element(_))) {
            continue;
        }
        if selectors.iter().any(|sel| sel.matches(doc, id)) {
            matches.push(id);
            if first_only {
                break;
            }
        }
    }
    Ok(matches)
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
            for arg in args {
                if doc.add_class(node_id, &arg.to_js_string())? {
                    ctx.mark_dom_mutated();
                }
            }
            Ok(ScriptValue::Undefined)
        }
        "remove" => {
            for arg in args {
                if doc.remove_class(node_id, &arg.to_js_string())? {
                    ctx.mark_dom_mutated();
                }
            }
            Ok(ScriptValue::Undefined)
        }
        "toggle" => {
            let cls = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            let now_present = doc.toggle_class(node_id, &cls)?;
            ctx.mark_dom_mutated();
            Ok(ScriptValue::Bool(now_present))
        }
        "contains" => {
            let cls = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            Ok(ScriptValue::Bool(doc.has_class(node_id, cls.trim())))
        }
        _ => Ok(ScriptValue::Undefined),
    }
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
                doc.set_inline_style_property(
                    node_id,
                    &args[0].to_js_string(),
                    &args[1].to_js_string(),
                )?;
                ctx.mark_dom_mutated();
            }
            Ok(ScriptValue::Undefined)
        }
        "getPropertyValue" => {
            let prop = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            Ok(ScriptValue::String(
                doc.get_inline_style_property(node_id, &prop)
                    .unwrap_or_default(),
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
            doc.set_inline_style_property(node_id, &prop, "")?;
            ctx.mark_dom_mutated();
            Ok(ScriptValue::String(prev))
        }
        _ => Ok(ScriptValue::Undefined),
    }
}

fn call_math_method(method: &str, args: &[ScriptValue]) -> ScriptValue {
    let nums: Vec<f64> = args.iter().map(ScriptValue::to_number).collect();
    match method {
        "abs" => ScriptValue::Number(nums.first().copied().unwrap_or(f64::NAN).abs()),
        "floor" => ScriptValue::Number(nums.first().copied().unwrap_or(f64::NAN).floor()),
        "ceil" => ScriptValue::Number(nums.first().copied().unwrap_or(f64::NAN).ceil()),
        "round" => ScriptValue::Number(nums.first().copied().unwrap_or(f64::NAN).round()),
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
