//! Values scripts give to the DOM where it takes text: objects convert with their own `toString`,
//! as anywhere else in the language.

use super::coercion::Hint;
use super::{host_object_tag, EvalAbort, EventRuntimeState, ScriptContext, ScriptValue};
use lumen_dom::{Document, NodeId, NodeKind};
use lumen_limits::BudgetCounter;

/// Whether the property `key` of `object` holds text. Others keep the objects put in them.
fn takes_text(doc: &Document, object: &ScriptValue, key: &str) -> bool {
    match object {
        ScriptValue::Element(node) => node_takes_text(doc, *node, key),
        ScriptValue::Object(pairs) => matches!(
            host_object_tag(pairs),
            Some("style" | "dataset" | "css_rule" | "css_rule_style")
        ),
        _ => false,
    }
}

fn node_takes_text(doc: &Document, node: NodeId, key: &str) -> bool {
    match doc.node(node).map(|node| &node.kind) {
        Some(NodeKind::Text(_) | NodeKind::Comment(_)) => {
            matches!(key, "data" | "nodeValue" | "textContent")
        }
        Some(NodeKind::Element(_)) => {
            let everywhere = matches!(
                key,
                "id" | "className"
                    | "title"
                    | "lang"
                    | "dir"
                    | "textContent"
                    | "innerText"
                    | "innerHTML"
                    | "outerHTML"
            );
            // Custom elements use the other names for properties of their own.
            let is_custom = doc.tag_name(node).is_some_and(|tag| tag.contains('-'));
            everywhere
                || (!is_custom
                    && matches!(
                        key,
                        "src"
                            | "srcset"
                            | "sizes"
                            | "href"
                            | "rel"
                            | "alt"
                            | "name"
                            | "type"
                            | "value"
                            | "placeholder"
                            | "htmlFor"
                            | "content"
                            | "action"
                            | "method"
                            | "target"
                            | "media"
                    ))
        }
        _ => false,
    }
}

/// Which arguments of `method` are text; the bits of the result stand for them.
fn text_arguments(receiver: &ScriptValue, method: &str) -> u32 {
    const ALL: u32 = u32::MAX;
    match receiver {
        ScriptValue::Element(_) => match method {
            "setAttribute" | "insertAdjacentHTML" | "insertAdjacentText" => 0b11,
            "setAttributeNS" => 0b110,
            "getAttribute" | "hasAttribute" | "removeAttribute" | "toggleAttribute"
            | "querySelector" | "querySelectorAll" | "closest" | "matches" | "appendData" => 1,
            "getAttributeNS" | "hasAttributeNS" | "removeAttributeNS" | "insertData" => 0b10,
            "replaceData" => 0b100,
            "append" | "prepend" | "before" | "after" | "replaceWith" | "replaceChildren" => ALL,
            _ => 0,
        },
        ScriptValue::Object(pairs) => match (host_object_tag(pairs), method) {
            (
                Some("document"),
                "createTextNode"
                | "createComment"
                | "createElement"
                | "getElementById"
                | "querySelector"
                | "querySelectorAll"
                | "getElementsByTagName"
                | "getElementsByClassName",
            ) => 1,
            (Some("document"), "write" | "writeln" | "append" | "prepend") => ALL,
            (Some("classList" | "relList"), _) => ALL,
            (Some("style" | "css_rule_style"), "setProperty") => 0b11,
            (Some("storage"), "setItem") => 0b11,
            (Some("storage"), "getItem" | "removeItem") => 1,
            _ => 0,
        },
        _ => 0,
    }
}

impl ScriptContext {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn dom_property_text(
        &mut self,
        doc: &mut Document,
        object: &ScriptValue,
        key: &str,
        value: ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        if !self.converts_through_methods(&value) || !takes_text(doc, object, key) {
            return Ok(value);
        }
        self.to_primitive(doc, value, Hint::String, fuel, depth, event)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn dom_method_text(
        &mut self,
        doc: &mut Document,
        receiver: &ScriptValue,
        method: &str,
        mut args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<Vec<ScriptValue>, EvalAbort> {
        if !args.iter().any(|arg| self.converts_through_methods(arg)) {
            return Ok(args);
        }
        let textual = text_arguments(receiver, method);
        for (index, arg) in args.iter_mut().enumerate() {
            if textual & (1 << index.min(31)) != 0 && self.converts_through_methods(arg) {
                let value = std::mem::replace(arg, ScriptValue::Undefined);
                let hint = Hint::String;
                *arg = self.to_primitive(doc, value, hint, fuel, depth, event.as_deref_mut())?;
            }
        }
        Ok(args)
    }
}
