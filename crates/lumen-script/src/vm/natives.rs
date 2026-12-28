//! Lookup of native methods read as values (`[].map`, `Node.prototype.contains`, ...).

use super::*;

impl ScriptContext {
    pub(super) fn native_array_method(&self, name: &str) -> Option<ScriptValue> {
        self.array_methods
            .get(name)
            .copied()
            .map(ScriptValue::Function)
    }

    /// The method of `Array.prototype` that `array` has: only some of them for a `NodeList`, an
    /// `HTMLCollection` or `arguments`, which look like arrays but are not.
    pub(super) fn array_native_method(&self, array: &JsArray, name: &str) -> Option<ScriptValue> {
        let has = match array.kind() {
            ArrayKind::Array => true,
            _ if matches!(name, "toString" | "toLocaleString") => true,
            ArrayKind::NodeList => matches!(name, "forEach" | "keys" | "values" | "entries"),
            _ => false,
        };
        has.then(|| self.native_array_method(name)).flatten()
    }

    /// A `Map` (`set: false`) or `Set` (`set: true`) method as a function value.
    pub(crate) fn collection_method(&self, name: &str, kind: Collection) -> Option<ScriptValue> {
        self.collection_methods
            .get(name)
            .filter(|_| kind.has_method(name))
            .copied()
            .map(ScriptValue::Function)
    }

    /// A native method of the host class `class` or of one it descends from.
    pub(crate) fn host_class_method(&self, class: usize, name: &str) -> Option<ScriptValue> {
        let mut current = Some(class);
        for _ in 0..8 {
            let id = current?;
            let methods = self.host_class_methods.get(&id);
            if let Some(&method) = methods.and_then(|methods| methods.get(name)) {
                return Some(ScriptValue::Function(method));
            }
            current = self.prototype_parent(id);
        }
        None
    }

    pub(crate) fn native_node_method(&self, name: &str) -> Option<ScriptValue> {
        self.node_methods
            .get(name)
            .copied()
            .map(ScriptValue::Function)
    }

    /// The core DOM interface a node interface descends from, following prototype parents
    /// (`ShadowRoot` → `DocumentFragment`, `Text` → `CharacterData`, `SVGElement` → `Element`).
    pub(super) fn core_node_interface(&self, fn_id: usize) -> usize {
        let core = [
            self.host_fns.element,
            self.host_fns.html_element,
            self.host_fns.document,
            self.host_fns.document_fragment,
            self.host_fns.character_data,
            self.host_fns.node,
        ];
        let mut current = fn_id;
        for _ in 0..=self.limits.max_script_call_depth {
            if core.contains(&current) {
                return current;
            }
            match self.prototype_parent(current) {
                Some(parent) => current = parent,
                None => break,
            }
        }
        // A class that does not reach a DOM interface (rare): treat it as an element.
        self.host_fns.element
    }

    /// A built-in method that instances of the node interface `fn_id` have. Element methods
    /// (`getAttribute`, `matches`, ...) belong to elements only: a polyfill that checks
    /// `fragment.getAttribute` before calling it must see `undefined` on fragments and text.
    pub(crate) fn interface_native_method(&self, fn_id: usize, name: &str) -> Option<ScriptValue> {
        if let Some(native) = self.host_class_method(fn_id, name) {
            return Some(native);
        }
        if let Some(native) = self.native_node_method(name) {
            return Some(native);
        }
        let core = self.core_node_interface(fn_id);
        if core == self.host_fns.element || core == self.host_fns.html_element {
            return self.native_element_method(name);
        }
        if core == self.host_fns.document {
            return self.native_document_method(name);
        }
        let shared = matches!(
            name,
            "cloneNode"
                | "replaceChild"
                | "getRootNode"
                | "addEventListener"
                | "removeEventListener"
                | "dispatchEvent"
        );
        let allowed = shared
            || (core == self.host_fns.document_fragment
                && matches!(name, "querySelector" | "querySelectorAll"))
            || (core == self.host_fns.character_data && name == "remove");
        if allowed {
            self.native_element_method(name)
        } else {
            None
        }
    }

    /// Resolves an element-level method as a function value (`Element.prototype.x`).
    pub(crate) fn native_element_method(&self, name: &str) -> Option<ScriptValue> {
        if !crate::dom_api::ELEMENT_PROTOTYPE_METHODS.contains(&name) {
            return None;
        }
        self.dom_methods
            .get(name)
            .copied()
            .map(ScriptValue::Function)
    }

    /// Resolves a document-level method as a function value (`Document.prototype.x`).
    pub(crate) fn native_document_method(&self, name: &str) -> Option<ScriptValue> {
        if !crate::dom_api::DOCUMENT_PROTOTYPE_METHODS.contains(&name) {
            if is_only_of_elements(name) {
                return None;
            }
            return self.native_element_method(name);
        }
        self.dom_methods
            .get(name)
            .copied()
            .map(ScriptValue::Function)
    }

    pub(crate) fn reflect_method(&self, name: &str) -> Option<ScriptValue> {
        self.reflect_methods
            .get(name)
            .copied()
            .map(ScriptValue::Function)
    }

    pub(crate) fn console_method(&self, name: &str) -> Option<ScriptValue> {
        self.console_methods
            .get(name)
            .copied()
            .map(ScriptValue::Function)
    }

    pub(crate) fn math_method(&self, name: &str) -> Option<ScriptValue> {
        self.math_methods
            .get(name)
            .copied()
            .map(ScriptValue::Function)
    }

    /// `next`, `return` or `throw` of an iterator or generator as a function value.
    pub(crate) fn iterator_method(&self, name: &str) -> Option<ScriptValue> {
        self.this_methods
            .get(name)
            .filter(|_| matches!(name, "next" | "return" | "throw"))
            .copied()
            .map(ScriptValue::Function)
    }

    pub(crate) fn history_method(&self, name: &str) -> Option<ScriptValue> {
        self.history_methods
            .iter()
            .find(|(method, _)| *method == name)
            .map(|(_, id)| ScriptValue::Function(*id))
    }
}

/// Native methods read as values from promises, numbers and booleans.
pub(super) const THIS_METHODS: &[&str] = &[
    "now",
    "mark",
    "measure",
    "getEntries",
    "getEntriesByName",
    "getEntriesByType",
    "clearMarks",
    "clearMeasures",
    "next",
    "return",
    "throw",
    "then",
    "catch",
    "finally",
    "toFixed",
    "toPrecision",
    "toExponential",
    "toLocaleString",
    "toString",
    "valueOf",
    "addListener",
    "removeListener",
    "addEventListener",
    "removeEventListener",
    "dispatchEvent",
];

/// Methods of `Map`, `Set`, `WeakMap` and `WeakSet` (`add` is `Set`'s, `get`/`set` are `Map`'s).
pub(super) const COLLECTION_METHODS: [&str; 10] = [
    "get", "set", "has", "delete", "clear", "forEach", "keys", "values", "entries", "add",
];

/// Whether documents lack the element method `name`, which pages test for to tell them apart.
fn is_only_of_elements(name: &str) -> bool {
    name.contains("Attribute")
        || name.starts_with("insertAdjacent")
        || name.starts_with("scroll")
        || name.ends_with("PointerCapture")
        || matches!(
            name,
            "after"
                | "animate"
                | "attachShadow"
                | "before"
                | "blur"
                | "click"
                | "closest"
                | "focus"
                | "getBoundingClientRect"
                | "getClientRects"
                | "matches"
                | "remove"
                | "replaceWith"
                | "requestFullscreen"
        )
}
