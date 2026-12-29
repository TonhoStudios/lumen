//! The CSS Object Model for scripts: `document.styleSheets`, `style.sheet`, the rules of the
//! sheets (`cssRules`) and the methods CSS-in-JS libraries use (`insertRule`, `deleteRule`).
//!
//! `cssRules` lists every rule as it was written, without comments, also the ones Lumen does
//! not support. The first change of a sheet gives it a list of rules of its own in
//! `lumen-dom`, which is then the CSS the page is rendered with.
//!
//! Writing to `rule.style`, `rule.selectorText`, `keyText`, or `media.mediaText` replaces the
//! text of the rule (or the element's `media` attribute) in that list. A rule object knows its
//! rule by an address (see [`RuleAddress`]), so it follows the rule while others are inserted
//! and deleted; a rule that is gone keeps its last text read and ignores writes.
//!
//! Scripts may read only sheets of their own origin. The rules of other sheets throw a
//! `SecurityError`, as in browsers; those of a cross-origin `<link crossorigin>` are an empty
//! list, because Lumen does not load them with CORS.

use std::sync::Mutex;

use lumen_css::{
    inner_rule, parse_selector_list, split_declarations, split_rules, with_declaration,
    with_declarations, with_inner_rule, with_prelude, without_declaration, RuleText,
};
use lumen_dom::{Document, NodeId};
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_url::Url;

use crate::array::JsArray;
use crate::vm::{ScriptContext, ScriptValue};

use super::{host_object_tag, host_usize_field, IDENTITY_KEY};

const SHEET_TAG: &str = "css_sheet";
const NODE_FIELD: &str = "__lumen_sheet_node";
const TEXT_FIELD: &str = "__lumen_rule_text";
/// Whether a rule is a frame of `@keyframes`, whose text alone looks like a style rule.
const FRAME_FIELD: &str = "__lumen_rule_frame";
/// Names of the `!important` properties of a rule's style, separated by spaces.
const IMPORTANT_FIELD: &str = "__lumen_important";
/// How many rules scripts had edited when the text of the object was read.
const EDITS_FIELD: &str = "__lumen_rule_edits";
/// How many lists are kept to be read again.
const MAX_RULE_LISTS: usize = 8;

/// Starts the text of a linked sheet that the server of the page's origin redirected to
/// another origin. Scripts may not read its rules, though the link's address says they may.
pub const REDIRECTED_SHEET_MARK: &str = "/*lumen:redirected-to-another-origin*/";

/// What a kept list shows.
#[derive(Debug, Clone, PartialEq)]
enum ListKey {
    /// `document.styleSheets`.
    Sheets,
    /// The rules of the sheet of an element.
    Sheet(NodeId),
    /// The rules inside a rule.
    Rule(RuleAddress),
}

/// Where a rule is: the sheet of `node` while its text or address is `source`, the rule's id in
/// that sheet, then its place in each rule around it. It is also the identity of the objects
/// scripts see, so the same rule is always the same object to them.
#[derive(Debug, Clone, PartialEq)]
struct RuleAddress {
    node: NodeId,
    source: u64,
    id: usize,
    path: Vec<usize>,
}

impl RuleAddress {
    fn identity(&self, kind: &str) -> (String, ScriptValue) {
        let mut text = format!("{kind} {} {} {}", self.node.0, self.source, self.id);
        for at in &self.path {
            text.push_str(&format!(" {at}"));
        }
        (IDENTITY_KEY.to_owned(), ScriptValue::String(text.into()))
    }

    fn of(pairs: &[(String, ScriptValue)]) -> Option<Self> {
        let Some(ScriptValue::String(text)) = field(pairs, IDENTITY_KEY) else {
            return None;
        };
        let mut parts = text.split(' ').skip(1);
        Some(Self {
            node: NodeId(parts.next()?.parse().ok()?),
            source: parts.next()?.parse().ok()?,
            id: parts.next()?.parse().ok()?,
            path: parts.map(|at| at.parse().ok()).collect::<Option<_>>()?,
        })
    }

    fn inside(&self, at: usize) -> Self {
        let mut inner = self.clone();
        inner.path.push(at);
        inner
    }

    /// The whole rule of the sheet this rule is or is in, `None` when it is gone or scripts
    /// changed nothing in the sheet.
    fn outer_text<'a>(&self, ctx: &ScriptContext, doc: &'a Document) -> Option<&'a str> {
        (ctx.rule_lists.source(doc, self.node) == self.source)
            .then(|| doc.changed_sheet_rule(self.node, self.source, self.id))
            .flatten()
    }
}

