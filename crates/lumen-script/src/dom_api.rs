#![forbid(unsafe_code)]

//! Safe arena DOM and CSS selector bindings exposed to `lumen-script`.

use lumen_css::{parse_css_color, parse_selector_list};
use lumen_dom::{Document, NodeId, NodeKind};
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};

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
    ScriptValue::Object(vec![
        (TAG_KEY.to_string(), ScriptValue::String("math".to_string())),
        ("PI".to_string(), ScriptValue::Number(std::f64::consts::PI)),
        ("E".to_string(), ScriptValue::Number(std::f64::consts::E)),
    ])
}

pub(crate) fn make_json_object() -> ScriptValue {
    ScriptValue::Object(vec![(
        TAG_KEY.to_string(),
        ScriptValue::String("json".to_string()),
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

pub(crate) fn make_dataset_object(node_id: NodeId) -> ScriptValue {
    ScriptValue::Object(vec![
        (
            TAG_KEY.to_string(),
            ScriptValue::String("dataset".to_string()),
        ),
        ("__lumen_node".to_string(), ScriptValue::Element(node_id)),
    ])
}

pub(crate) fn make_storage_object(kind: &str) -> ScriptValue {
    ScriptValue::Object(vec![
        (
            TAG_KEY.to_string(),
            ScriptValue::String("storage".to_string()),
        ),
        (
            "__lumen_storage".to_string(),
            ScriptValue::String(kind.to_string()),
        ),
    ])
}

pub(crate) fn make_canvas2d_object(node_id: NodeId) -> ScriptValue {
    ScriptValue::Object(vec![
        (
            TAG_KEY.to_string(),
            ScriptValue::String("canvas2d".to_string()),
        ),
        ("__lumen_node".to_string(), ScriptValue::Element(node_id)),
    ])
}

pub(crate) fn make_fetch_response_object(status: u16, body: String) -> ScriptValue {
    let ok = (200..300).contains(&status);
    ScriptValue::Object(vec![
        (
            TAG_KEY.to_string(),
            ScriptValue::String("fetch_response".to_string()),
        ),
        ("status".to_string(), ScriptValue::Number(f64::from(status))),
        ("ok".to_string(), ScriptValue::Bool(ok)),
        ("__lumen_body".to_string(), ScriptValue::String(body)),
    ])
}

pub(crate) fn make_settled_promise(value: ScriptValue) -> ScriptValue {
    ScriptValue::Object(vec![
        (
            TAG_KEY.to_string(),
            ScriptValue::String("promise".to_string()),
        ),
        ("__lumen_value".to_string(), value),
    ])
}

pub(crate) fn make_rejected_promise(err_msg: String) -> ScriptValue {
    ScriptValue::Object(vec![
        (
            TAG_KEY.to_string(),
            ScriptValue::String("promise".to_string()),
        ),
        ("__lumen_error".to_string(), ScriptValue::String(err_msg)),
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

fn host_storage_is_local(pairs: &[(String, ScriptValue)]) -> Option<bool> {
    pairs
        .iter()
        .find(|(k, _)| k == "__lumen_storage")
        .and_then(|(_, v)| match v {
            ScriptValue::String(s) if s == "local" => Some(true),
            ScriptValue::String(s) if s == "session" => Some(false),
            _ => None,
        })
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
        "parentElement" | "parentNode" => Ok(doc
            .parent_element(node_id)
            .map_or(ScriptValue::Null, ScriptValue::Element)),
        "children" => {
            let children = doc
                .element_children(node_id)
                .into_iter()
                .map(ScriptValue::Element)
                .collect();
            Ok(ScriptValue::Array(children))
        }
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
            doc.get_attribute(node_id, "class")
                .unwrap_or("")
                .to_string(),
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
                        ScriptValue::String(s.to_string())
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
                        ScriptValue::String(s.to_string())
                    }))
            }
        }
        "classList" => Ok(make_classlist_object(node_id)),
        "style" => Ok(make_style_object(node_id)),
        "dataset" => Ok(make_dataset_object(node_id)),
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
            }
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
        "getBoundingClientRect" => {
            let (x, y, w, h) = doc.layout_rect_or_estimate(node_id);
            let x = f64::from(x);
            let y = f64::from(y);
            let width = f64::from(w);
            let height = f64::from(h);
            ctx.alloc_heap(24 + 8 * 24)?;
            Ok(ScriptValue::Object(vec![
                ("x".to_string(), ScriptValue::Number(x)),
                ("y".to_string(), ScriptValue::Number(y)),
                ("width".to_string(), ScriptValue::Number(width)),
                ("height".to_string(), ScriptValue::Number(height)),
                ("top".to_string(), ScriptValue::Number(y)),
                ("left".to_string(), ScriptValue::Number(x)),
                ("right".to_string(), ScriptValue::Number(x + width)),
                ("bottom".to_string(), ScriptValue::Number(y + height)),
            ]))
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
    ctx: &ScriptContext,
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
                        ScriptValue::String(s.to_string())
                    }),
            ))
        }
        "storage" => {
            let Some(is_local) = host_storage_is_local(pairs) else {
                return Ok(Some(ScriptValue::Undefined));
            };
            if prop == "length" {
                Ok(Some(ScriptValue::Number(ctx.storage_len(is_local) as f64)))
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
                    doc.canvas_surface(node_id)
                        .map_or_else(|| "#000000".to_string(), |s| s.fill_style.clone()),
                ),
                "strokeStyle" => ScriptValue::String(
                    doc.canvas_surface(node_id)
                        .map_or_else(|| "#000000".to_string(), |s| s.stroke_style.clone()),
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
                        return Ok(Some(get_element_property(doc, *eid, prop)?));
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
            Ok(true)
        }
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
        "json" => match method {
            "parse" => {
                let raw = args
                    .first()
                    .map(ScriptValue::to_js_string)
                    .unwrap_or_default();
                let parsed = parse_json_value(ctx, &raw)?;
                Ok(Some(parsed))
            }
            "stringify" => {
                let target = args.first().unwrap_or(&ScriptValue::Undefined);
                let out = stringify_json_value(ctx, target)?;
                Ok(Some(out))
            }
            _ => Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                format!("unknown JSON method '{method}'"),
            )),
        },
        "fetch_response" => {
            let body = pairs
                .iter()
                .find(|(k, _)| k == "__lumen_body")
                .map_or_else(String::new, |(_, v)| v.to_js_string());
            match method {
                "text" => {
                    ctx.alloc_heap(body.len())?;
                    Ok(Some(make_settled_promise(ScriptValue::String(body))))
                }
                "json" => match parse_json_value(ctx, &body) {
                    Ok(val) => Ok(Some(make_settled_promise(val))),
                    Err(err) => Ok(Some(make_rejected_promise(err.message))),
                },
                _ => Ok(None),
            }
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

fn call_storage_method(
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
                    Ok(ScriptValue::String(val))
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
                    Ok(ScriptValue::String(k))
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

fn call_math_method(method: &str, args: &[ScriptValue]) -> ScriptValue {
    let nums: Vec<f64> = args.iter().map(ScriptValue::to_number).collect();
    match method {
        "abs" => ScriptValue::Number(nums.first().copied().unwrap_or(f64::NAN).abs()),
        "floor" => ScriptValue::Number(nums.first().copied().unwrap_or(f64::NAN).floor()),
        "ceil" => ScriptValue::Number(nums.first().copied().unwrap_or(f64::NAN).ceil()),
        "round" => ScriptValue::Number(nums.first().copied().unwrap_or(f64::NAN).round()),
        "sqrt" => ScriptValue::Number(nums.first().copied().unwrap_or(f64::NAN).sqrt()),
        "sin" => ScriptValue::Number(nums.first().copied().unwrap_or(f64::NAN).sin()),
        "cos" => ScriptValue::Number(nums.first().copied().unwrap_or(f64::NAN).cos()),
        "pow" => {
            let base = nums.first().copied().unwrap_or(f64::NAN);
            let exp = nums.get(1).copied().unwrap_or(f64::NAN);
            ScriptValue::Number(base.powf(exp))
        }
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

pub(crate) fn parse_json_value(
    ctx: &mut ScriptContext,
    input: &str,
) -> Result<ScriptValue, LumenError> {
    let mut parser = JsonParser {
        src: input,
        bytes: input.as_bytes(),
        pos: 0,
    };
    let val = parser.parse_value(ctx, 0)?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "JSON_SYNTAX_ERROR",
            "unexpected trailing tokens in JSON input",
        ));
    }
    Ok(val)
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

    fn syntax_err(msg: &str) -> LumenError {
        record(
            ErrorTier::Medium,
            Subsystem::Script,
            "JSON_SYNTAX_ERROR",
            msg,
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
            .ok_or_else(|| Self::syntax_err("unexpected end of JSON input"))?;
        match first {
            b'{' => self.parse_object(ctx, depth),
            b'[' => self.parse_array(ctx, depth),
            b'"' => {
                let s = self.parse_string(ctx)?;
                Ok(ScriptValue::String(s))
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
            _ => Err(Self::syntax_err("unexpected token in JSON input")),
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
            ctx.alloc_heap(24)?;
            return Ok(ScriptValue::Object(pairs));
        }

        loop {
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b'"') {
                return Err(Self::syntax_err("expected string key in JSON object"));
            }
            let key = self.parse_string(ctx)?;
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b':') {
                return Err(Self::syntax_err("expected ':' after JSON object key"));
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
                _ => return Err(Self::syntax_err("expected ',' or '}' in JSON object")),
            }
        }
        Ok(ScriptValue::Object(pairs))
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
            return Ok(ScriptValue::Array(items));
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
                _ => return Err(Self::syntax_err("expected ',' or ']' in JSON array")),
            }
        }
        Ok(ScriptValue::Array(items))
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
                        return Err(Self::syntax_err("unterminated JSON string escape"));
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
                                .ok_or_else(|| Self::syntax_err("short \\uXXXX escape in JSON"))?;
                            let code = u32::from_str_radix(hex, 16)
                                .map_err(|_| Self::syntax_err("invalid \\uXXXX escape in JSON"))?;
                            self.pos += 4;
                            char::from_u32(code).unwrap_or('\u{FFFD}')
                        }
                        _ => {
                            return Err(Self::syntax_err("invalid escape sequence in JSON string"))
                        }
                    };
                    out.push(decoded);
                }
                c if c.is_control() => {
                    return Err(Self::syntax_err(
                        "unescaped control character in JSON string",
                    ));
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
        Err(Self::syntax_err("unterminated JSON string"))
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
            .map_err(|_| Self::syntax_err("invalid JSON number"))?;
        if !num.is_finite() {
            return Err(Self::syntax_err("non-finite JSON number"));
        }
        Ok(ScriptValue::Number(num))
    }
}

