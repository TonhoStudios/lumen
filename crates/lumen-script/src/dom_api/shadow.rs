//! Shadow DOM for scripts: `attachShadow`, `shadowRoot`, the members of a `ShadowRoot`,
//! `getRootNode`, and slot assignment (`assignedSlot`, `assignedNodes`, `assignedElements`).
//!
//! The tree itself lives in `lumen-dom` (`Document::attach_shadow` and friends); a shadow root
//! is a document fragment to scripts, with `ShadowRoot.prototype`.
use lumen_dom::{Document, NodeId, NodeKind};
use lumen_error::{record, ErrorTier, LumenError, Subsystem};

use crate::vm::{ScriptContext, ScriptValue};

use super::node_or_document;

/// Elements that accept a shadow root besides autonomous custom elements (per the DOM spec).
const SHADOW_CAPABLE_TAGS: &[&str] = &[
    "article",
    "aside",
    "blockquote",
    "body",
    "div",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "main",
    "nav",
    "p",
    "section",
    "span",
];

/// Shadow DOM properties of a node, or `None` when `prop` is not one of them here.
pub(super) fn shadow_property(
    ctx: &ScriptContext,
    doc: &Document,
    node_id: NodeId,
    prop: &str,
) -> Option<ScriptValue> {
    if doc.is_shadow_root(node_id) {
        let value = match prop {
            "host" => doc
                .shadow_host(node_id)
                .map_or(ScriptValue::Null, ScriptValue::Element),
            "mode" => ScriptValue::String(
                (if ctx.is_closed_shadow_root(node_id) {
                    "closed"
                } else {
                    "open"
                }
                .to_string())
                .into(),
            ),
            "delegatesFocus" | "clonable" | "serializable" => ScriptValue::Bool(false),
            "slotAssignment" => ScriptValue::String("named".into()),
            "activeElement" => ScriptValue::Null,
            _ => return None,
        };
        return Some(value);
    }
    match prop {
        "shadowRoot" if doc.tag_name(node_id).is_some() => Some(
            doc.shadow_root(node_id)
                .filter(|&root| !ctx.is_closed_shadow_root(root))
                .map_or(ScriptValue::Null, ScriptValue::Element),
        ),
        "assignedSlot" => Some(
            assigned_slot(doc, node_id)
                .filter(|&slot| !ctx.is_closed_shadow_root(doc.tree_root(slot)))
                .map_or(ScriptValue::Null, ScriptValue::Element),
        ),
        _ => None,
    }
}

/// Shadow DOM methods of a node, or `Ok(None)` when `method` is not one of them here.
pub(super) fn shadow_method(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    node_id: NodeId,
    method: &str,
    args: &[ScriptValue],
) -> Result<Option<ScriptValue>, LumenError> {
    let value = match method {
        "attachShadow" => attach_shadow(ctx, doc, node_id, args)?,
        "getRootNode" => {
            let composed = match args.first() {
                Some(options @ (ScriptValue::Object(_) | ScriptValue::ObjectRef(_))) => {
                    ctx.get_member_value(doc, options, "composed")?.is_truthy()
                }
                _ => false,
            };
            root_node(doc, node_id, composed)
        }
        "assignedNodes" | "assignedElements" => {
            if doc.tag_name(node_id) != Some("slot") {
                let tag = doc.tag_name(node_id).unwrap_or("node");
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    format!(
                        "HTMLSlotElement.prototype.{method} called on a non-<slot> element (<{tag}>)"
                    ),
                ));
            }
            let flatten = match args.first() {
                Some(options @ (ScriptValue::Object(_) | ScriptValue::ObjectRef(_))) => {
                    ctx.get_member_value(doc, options, "flatten")?.is_truthy()
                }
                _ => false,
            };
            let mut nodes = slot_assigned_nodes(doc, node_id, flatten);
            if method == "assignedElements" {
                nodes.retain(|&id| doc.tag_name(id).is_some());
            }
            ScriptValue::Array(nodes.into_iter().map(ScriptValue::Element).collect())
        }
        _ => return Ok(None),
    };
    Ok(Some(value))
}

fn attach_shadow(
    ctx: &mut ScriptContext,
    doc: &mut Document,
    host: NodeId,
    args: &[ScriptValue],
) -> Result<ScriptValue, LumenError> {
    let mode = match args.first() {
        Some(init @ (ScriptValue::Object(_) | ScriptValue::ObjectRef(_))) => {
            ctx.get_member_value(doc, init, "mode")?.to_js_string()
        }
        _ => String::new(),
    };
    if mode != "open" && mode != "closed" {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_TYPE_ERROR",
            format!(
                "attachShadow needs {{ mode: \"open\" }} or {{ mode: \"closed\" }}, got mode \
                 \"{mode}\""
            ),
        ));
    }
    let tag = doc.tag_name(host).unwrap_or("").to_string();
    if !(tag.contains('-') || SHADOW_CAPABLE_TAGS.contains(&tag.as_str())) {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_TYPE_ERROR",
            format!("NotSupportedError: attachShadow is not supported on <{tag}>"),
        ));
    }
    if doc.shadow_root(host).is_some() {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_TYPE_ERROR",
            format!("NotSupportedError: <{tag}> already has a shadow root"),
        ));
    }
    let root = doc.attach_shadow(host)?;
    ctx.register_document_fragment(root)?;
    if mode == "closed" {
        ctx.mark_closed_shadow_root(root);
    }
    ctx.mark_dom_mutated();
    Ok(ScriptValue::Element(root))
}