/// The lists of sheets and rules read last. Loops read `sheet.cssRules` again for each rule, so
/// it must not split the sheet each time. The lists are frozen, and dropped once the document
/// changes.
#[derive(Debug, Default)]
pub(crate) struct RuleLists(Mutex<KeptLists>);

#[derive(Debug, Default)]
struct KeptLists {
    revision: u64,
    lists: Vec<(ListKey, JsArray)>,
    /// The `sheet_source` of the sheet asked for last.
    source: Option<(NodeId, u64)>,
}

impl KeptLists {
    /// Drops what was kept for another state of the document.
    fn follow(&mut self, doc: &Document) {
        if self.revision != doc.revision() {
            *self = Self {
                revision: doc.revision(),
                ..Self::default()
            };
        }
    }
}

impl Clone for RuleLists {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl RuleLists {
    pub(crate) fn clear(&self) {
        self.kept().lists.clear();
    }

    fn kept(&self) -> std::sync::MutexGuard<'_, KeptLists> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The list for `key`, made by `items` when it is not kept.
    fn list(
        &self,
        doc: &Document,
        key: ListKey,
        items: impl FnOnce() -> Vec<ScriptValue>,
    ) -> ScriptValue {
        let mut kept = self.kept();
        kept.follow(doc);
        if let Some((_, list)) = kept.lists.iter().find(|(known, _)| *known == key) {
            return ScriptValue::Array(list.clone());
        }
        let list = JsArray::from(items());
        list.restrict(3);
        if kept.lists.len() >= MAX_RULE_LISTS {
            kept.lists.remove(0);
        }
        kept.lists.push((key, list.clone()));
        ScriptValue::Array(list)
    }

    /// The `sheet_source` of `node`, which takes reading the whole text of the sheet.
    fn source(&self, doc: &Document, node: NodeId) -> u64 {
        let mut kept = self.kept();
        kept.follow(doc);
        match kept.source {
            Some((known, source)) if known == node => source,
            _ => {
                let source = doc.sheet_source(node);
                kept.source = Some((node, source));
                source
            }
        }
    }

    /// Keeps the lists after a change from `before` that only replaced the text of a rule: the
    /// lists have the same rules, whose objects read their text again.
    fn carry_over(&self, doc: &Document, before: u64) {
        let mut kept = self.kept();
        if kept.revision == before {
            kept.revision = doc.revision();
        }
    }
}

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
    if tag.eq_ignore_ascii_case("style")
        && (in_created_document(doc, node) || in_shadow_root(doc, node))
    {
        return Some(make_sheet_object(node));
    }
    if !doc.is_connected(node) || !doc.stylesheet_owner_nodes().contains(&node) {
        return Some(ScriptValue::Null);
    }
    Some(make_sheet_object(node))
}

