//! `insertAdjacentHTML`, `insertAdjacentElement` and `insertAdjacentText`.

use lumen_dom::{Document, NodeId};
use lumen_error::{record, ErrorTier, LumenError, Subsystem};

use super::{call_element_method, direct_child_nodes, set_element_inner_html};
use crate::{ScriptContext, ScriptValue};

pub(super) fn call(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    node_id: NodeId,
    method: &str,
    args: &[ScriptValue],
) -> Result<ScriptValue, LumenError> {
    let position = args
        .first()
        .map(ScriptValue::to_js_string)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let parent = doc.node(node_id).and_then(|node| node.parent);
    let (target, reference) = match position.as_str() {
        "afterbegin" => (
            Some(node_id),
            direct_child_nodes(doc, node_id).first().copied(),
        ),
        "beforeend" => (Some(node_id), None),
        "beforebegin" => (parent, Some(node_id)),
        "afterend" => (
            parent,
            parent.and_then(|parent| {
                direct_child_nodes(doc, parent)
                    .into_iter()
                    .skip_while(|&sibling| sibling != node_id)
                    .nth(1)
            }),
        ),
        _ => {
            return Err(type_error(format!(
                "{method}: position must be beforebegin, afterbegin, beforeend or afterend, \
                 not '{position}'"
            )))
        }
    };
    let Some(target) = target else {
        if method == "insertAdjacentHTML" {
            return Err(type_error(format!(
                "{method} '{position}': the element has no parent"
            )));
        }
        return Ok(ScriptValue::Null);
    };
    let value = args.get(1);
    let (nodes, result) = match method {
        "insertAdjacentElement" => {
            let Some(&ScriptValue::Element(child)) = value else {
                return Err(type_error(format!("{method} expects an Element")));
            };
            (vec![child], ScriptValue::Element(child))
        }
        "insertAdjacentText" => {
            let text = value.map(ScriptValue::to_js_string).unwrap_or_default();
            (vec![doc.create_text(&text)?], ScriptValue::Undefined)
        }
        _ => {
            // The markup is parsed in a detached element like the one that will hold it.
            let tag = match doc.tag_name(target) {
                Some("html") | None => "body",
                Some(tag) => tag,
            }
            .to_string();
            let holder = doc.create_element(&tag, &[])?;
            let markup = value.map(ScriptValue::to_js_string).unwrap_or_default();
            set_element_inner_html(ctx, doc, holder, &markup)?;
            (direct_child_nodes(doc, holder), ScriptValue::Undefined)
        }
    };
    for child in nodes {
        let call_args = vec![
            ScriptValue::Element(child),
            reference.map_or(ScriptValue::Null, ScriptValue::Element),
        ];
        call_element_method(ctx, doc, target, "insertBefore", call_args)?;
    }
    Ok(result)
}

fn type_error(message: String) -> LumenError {
    record(
        ErrorTier::Medium,
        Subsystem::Script,
        "SCRIPT_TYPE_ERROR",
        message,
    )
}