pub(crate) fn stringify_json_value(
    ctx: &mut ScriptContext,
    val: &ScriptValue,
) -> Result<ScriptValue, LumenError> {
    if matches!(val, ScriptValue::Undefined | ScriptValue::Function(_)) {
        return Ok(ScriptValue::Undefined);
    }
    let mut out = String::new();
    stringify_json_rec(ctx, val, 0, &mut out)?;
    if let Err(violation) = check_limit(
        LimitKind::StringBytes,
        out.len(),
        ctx.limits().max_string_bytes,
    ) {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            violation.kind.as_str(),
            violation.to_string(),
        ));
    }
    ctx.alloc_heap(out.len().saturating_add(16))?;
    Ok(ScriptValue::String(out))
}

fn stringify_json_rec(
    ctx: &ScriptContext,
    raw_val: &ScriptValue,
    depth: usize,
    out: &mut String,
) -> Result<(), LumenError> {
    let val = unwrap_promise_value(raw_val);
    let max_bytes = ctx.limits().max_string_bytes;
    let check_out_len = |s: &String| -> Result<(), LumenError> {
        if let Err(violation) = check_limit(LimitKind::StringBytes, s.len(), max_bytes) {
            Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            ))
        } else {
            Ok(())
        }
    };

    match val {
        ScriptValue::Undefined | ScriptValue::Null | ScriptValue::Function(_) => {
            out.push_str("null");
        }
        ScriptValue::Bool(true) => out.push_str("true"),
        ScriptValue::Bool(false) => out.push_str("false"),
        ScriptValue::Number(n) => {
            if n.is_finite() {
                if n.fract() == 0.0 && n.abs() < 1e15 {
                    out.push_str(&format!("{}", *n as i64));
                } else {
                    out.push_str(&n.to_string());
                }
            } else {
                out.push_str("null");
            }
        }
        ScriptValue::String(s) => push_json_escaped_str(s, out),
        ScriptValue::Element(_) => out.push_str("{}"),
        ScriptValue::Array(items) => {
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
            out.push('[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                stringify_json_rec(ctx, item, next_depth, out)?;
                check_out_len(out)?;
            }
            out.push(']');
        }
        ScriptValue::Object(pairs) => {
            if host_object_tag(pairs).is_some() {
                out.push_str("{}");
            } else {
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
                out.push('{');
                let mut wrote = false;
                for (k, v) in pairs {
                    if matches!(v, ScriptValue::Undefined | ScriptValue::Function(_)) {
                        continue;
                    }
                    if wrote {
                        out.push(',');
                    }
                    wrote = true;
                    push_json_escaped_str(k, out);
                    out.push(':');
                    stringify_json_rec(ctx, v, next_depth, out)?;
                    check_out_len(out)?;
                }
                out.push('}');
            }
        }
    }
    check_out_len(out)
}

fn unwrap_promise_value(mut val: &ScriptValue) -> &ScriptValue {
    for _ in 0..8 {
        if let ScriptValue::Object(pairs) = val {
            if host_object_tag(pairs) == Some("promise") {
                if let Some((_, inner)) = pairs.iter().find(|(k, _)| k == "__lumen_value") {
                    val = inner;
                    continue;
                }
            }
        }
        break;
    }
    val
}

fn push_json_escaped_str(s: &str, out: &mut String) {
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