/// Whether `node` lives inside a `ShadowRoot` (connected or detached).
fn in_shadow_root(doc: &Document, node: NodeId) -> bool {
    std::iter::successors(doc.node(node).and_then(|n| n.parent), |parent| {
        doc.node(*parent).and_then(|n| n.parent)
    })
    .any(|parent| doc.is_shadow_root(parent))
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
pub(crate) fn document_style_sheets(ctx: &ScriptContext, doc: &Document) -> ScriptValue {
    ctx.rule_lists.list(doc, ListKey::Sheets, || {
        doc.stylesheet_owner_nodes()
            .into_iter()
            .map(make_sheet_object)
            .collect()
    })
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

/// A rule, which keeps its text and is read from it until scripts edit a rule.
fn rule_object(doc: &Document, address: &RuleAddress, text: &str, is_frame: bool) -> ScriptValue {
    let mut pairs = vec![
        (
            "__lumen_kind".to_string(),
            ScriptValue::String("css_rule".into()),
        ),
        address.identity("rule"),
        (
            TEXT_FIELD.to_string(),
            ScriptValue::String(text.to_string().into()),
        ),
        edits_now(doc),
    ];
    if is_frame {
        pairs.push((FRAME_FIELD.to_string(), ScriptValue::Bool(true)));
    }
    ScriptValue::Object(pairs.into())
}

fn edits_now(doc: &Document) -> (String, ScriptValue) {
    (
        EDITS_FIELD.to_string(),
        ScriptValue::Number(doc.rule_edits() as f64),
    )
}

/// The text the rule of a rule or style object has now, when scripts edited rules after the
/// object was made and the rule is still there.
fn edited_text(
    ctx: &ScriptContext,
    doc: &Document,
    pairs: &[(String, ScriptValue)],
) -> Option<String> {
    if field(pairs, EDITS_FIELD) == Some(&edits_now(doc).1) {
        return None;
    }
    let address = RuleAddress::of(pairs)?;
    inner_rule(address.outer_text(ctx, doc)?, &address.path)
}

/// Replaces the rule at `address` with what `edit` makes of its text. Nothing happens when the
/// rule is gone or `edit` gives `None`, as for a value that is not valid.
fn edit_rule(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    address: &RuleAddress,
    edit: impl FnOnce(&str) -> Option<String>,
) -> Result<(), LumenError> {
    let RuleAddress { node, id, .. } = *address;
    let before = doc.revision();
    if ctx.rule_lists.source(doc, node) != address.source {
        return Ok(());
    }
    // The first change gives the sheet its own list, where the rules' places are their ids.
    let unchanged = if doc.changed_sheet_rule(node, address.source, id).is_none() {
        if doc.changed_sheet_rules(node).is_some() || !is_readable(ctx, doc, node) {
            return Ok(());
        }
        Some(sheet_rule_texts(ctx, doc, node))
    } else {
        None
    };
    let outer = match &unchanged {
        Some(rules) => rules.get(id).map(String::as_str),
        None => doc.changed_sheet_rule(node, address.source, id),
    };
    let Some(new) = outer.and_then(|outer| {
        let new = edit(&inner_rule(outer, &address.path)?)?;
        with_inner_rule(outer, &address.path, new).filter(|new| new != outer)
    }) else {
        return Ok(());
    };
    if let Some(rules) = unchanged {
        doc.set_sheet_rules(node, rules)?;
    }
    doc.replace_sheet_rule(node, id, new)?;
    ctx.rule_lists.carry_over(doc, before);
    ctx.mark_dom_mutated();
    Ok(())
}

/// Writes a property of a rule. Returns whether it is one CSS defines; those that cannot be
/// written ignore it.
pub(crate) fn set_rule_property(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    pairs: &[(String, ScriptValue)],
    prop: &str,
    value: &ScriptValue,
) -> Result<bool, LumenError> {
    let Some(address) = RuleAddress::of(pairs) else {
        return Ok(false);
    };
    let is_frame = field(pairs, FRAME_FIELD).is_some();
    match prop {
        "style" => {
            if rule_property(ctx, doc, pairs, prop).is_some() {
                let text = value.to_js_string();
                edit_rule(ctx, doc, &address, |rule| with_declarations(rule, &text))?;
            }
        }
        "selectorText" if !is_frame => {
            let text = value.to_js_string();
            let selectors = parse_selector_list(&text, doc.limits())?;
            if !selectors.is_empty() {
                edit_rule(ctx, doc, &address, |rule| {
                    (rule_type(rule) == 1.0)
                        .then(|| with_prelude(rule, &text))
                        .flatten()
                })?;
            }
        }
        "keyText" if is_frame => {
            let text = value.to_js_string();
            if text.split(',').all(|key| is_frame_key(key.trim())) {
                edit_rule(ctx, doc, &address, |rule| with_prelude(rule, &text))?;
            }
        }
        _ => {
            return Ok(matches!(prop, "cssText" | "type")
                || prop.starts_with("__lumen_")
                || rule_property(ctx, doc, pairs, prop).is_some())
        }
    }
    Ok(true)
}

/// Whether `key` places a frame of `@keyframes`: `from`, `to` or a percentage.
fn is_frame_key(key: &str) -> bool {
    key.eq_ignore_ascii_case("from")
        || key.eq_ignore_ascii_case("to")
        || key.strip_suffix('%').is_some_and(|number| {
            number
                .parse::<f64>()
                .is_ok_and(|percent| (0.0..=100.0).contains(&percent))
        })
}

fn field<'a>(pairs: &'a [(String, ScriptValue)], name: &str) -> Option<&'a ScriptValue> {
    pairs.iter().find(|(key, _)| key == name).map(|(_, v)| v)
}

