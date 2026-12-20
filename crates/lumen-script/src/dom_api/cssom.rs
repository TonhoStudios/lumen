//! The CSS Object Model for scripts: `document.styleSheets`, `style.sheet` and the
//! `CSSStyleSheet` members CSS-in-JS libraries use (`cssRules`, `insertRule`, `deleteRule`).
//!
//! Inserted rules are kept by `lumen-dom` beside the `<style>` element's text and are part of
//! the CSS the page is rendered with. `cssRules` lists the inserted rules; the rules written
//! in the element's text are not listed. A `<link>` sheet lists no rules, as a browser does
//! for a cross-origin sheet.

use lumen_dom::{Document, NodeId};
use lumen_error::{record, ErrorTier, LumenError, Subsystem};

use crate::array::JsArray;
use crate::vm::ScriptValue;

use super::{host_object_tag, host_usize_field};

const SHEET_TAG: &str = "css_sheet";
const NODE_FIELD: &str = "__lumen_sheet_node";

/// The `CSSStyleSheet` of a `<style>` or stylesheet `<link>` element.
#[must_use]
pub(crate) fn make_sheet_object(node: NodeId) -> ScriptValue {
    ScriptValue::Object(
        vec![
            (
                "__lumen_kind".to_string(),
                ScriptValue::String(SHEET_TAG.to_string().into()),
            ),
            (
                NODE_FIELD.to_string(),
                ScriptValue::Number(f64::from(node.0)),
            ),
        ]
        .into(),
    )
}

/// `element.sheet`: the sheet of a connected `<style>` or stylesheet `<link>`, `null` for one
/// that is not in the document, and `None` for other elements.
#[must_use]
pub(crate) fn element_sheet(doc: &Document, node: NodeId) -> Option<ScriptValue> {
    let tag = doc.tag_name(node)?;
    if !tag.eq_ignore_ascii_case("style") && !tag.eq_ignore_ascii_case("link") {
        return None;
    }
    if tag.eq_ignore_ascii_case("style") && in_created_document(doc, node) {
        return Some(make_sheet_object(node));
    }
    if !doc.is_connected(node) || !doc.stylesheet_owner_nodes().contains(&node) {
        return Some(ScriptValue::Null);
    }
    Some(make_sheet_object(node))
}

/// Whether `node` is in a document a script made, whose `<html>` is in no page.
fn in_created_document(doc: &Document, node: NodeId) -> bool {
    !doc.is_connected(node)
        && std::iter::successors(doc.composed_parent(node), |parent| {
            doc.composed_parent(*parent)
        })
        .any(|parent| {
            doc.tag_name(parent)
                .is_some_and(|tag| tag.eq_ignore_ascii_case("html"))
        })
}

/// `document.styleSheets`: the sheets of the document, in document order.
/// Its length is bounded by the document's node budget.
#[must_use]
pub(crate) fn document_style_sheets(doc: &Document) -> ScriptValue {
    let sheets: Vec<ScriptValue> = doc
        .stylesheet_owner_nodes()
        .into_iter()
        .map(make_sheet_object)
        .collect();
    ScriptValue::Array(JsArray::from(sheets))
}

fn sheet_node(pairs: &[(String, ScriptValue)]) -> Option<NodeId> {
    if host_object_tag(pairs) != Some(SHEET_TAG) {
        return None;
    }
    host_usize_field(pairs, NODE_FIELD)
        .and_then(|n| u32::try_from(n).ok())
        .map(NodeId)
}

/// The `CSSRule.type` of a rule's text.
fn rule_type(text: &str) -> f64 {
    let lower = text.trim_start().to_ascii_lowercase();
    let at = |name: &str| lower.starts_with(name);
    if !lower.starts_with('@') {
        1.0
    } else if at("@import") {
        3.0
    } else if at("@media") {
        4.0
    } else if at("@font-face") {
        5.0
    } else if at("@page") {
        6.0
    } else if at("@keyframes") || at("@-webkit-keyframes") {
        7.0
    } else if at("@namespace") {
        10.0
    } else if at("@supports") {
        12.0
    } else {
        0.0
    }
}

/// A `CSSRule`-like snapshot of one inserted rule.
fn rule_object(text: &str) -> ScriptValue {
    let kind = rule_type(text);
    let mut pairs = vec![
        (
            "cssText".to_string(),
            ScriptValue::String(text.to_string().into()),
        ),
        ("type".to_string(), ScriptValue::Number(kind)),
    ];
    if kind == 1.0 {
        let selector = text.split('{').next().unwrap_or_default().trim();
        pairs.push((
            "selectorText".to_string(),
            ScriptValue::String(selector.to_string().into()),
        ));
    }
    ScriptValue::Object(pairs.into())
}

fn is_link(doc: &Document, node: NodeId) -> bool {
    doc.tag_name(node)
        .is_some_and(|tag| tag.eq_ignore_ascii_case("link"))
}

