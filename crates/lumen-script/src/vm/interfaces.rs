//! DOM interface objects beyond the core ones (`SVGElement`, `Text`, `ShadowRoot`, ...).
//!
//! Each is a global constructor whose `prototype` inherits from its parent interface, so pages
//! can read and patch `X.prototype` as they do in browsers. Polyfills and frameworks walk such
//! lists at startup (`window[name].prototype`), and a missing one stops the whole script.
//! Instances are not tagged with these interfaces: `instanceof` answers for the core ones.
use std::collections::{HashMap, HashSet};

use super::{HostBuiltin, HostFnIds};

/// The interface a listed one inherits from.
#[derive(Debug, Clone, Copy)]
enum Parent {
    Element,
    HtmlElement,
    CharacterData,
    DocumentFragment,
    /// `Node`.
    Node,
    /// `EventTarget`.
    EventTarget,
    /// Another interface of this list, declared before it.
    Listed(&'static str),
    /// No DOM parent: a plain constructor.
    None,
}

const INTERFACES: &[(&str, Parent)] = &[
    ("SVGElement", Parent::Element),
    ("HTMLCanvasElement", Parent::HtmlElement),
    ("HTMLMediaElement", Parent::HtmlElement),
    ("HTMLTemplateElement", Parent::HtmlElement),
    ("HTMLUnknownElement", Parent::HtmlElement),
    ("Text", Parent::CharacterData),
    ("Comment", Parent::CharacterData),
    ("CDATASection", Parent::Listed("Text")),
    ("ProcessingInstruction", Parent::CharacterData),
    ("DocumentType", Parent::Node),
    ("ShadowRoot", Parent::DocumentFragment),
    ("Window", Parent::EventTarget),
    ("AbortSignal", Parent::EventTarget),
    ("History", Parent::None),
    ("CSSStyleSheet", Parent::None),
    ("File", Parent::None),
];

/// The registered interfaces: their global names, their prototype parents, and which of them
/// descend from `Node` (their prototypes resolve the native node and element methods).
pub(super) struct Interfaces {
    pub(super) globals: Vec<(&'static str, usize)>,
    pub(super) prototype_parents: Vec<(usize, usize)>,
    pub(super) node_interfaces: HashSet<usize>,
}

/// Registers a constructor for every listed interface.
pub(super) fn register(
    reg_host: &mut impl FnMut(HostBuiltin) -> usize,
    host_fns: &HostFnIds,
) -> Interfaces {
    let mut ids: HashMap<&'static str, usize> = HashMap::new();
    let mut registered = Interfaces {
        globals: Vec::with_capacity(INTERFACES.len()),
        prototype_parents: Vec::new(),
        node_interfaces: HashSet::new(),
    };
    for &(name, parent) in INTERFACES {
        let id = reg_host(HostBuiltin::Object);
        ids.insert(name, id);
        registered.globals.push((name, id));
        let (parent_id, is_node) = match parent {
            Parent::Element => (Some(host_fns.element), true),
            Parent::HtmlElement => (Some(host_fns.html_element), true),
            Parent::CharacterData => (Some(host_fns.character_data), true),
            Parent::DocumentFragment => (Some(host_fns.document_fragment), true),
            Parent::Node => (Some(host_fns.node), true),
            Parent::EventTarget => (Some(host_fns.event_target), false),
            Parent::Listed(other) => {
                let other_id = ids.get(other).copied();
                let other_is_node =
                    other_id.is_some_and(|id| registered.node_interfaces.contains(&id));
                (other_id, other_is_node)
            }
            Parent::None => (None, false),
        };
        if let Some(parent_id) = parent_id {
            registered.prototype_parents.push((id, parent_id));
        }
        if is_node {
            registered.node_interfaces.insert(id);
        }
    }
    registered
}

#[cfg(test)]
mod tests {
    use lumen_dom::Document;
    use lumen_limits::ResourceLimits;

    use crate::{ScriptContext, ScriptValue};

    #[test]
    fn interface_objects_exist_and_inherit_from_their_parents() {
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let mut ctx = ScriptContext::new(limits);
        let value = ctx
            .eval_script(
                &mut doc,
                "var names = ['SVGElement', 'Text', 'Comment', 'CDATASection', \
                 'ProcessingInstruction', 'ShadowRoot', 'Window', 'HTMLTemplateElement']; \
                 var missing = names.filter(function (n) { return typeof window[n] !== 'function'; }); \
                 [missing.length, \
                  Object.getPrototypeOf(Text.prototype) === CharacterData.prototype, \
                  Object.getPrototypeOf(CDATASection.prototype) === Text.prototype, \
                  Object.getPrototypeOf(SVGElement.prototype) === Element.prototype, \
                  typeof SVGElement.prototype.getAttribute, \
                  typeof NodeFilter.SHOW_ALL].join();",
            )
            .unwrap();
        assert_eq!(
            value,
            ScriptValue::String("0,true,true,true,function,number".into())
        );
    }
}