/// A property of a `CSSRule`, `None` when the rule has no such property.
#[must_use]
pub(crate) fn rule_property(
    ctx: &ScriptContext,
    doc: &Document,
    pairs: &[(String, ScriptValue)],
    prop: &str,
) -> Option<ScriptValue> {
    let edited = edited_text(ctx, doc, pairs);
    let text = match (&edited, field(pairs, TEXT_FIELD)) {
        (Some(text), _) => text.as_str(),
        (None, Some(ScriptValue::String(text))) => text,
        _ => return None,
    };
    let string = |value: &str| Some(ScriptValue::String(value.to_string().into()));
    let is_frame = field(pairs, FRAME_FIELD).is_some();
    if prop == "cssText" {
        return string(text);
    }
    let kind = if is_frame { 8.0 } else { rule_type(text) };
    if prop == "type" {
        return Some(ScriptValue::Number(kind));
    }
    let rule = RuleText::new(text);
    // The prelude of an at-rule after its name.
    let condition = || {
        let (_, rest) = rule
            .prelude
            .split_once(|ch: char| ch.is_whitespace() || ch == '(')?;
        let start = rule.prelude.len() - rest.len();
        let start = start - usize::from(rule.prelude[..start].ends_with('('));
        Some(rule.prelude[start..].trim())
    };
    let is_group = rule.body.is_some() && matches!(kind, 0.0 | 4.0 | 7.0 | 12.0);
    match prop {
        "selectorText" if kind == 1.0 => string(rule.prelude),
        "keyText" if is_frame => string(rule.prelude),
        "style" if matches!(kind, 1.0 | 5.0 | 6.0 | 8.0) => {
            Some(style_object(doc, &RuleAddress::of(pairs)?, rule.body?))
        }
        "name" if matches!(kind, 0.0 | 7.0) => string(condition().unwrap_or_default()),
        "conditionText" if matches!(kind, 0.0 | 4.0 | 12.0) => {
            string(condition().unwrap_or_default())
        }
        "media" if kind == 4.0 => Some(rule_media_object(
            doc,
            &RuleAddress::of(pairs)?,
            condition().unwrap_or_default(),
        )),
        "cssRules" | "rules" if is_group => {
            let max = doc.limits().max_css_rules;
            let address = RuleAddress::of(pairs)?;
            let key = ListKey::Rule(address.clone());
            Some(ctx.rule_lists.list(doc, key, || {
                split_rules(rule.body.unwrap_or_default(), max)
                    .iter()
                    .enumerate()
                    .map(|(at, inner)| rule_object(doc, &address.inside(at), inner, kind == 7.0))
                    .collect()
            }))
        }
        "parentRule" | "parentStyleSheet" => Some(ScriptValue::Null),
        _ => None,
    }
}

/// The `style` of a rule: its declarations by name.
fn style_object(doc: &Document, address: &RuleAddress, body: &str) -> ScriptValue {
    ScriptValue::Object(style_pairs(doc, address, body).into())
}

fn style_pairs(doc: &Document, address: &RuleAddress, body: &str) -> Vec<(String, ScriptValue)> {
    let declarations = split_declarations(body);
    let important: Vec<&str> = declarations
        .iter()
        .filter(|declaration| declaration.important)
        .map(|declaration| declaration.name.as_str())
        .collect();
    let mut pairs = vec![
        (
            "__lumen_kind".to_string(),
            ScriptValue::String("css_rule_style".into()),
        ),
        address.identity("style"),
        edits_now(doc),
        (
            IMPORTANT_FIELD.to_string(),
            ScriptValue::String(important.join(" ").into()),
        ),
    ];
    pairs.extend(declarations.into_iter().map(|declaration| {
        (
            declaration.name,
            ScriptValue::String(declaration.value.into()),
        )
    }));
    pairs
}

/// The fields a style object would have if it were read from its rule now.
fn edited_style(
    ctx: &ScriptContext,
    doc: &Document,
    pairs: &[(String, ScriptValue)],
) -> Option<Vec<(String, ScriptValue)>> {
    let text = edited_text(ctx, doc, pairs)?;
    Some(style_pairs(
        doc,
        &RuleAddress::of(pairs)?,
        RuleText::new(&text).body?,
    ))
}

/// The declarations of a rule's style, in order.
fn declarations(
    pairs: &[(String, ScriptValue)],
) -> impl Iterator<Item = &(String, ScriptValue)> + '_ {
    pairs
        .iter()
        .filter(|(name, _)| !name.starts_with("__lumen_"))
}

fn is_important(pairs: &[(String, ScriptValue)], name: &str) -> bool {
    matches!(field(pairs, IMPORTANT_FIELD), Some(ScriptValue::String(names))
        if names.split(' ').any(|important| important == name))
}