/// A property of a sheet object, `None` when `pairs` is not a sheet. `cssRules` is bounded
/// by the document's `max_css_rules` budget.
#[must_use]
pub(crate) fn sheet_property(
    doc: &Document,
    pairs: &[(String, ScriptValue)],
    prop: &str,
) -> Option<ScriptValue> {
    let node = sheet_node(pairs)?;
    let value = match prop {
        "cssRules" | "rules" => {
            let rules: Vec<ScriptValue> = if is_link(doc, node) {
                Vec::new()
            } else {
                doc.sheet_rules(node)
                    .iter()
                    .map(|text| rule_object(text))
                    .collect()
            };
            ScriptValue::Array(JsArray::from(rules))
        }
        "ownerNode" => ScriptValue::Element(node),
        "type" => ScriptValue::String("text/css".into()),
        "disabled" => ScriptValue::Bool(false),
        "href" if is_link(doc, node) => doc
            .get_attribute(node, "href")
            .map_or(ScriptValue::Null, |h| {
                ScriptValue::String(h.to_string().into())
            }),
        "href" | "title" | "parentStyleSheet" | "ownerRule" => ScriptValue::Null,
        "media" => ScriptValue::Object(
            vec![
                (
                    "mediaText".to_string(),
                    ScriptValue::String(
                        (doc.get_attribute(node, "media")
                            .unwrap_or_default()
                            .to_string())
                        .into(),
                    ),
                ),
                ("length".to_string(), ScriptValue::Number(0.0)),
            ]
            .into(),
        ),
        _ => return None,
    };
    Some(value)
}

/// Whether `text` can be one rule: a block rule with balanced braces, or a statement
/// at-rule such as `@import url(a.css);`.
fn is_single_rule(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    if ["@import", "@charset", "@namespace", "@layer"]
        .iter()
        .any(|at| lower.starts_with(at))
        && !text.contains('{')
    {
        return true;
    }
    let mut depth = 0i64;
    let mut closed_at_top = false;
    for ch in text.chars() {
        match ch {
            '{' => {
                if closed_at_top {
                    return false;
                }
                depth += 1;
            }
            '}' => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
                if depth == 0 {
                    closed_at_top = true;
                }
            }
            _ => {}
        }
    }
    depth == 0 && closed_at_top && text.ends_with('}')
}

/// Calls a sheet method, `None` when `pairs` is not a sheet or the method is unknown.
pub(crate) fn call_sheet_method(
    doc: &mut Document,
    pairs: &[(String, ScriptValue)],
    method: &str,
    args: &[ScriptValue],
) -> Result<Option<ScriptValue>, LumenError> {
    let Some(node) = sheet_node(pairs) else {
        return Ok(None);
    };
    let index_arg = |i: usize| -> Result<usize, LumenError> {
        let n = args.get(i).map_or(0.0, ScriptValue::to_number);
        let n = if n.is_nan() { 0.0 } else { n.trunc() };
        if n < 0.0 || n > f64::from(u32::MAX) {
            return Err(index_error(n));
        }
        Ok(n as usize)
    };
    match method {
        "insertRule" | "addRule" => {
            let (rule, index) = if method == "insertRule" {
                let rule = args
                    .first()
                    .map(ScriptValue::to_js_string)
                    .unwrap_or_default();
                (rule, index_arg(1)?)
            } else {
                // Legacy `addRule(selector, style, index)` appends by default.
                let selector = args
                    .first()
                    .map(ScriptValue::to_js_string)
                    .unwrap_or_default();
                let style = args
                    .get(1)
                    .map(ScriptValue::to_js_string)
                    .unwrap_or_default();
                let index = match args.get(2) {
                    None | Some(ScriptValue::Undefined) => doc.sheet_rules(node).len(),
                    Some(_) => index_arg(2)?,
                };
                (format!("{selector} {{ {style} }}"), index)
            };
            if !is_single_rule(&rule) {
                return Err(record(
                    ErrorTier::Low,
                    Subsystem::Script,
                    "SCRIPT_SYNTAX_ERROR",
                    "Failed to execute 'insertRule': the rule is not one valid CSS rule",
                ));
            }
            if index > doc.sheet_rules(node).len() {
                return Err(index_error(index as f64));
            }
            let inserted = doc.insert_sheet_rule(node, index, rule.trim())?;
            Ok(Some(if method == "addRule" {
                ScriptValue::Number(-1.0)
            } else {
                ScriptValue::Number(inserted as f64)
            }))
        }
        "deleteRule" | "removeRule" => {
            let index = index_arg(0)?;
            if index >= doc.sheet_rules(node).len() {
                return Err(index_error(index as f64));
            }
            doc.delete_sheet_rule(node, index)?;
            Ok(Some(ScriptValue::Undefined))
        }
        _ => Ok(None),
    }
}

fn index_error(index: f64) -> LumenError {
    record(
        ErrorTier::Low,
        Subsystem::Script,
        "SCRIPT_INDEX_SIZE_ERROR",
        format!("the index {index} is not in the sheet's rules"),
    )
}