/// `node.getRootNode({ composed })`: the document, a shadow root, or the top of a detached
/// subtree; with `composed`, shadow roots are left for their hosts' roots.
fn root_node(doc: &Document, node_id: NodeId, composed: bool) -> ScriptValue {
    let mut root = doc.tree_root(node_id);
    if composed {
        for _ in 0..doc.node_count() {
            match doc.shadow_host(root) {
                Some(host) => root = doc.tree_root(host),
                None => break,
            }
        }
    }
    node_or_document(doc, root)
}

/// The slot a light child of a shadow host is assigned to.
fn assigned_slot(doc: &Document, node_id: NodeId) -> Option<NodeId> {
    let host = doc.node(node_id)?.parent?;
    let root = doc.shadow_root(host)?;
    doc.descendants(root).into_iter().find(|&id| {
        doc.tag_name(id) == Some("slot") && doc.assigned_nodes(host, id).contains(&node_id)
    })
}

/// `slot.assignedNodes({ flatten })`: the host's light children assigned to the slot; with
/// `flatten`, slots among them are replaced by their own assigned nodes, and an empty result
/// falls back to the slot's children.
fn slot_assigned_nodes(doc: &Document, slot: NodeId, flatten: bool) -> Vec<NodeId> {
    let Some(host) = doc.shadow_host(doc.tree_root(slot)) else {
        return Vec::new();
    };
    let assigned = doc.assigned_nodes(host, slot);
    if !flatten {
        return assigned;
    }
    let source = if assigned.is_empty() {
        doc.children(slot)
            .into_iter()
            .filter(|&id| !matches!(doc.node(id).map(|n| &n.kind), Some(NodeKind::Comment(_))))
            .collect()
    } else {
        assigned
    };
    let mut out = Vec::new();
    for id in source {
        let inner_host = if doc.tag_name(id) == Some("slot") {
            doc.shadow_host(doc.tree_root(id))
        } else {
            None
        };
        match inner_host {
            Some(inner_host) => out.extend(doc.assigned_nodes(inner_host, id)),
            None => out.push(id),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use lumen_dom::Document;
    use lumen_limits::ResourceLimits;

    use crate::{ScriptContext, ScriptValue};

    fn run(source: &str) -> ScriptValue {
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let root = doc.root();
        let html = doc.create_element("html", &[]).unwrap();
        doc.append_child(root, html).unwrap();
        let body = doc.create_element("body", &[]).unwrap();
        doc.append_child(html, body).unwrap();
        let mut ctx = ScriptContext::new(limits);
        ctx.eval_script(&mut doc, source).unwrap()
    }

    #[test]
    fn attach_shadow_gives_a_connected_shadow_root_behind_its_host() {
        let value = run("var host = document.createElement('x-card'); \
             document.body.appendChild(host); \
             var light = document.createElement('span'); light.slot = 'a'; \
             light.setAttribute('slot', 'a'); host.appendChild(light); \
             var root = host.attachShadow({ mode: 'open' }); \
             root.innerHTML = '<div id=\"in\"><slot name=\"a\"></slot></div>'; \
             var inner = root.querySelector('#in'); var slot = root.querySelector('slot'); \
             var again; try { host.attachShadow({ mode: 'open' }); again = 'no error'; } \
             catch (e) { again = 'error'; } \
             [host.shadowRoot === root, root.host === host, root.mode, \
              root instanceof ShadowRoot, root instanceof DocumentFragment, \
              root instanceof HTMLElement, root.nodeType, inner.isConnected, \
              inner.getRootNode() === root, inner.getRootNode({ composed: true }) === document, \
              document.querySelector('#in') === null, host.childNodes.length, \
              light.assignedSlot === slot, slot.assignedNodes().length, again, \
              'attachShadow' in Element.prototype].join();");
        assert_eq!(
            value,
            ScriptValue::String(
                ("true,true,open,true,true,false,11,true,true,true,true,1,true,1,error,true"
                    .to_string())
                .into()
            )
        );
    }

    #[test]
    fn closed_shadow_roots_are_hidden_and_unsupported_hosts_refused() {
        let value = run("var host = document.createElement('div'); \
             var root = host.attachShadow({ mode: 'closed' }); \
             var input = document.createElement('input'), refused; \
             try { input.attachShadow({ mode: 'open' }); refused = false; } \
             catch (e) { refused = String(e.message).indexOf('NotSupportedError') >= 0; } \
             [host.shadowRoot, root.mode, root.host === host, refused].join();");
        assert_eq!(value, ScriptValue::String(",closed,true,true".into()));
    }
}