/// The CSS property a script names as `marginTop`, `WebkitTransform` or `margin-top`.
fn css_name(prop: &str) -> String {
    if prop.starts_with("--") {
        return prop.to_owned();
    }
    if prop == "cssFloat" {
        return "float".to_owned();
    }
    let mut name = String::with_capacity(prop.len() + 4);
    if prop.starts_with("webkit") && !prop.contains('-') {
        name.push('-');
    }
    for ch in prop.chars() {
        if ch.is_ascii_uppercase() {
            name.push('-');
        }
        name.push(ch.to_ascii_lowercase());
    }
    name
}

/// A property of the `style` of a rule: a CSS property (`color`, `marginTop`, `margin-top`), an
/// index, `length` or `cssText`. A CSS property the rule does not set is an empty string.
#[must_use]
pub(crate) fn style_property(
    ctx: &ScriptContext,
    doc: &Document,
    pairs: &[(String, ScriptValue)],
    prop: &str,
) -> Option<ScriptValue> {
    let edited = edited_style(ctx, doc, pairs);
    let pairs = edited.as_deref().unwrap_or(pairs);
    if prop == "length" {
        return Some(ScriptValue::Number(declarations(pairs).count() as f64));
    }
    if prop == "cssText" {
        let mut text = String::new();
        for (name, value) in declarations(pairs) {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(name);
            text.push_str(": ");
            text.push_str(&value.to_js_string());
            text.push_str(if is_important(pairs, name) {
                " !important;"
            } else {
                ";"
            });
        }
        return Some(ScriptValue::String(text.into()));
    }
    if let Ok(index) = prop.parse::<usize>() {
        return declarations(pairs)
            .nth(index)
            .map(|(name, _)| ScriptValue::String(name.clone().into()));
    }
    let name = css_name(prop);
    let set = declarations(pairs).find(|(known, _)| *known == name);
    set.map(|(_, value)| value.clone()).or_else(|| {
        lumen_css::is_known_property(&name).then(|| ScriptValue::String(String::new().into()))
    })
}

/// What a script writes as the value of a property. `null` is no value, which removes it.
pub(super) fn written_text(value: Option<&ScriptValue>) -> String {
    match value {
        None | Some(ScriptValue::Null) => String::new(),
        Some(value) => value.to_js_string(),
    }
}

/// Sets a declaration of the rule at `address`, or removes it when `value` is empty.
fn write_declaration(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    address: &RuleAddress,
    name: &str,
    value: &str,
    important: bool,
) -> Result<(), LumenError> {
    edit_rule(ctx, doc, address, |rule| {
        if value.trim().is_empty() {
            without_declaration(rule, name)
        } else {
            with_declaration(rule, name, value, important)
        }
    })
}

/// Writes a property of the `style` of a rule: `cssText` or a CSS property. Others are ignored.
pub(crate) fn set_style_property(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    pairs: &[(String, ScriptValue)],
    prop: &str,
    value: &ScriptValue,
) -> Result<(), LumenError> {
    let Some(address) = RuleAddress::of(pairs) else {
        return Ok(());
    };
    let text = written_text(Some(value));
    if prop == "cssText" {
        return edit_rule(ctx, doc, &address, |rule| with_declarations(rule, &text));
    }
    if matches!(prop, "length" | "parentRule") || prop.starts_with("__lumen_") {
        return Ok(());
    }
    write_declaration(ctx, doc, &address, &css_name(prop), &text, false)
}

/// Calls a method of the `style` of a rule, `None` when there is no such method.
pub(crate) fn call_style_method(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    pairs: &[(String, ScriptValue)],
    method: &str,
    args: &[ScriptValue],
) -> Result<Option<ScriptValue>, LumenError> {
    let edited = edited_style(ctx, doc, pairs);
    let pairs = edited.as_deref().unwrap_or(pairs);
    let argument = args
        .first()
        .map(ScriptValue::to_js_string)
        .unwrap_or_default();
    let name = if argument.starts_with("--") {
        argument.clone()
    } else {
        argument.to_ascii_lowercase()
    };
    let current = || {
        declarations(pairs)
            .find(|(known, _)| *known == name)
            .map(|(_, value)| value.to_js_string())
            .unwrap_or_default()
    };
    let text = match method {
        "getPropertyValue" => current(),
        "getPropertyPriority" if is_important(pairs, &name) => "important".to_string(),
        "getPropertyPriority" => String::new(),
        "item" => argument
            .parse::<usize>()
            .ok()
            .and_then(|index| declarations(pairs).nth(index))
            .map(|(name, _)| name.clone())
            .unwrap_or_default(),
        "removeProperty" => {
            let old = current();
            if let Some(address) = RuleAddress::of(pairs) {
                write_declaration(ctx, doc, &address, &name, "", false)?;
            }
            old
        }
        "setProperty" => {
            let priority = match args.get(2) {
                Some(ScriptValue::Undefined) => String::new(),
                priority => written_text(priority),
            };
            let important = priority.eq_ignore_ascii_case("important");
            if let (Some(address), true) = (
                RuleAddress::of(pairs),
                args.len() >= 2 && (important || priority.is_empty()),
            ) {
                let value = written_text(args.get(1));
                write_declaration(ctx, doc, &address, &name, &value, important)?;
            }
            return Ok(Some(ScriptValue::Undefined));
        }
        _ => return Ok(None),
    };
    Ok(Some(ScriptValue::String(text.into())))
}

const MEDIA_TAG: &str = "css_media_list";

/// The live `MediaList` of a `<style>` or `<link>` sheet.
fn sheet_media_object(node: NodeId) -> ScriptValue {
    ScriptValue::Object(
        vec![
            (
                "__lumen_kind".to_string(),
                ScriptValue::String(MEDIA_TAG.into()),
            ),
            (
                IDENTITY_KEY.to_string(),
                ScriptValue::String(format!("media_sheet {}", node.0).into()),
            ),
            (NODE_FIELD.to_string(), ScriptValue::Number(node.0 as f64)),
        ]
        .into(),
    )
}

/// The live `MediaList` of a `@media` rule.
fn rule_media_object(doc: &Document, address: &RuleAddress, query: &str) -> ScriptValue {
    ScriptValue::Object(
        vec![
            (
                "__lumen_kind".to_string(),
                ScriptValue::String(MEDIA_TAG.into()),
            ),
            address.identity("media_rule"),
            (
                TEXT_FIELD.to_string(),
                ScriptValue::String(query.to_string().into()),
            ),
            edits_now(doc),
        ]
        .into(),
    )
}

fn rule_condition_text(rule_text: &str) -> &str {
    let rule = RuleText::new(rule_text);
    let Some((_, rest)) = rule
        .prelude
        .split_once(|ch: char| ch.is_whitespace() || ch == '(')
    else {
        return "";
    };
    let start = rule.prelude.len() - rest.len();
    let start = start - usize::from(rule.prelude[..start].ends_with('('));
    rule.prelude[start..].trim()
}

fn current_media_text(
    ctx: &ScriptContext,
    doc: &Document,
    pairs: &[(String, ScriptValue)],
) -> String {
    if let Some(n) = host_usize_field(pairs, NODE_FIELD).and_then(|n| u32::try_from(n).ok()) {
        return doc
            .get_attribute(NodeId(n), "media")
            .unwrap_or_default()
            .to_owned();
    }
    if let Some(text) = edited_text(ctx, doc, pairs) {
        return rule_condition_text(&text).to_owned();
    }
    match field(pairs, TEXT_FIELD) {
        Some(ScriptValue::String(s)) => s.to_string(),
        _ => String::new(),
    }
}

fn media_parts(text: &str) -> Vec<String> {
    text.split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn write_media_text(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    pairs: &[(String, ScriptValue)],
    text: &str,
) -> Result<(), LumenError> {
    let trimmed = text.trim();
    if let Some(n) = host_usize_field(pairs, NODE_FIELD).and_then(|n| u32::try_from(n).ok()) {
        let node = NodeId(n);
        if trimmed.is_empty() {
            let _ = doc.remove_attribute(node, "media");
        } else {
            doc.set_attribute(node, "media", trimmed)?;
        }
        ctx.mark_dom_mutated();
        return Ok(());
    }
    if let Some(address) = RuleAddress::of(pairs) {
        let prelude = if trimmed.is_empty() {
            "@media".to_owned()
        } else {
            format!("@media {trimmed}")
        };
        edit_rule(ctx, doc, &address, |rule| {
            (rule_type(rule) == 4.0)
                .then(|| with_prelude(rule, &prelude))
                .flatten()
        })?;
    }
    Ok(())
}

/// Reads a property of a `MediaList` (`mediaText`, `length`, or numeric index).
#[must_use]
pub(crate) fn media_property(
    ctx: &ScriptContext,
    doc: &Document,
    pairs: &[(String, ScriptValue)],
    prop: &str,
) -> Option<ScriptValue> {
    let text = current_media_text(ctx, doc, pairs);
    match prop {
        "mediaText" => Some(ScriptValue::String(text.into())),
        "length" => Some(ScriptValue::Number(media_parts(&text).len() as f64)),
        _ => prop
            .parse::<usize>()
            .ok()
            .and_then(|idx| media_parts(&text).into_iter().nth(idx))
            .map(|part| ScriptValue::String(part.into())),
    }
}

/// Writes `mediaText` on a `MediaList`, updating the owning sheet or `@media` rule.
pub(crate) fn set_media_property(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    pairs: &[(String, ScriptValue)],
    prop: &str,
    value: &ScriptValue,
) -> Result<bool, LumenError> {
    if prop == "mediaText" {
        let text = written_text(Some(value));
        write_media_text(ctx, doc, pairs, &text)?;
        return Ok(true);
    }
    Ok(prop == "length" || prop.starts_with("__lumen_"))
}

/// Calls a method on a `MediaList` (`item`, `appendMedium`, `deleteMedium`, `toString`).
pub(crate) fn call_media_method(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    pairs: &[(String, ScriptValue)],
    method: &str,
    args: &[ScriptValue],
) -> Result<Option<ScriptValue>, LumenError> {
    let text = current_media_text(ctx, doc, pairs);
    match method {
        "toString" => Ok(Some(ScriptValue::String(text.into()))),
        "item" => {
            let idx = args.first().map_or(0.0, ScriptValue::to_number);
            let value = if idx >= 0.0 && idx.is_finite() {
                media_parts(&text)
                    .into_iter()
                    .nth(idx as usize)
                    .map_or(ScriptValue::Null, |part| ScriptValue::String(part.into()))
            } else {
                ScriptValue::Null
            };
            Ok(Some(value))
        }
        "appendMedium" => {
            let medium = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            let trimmed = medium.trim();
            if !trimmed.is_empty() {
                let mut parts = media_parts(&text);
                if !parts.iter().any(|p| p.eq_ignore_ascii_case(trimmed)) {
                    parts.push(trimmed.to_owned());
                    write_media_text(ctx, doc, pairs, &parts.join(", "))?;
                }
            }
            Ok(Some(ScriptValue::Undefined))
        }
        "deleteMedium" => {
            let medium = args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default();
            let trimmed = medium.trim();
            if !trimmed.is_empty() {
                let mut parts = media_parts(&text);
                let before = parts.len();
                parts.retain(|p| !p.eq_ignore_ascii_case(trimmed));
                if parts.len() != before {
                    write_media_text(ctx, doc, pairs, &parts.join(", "))?;
                }
            }
            Ok(Some(ScriptValue::Undefined))
        }
        _ => Ok(None),
    }
}

fn is_link(doc: &Document, node: NodeId) -> bool {
    doc.tag_name(node)
        .is_some_and(|tag| tag.eq_ignore_ascii_case("link"))
}

/// Whether the linked sheet at `href` has the origin of the document. A document without a
/// network origin, such as a local file, may read the sheets it links by a relative address.
fn is_own_origin(ctx: &ScriptContext, href: &str) -> bool {
    let network = |url: &Url| matches!(url.scheme(), "http" | "https");
    let href = href.trim();
    let location = Url::parse(ctx.location_href(), None).ok().filter(network);
    match (
        Url::parse(ctx.origin(), None).ok().filter(network),
        location,
    ) {
        (Some(origin), Some(location)) => Url::parse(href, Some(&location))
            .is_ok_and(|sheet| network(&sheet) && sheet.origin() == origin.origin()),
        (None, None) => {
            !href.starts_with("//") && !href.contains('\\') && Url::parse(href, None).is_err()
        }
        // The document is kept apart from its own address, as a sandboxed frame is.
        _ => false,
    }
}

/// Whether scripts may read the rules of the sheet of `node`.
fn is_readable(ctx: &ScriptContext, doc: &Document, node: NodeId) -> bool {
    if !is_link(doc, node) {
        return true;
    }
    let href = doc.get_attribute(node, "href").unwrap_or_default().trim();
    is_own_origin(ctx, href)
        && !ctx
            .linked_sheet_text(href)
            .is_some_and(|css| css.starts_with(REDIRECTED_SHEET_MARK))
}

fn origin_error() -> LumenError {
    record(
        ErrorTier::Low,
        Subsystem::Script,
        "CSSOM_ORIGIN_DENIED",
        "the rules of a stylesheet of another origin cannot be accessed",
    )
}

/// The rules of the sheet of `node`, which is readable, as text. A linked sheet that did not
/// load has none.
fn sheet_rule_texts(ctx: &ScriptContext, doc: &Document, node: NodeId) -> Vec<String> {
    if let Some(rules) = doc.changed_sheet_rules(node) {
        return rules.to_vec();
    }
    let max = doc.limits().max_css_rules;
    if !is_link(doc, node) {
        return split_rules(&doc.style_text(node), max);
    }
    let href = doc.get_attribute(node, "href").unwrap_or_default().trim();
    ctx.linked_sheet_text(href)
        .map_or_else(Vec::new, |css| split_rules(css, max))
}

/// `sheet.cssRules`, bounded by the document's `max_css_rules` budget.
fn sheet_rule_list(
    ctx: &ScriptContext,
    doc: &Document,
    node: NodeId,
) -> Result<ScriptValue, LumenError> {
    if !is_readable(ctx, doc, node) {
        return if doc.get_attribute(node, "crossorigin").is_some() {
            Ok(ScriptValue::Array(JsArray::from(Vec::new())))
        } else {
            Err(origin_error())
        };
    }
    let source = ctx.rule_lists.source(doc, node);
    Ok(ctx.rule_lists.list(doc, ListKey::Sheet(node), || {
        let ids = doc.changed_sheet_rule_ids(node);
        sheet_rule_texts(ctx, doc, node)
            .iter()
            .enumerate()
            .map(|(at, text)| {
                let address = RuleAddress {
                    node,
                    source,
                    id: ids.and_then(|ids| ids.get(at)).copied().unwrap_or(at),
                    path: Vec::new(),
                };
                rule_object(doc, &address, text, false)
            })
            .collect()
    }))
}

/// A property of a sheet object, `None` when `pairs` is not a sheet.
///
/// # Errors
///
/// A `SecurityError` when a script reads the rules of a sheet of another origin.
pub(crate) fn sheet_property(
    ctx: &ScriptContext,
    doc: &Document,
    pairs: &[(String, ScriptValue)],
    prop: &str,
) -> Result<Option<ScriptValue>, LumenError> {
    let Some(node) = sheet_node(pairs) else {
        return Ok(None);
    };
    let value = match prop {
        "cssRules" | "rules" => sheet_rule_list(ctx, doc, node)?,
        "ownerNode" => ScriptValue::Element(node),
        "type" => ScriptValue::String("text/css".into()),
        "disabled" => ScriptValue::Bool(false),
        "href" if is_link(doc, node) => doc
            .get_attribute(node, "href")
            .map_or(ScriptValue::Null, |h| {
                ScriptValue::String(h.to_string().into())
            }),
        "href" | "title" | "parentStyleSheet" | "ownerRule" => ScriptValue::Null,
        "media" => sheet_media_object(node),
        _ => return Ok(None),
    };
    Ok(Some(value))
}

/// Gives the sheet of `node` a list of rules that scripts can change, and returns its length.
fn own_rules(ctx: &ScriptContext, doc: &mut Document, node: NodeId) -> Result<usize, LumenError> {
    if let Some(rules) = doc.changed_sheet_rules(node) {
        return Ok(rules.len());
    }
    if !is_readable(ctx, doc, node) {
        return Err(origin_error());
    }
    let rules = sheet_rule_texts(ctx, doc, node);
    let count = rules.len();
    doc.set_sheet_rules(node, rules)?;
    Ok(count)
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
    ctx: &mut ScriptContext,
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
                    None | Some(ScriptValue::Undefined) => own_rules(ctx, doc, node)?,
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
            if index > own_rules(ctx, doc, node)? {
                return Err(index_error(index as f64));
            }
            let inserted = doc.insert_sheet_rule(node, index, rule.trim())?;
            ctx.mark_dom_mutated();
            Ok(Some(if method == "addRule" {
                ScriptValue::Number(-1.0)
            } else {
                ScriptValue::Number(inserted as f64)
            }))
        }
        "deleteRule" | "removeRule" => {
            let index = index_arg(0)?;
            if index >= own_rules(ctx, doc, node)? {
                return Err(index_error(index as f64));
            }
            doc.delete_sheet_rule(node, index)?;
            ctx.mark_dom_mutated();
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
