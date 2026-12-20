//! Primitive values in an object (`Object("text")`, `new Number(1)`, `Object(symbol)`), and the
//! lists that look like arrays but are not (`arguments`, `NodeList`, `HTMLCollection`).

use super::*;

const TAG: &str = "boxed";
const VALUE: &str = "__lumen_primitive";

/// An object that holds `value`.
pub(super) fn boxed(
    ctx: &mut ScriptContext,
    value: ScriptValue,
) -> Result<ScriptValue, LumenError> {
    Ok(ScriptValue::Object(
        vec![
            (
                "__lumen_fields".to_owned(),
                ctx.alloc_plain_object(Vec::new())?,
            ),
            (
                "__lumen_kind".to_owned(),
                ScriptValue::String(TAG.to_owned().into()),
            ),
            (VALUE.to_owned(), value),
            crate::dom_api::new_identity(),
        ]
        .into(),
    ))
}

/// Copies of a wrapper share one property store. Keeping the reference in the wrapper
/// lets the ordinary heap tracer follow its properties and collect unreachable cycles.
pub(super) fn fields(pairs: &[(String, ScriptValue)]) -> Option<&ScriptValue> {
    unboxed(pairs)?;
    pairs.iter().find_map(|(name, value)| {
        (name == "__lumen_fields" && matches!(value, ScriptValue::ObjectRef(_))).then_some(value)
    })
}

/// The primitive inside an object made by [`boxed`].
pub(super) fn unboxed(pairs: &[(String, ScriptValue)]) -> Option<&ScriptValue> {
    if host_object_tag(pairs) != Some(TAG) {
        return None;
    }
    pairs
        .iter()
        .find(|(name, _)| name == VALUE)
        .map(|(_, value)| value)
}

/// Whether `pairs` is a `String` object, whose characters are its own properties.
pub(super) fn holds_text(pairs: &[(String, ScriptValue)]) -> bool {
    matches!(unboxed(pairs), Some(ScriptValue::String(text)) if !crate::symbols::is_symbol(text))
}

/// [`unboxed`] for any value.
pub(super) fn primitive_of(value: &ScriptValue) -> Option<&ScriptValue> {
    match value {
        ScriptValue::Object(pairs) => unboxed(pairs),
        _ => None,
    }
}

impl ScriptContext {
    /// String characters and length are own, read-only properties of the wrapper.
    pub(super) fn wrapper_intrinsic(
        &self,
        pairs: &[(String, ScriptValue)],
        key: &str,
    ) -> Option<ScriptValue> {
        let value = unboxed(pairs)?;
        if !matches!(value, ScriptValue::String(s) if !crate::symbols::is_symbol(s)) {
            return None;
        }
        self.own_value(value, key)
    }

    /// `Object(value)`: objects as they are, primitives in an object of their own.
    pub(super) fn object_from(
        &mut self,
        value: Option<ScriptValue>,
    ) -> Result<ScriptValue, LumenError> {
        match value {
            None | Some(ScriptValue::Undefined | ScriptValue::Null | ScriptValue::ArrayHole) => {
                self.alloc_plain_object(Vec::new())
            }
            Some(value) if value.is_object() => Ok(value),
            Some(value) => boxed(self, value),
        }
    }

    /// The constructor whose prototype the object around `value` has.
    pub(super) fn boxed_class(&self, value: &ScriptValue) -> usize {
        match value {
            ScriptValue::String(text) if crate::symbols::is_symbol(text) => self.host_fns.symbol,
            ScriptValue::String(_) => self.host_fns.string,
            ScriptValue::Number(_) => self.host_fns.number,
            ScriptValue::Bool(_) => self.boolean_class,
            _ => self.host_fns.object,
        }
    }

    /// The constructor an array-like list is an instance of.
    pub(super) fn array_class(&self, array: &JsArray) -> usize {
        let tag = match array.kind() {
            ArrayKind::Array => return self.host_fns.array,
            ArrayKind::Arguments => return self.host_fns.object,
            ArrayKind::NodeList => "node_list",
            ArrayKind::HtmlCollection => "html_collection",
            ArrayKind::NamedNodeMap => "named_node_map",
        };
        self.tag_classes
            .get(tag)
            .copied()
            .unwrap_or(self.host_fns.array)
    }

    /// `form.elements.email`, `element.attributes.href`: the item a collection has under a name.
    pub(super) fn named_list_item(
        &self,
        doc: &Document,
        list: &JsArray,
        name: &str,
    ) -> Option<ScriptValue> {
        if name.is_empty() {
            return None;
        }
        let matches = |item: &ScriptValue| match (list.kind(), item) {
            (ArrayKind::HtmlCollection, ScriptValue::Element(node)) => ["id", "name"]
                .iter()
                .any(|attribute| doc.get_attribute(*node, attribute) == Some(name)),
            (ArrayKind::NamedNodeMap, ScriptValue::Object(pairs)) => pairs
                .iter()
                .find(|(key, _)| key == "name")
                .is_some_and(|(_, held)| matches!(held, ScriptValue::String(held) if held == name)),
            _ => false,
        };
        list.items().iter().find(|item| matches(item)).cloned()
    }

    /// What scripts and the built-in library stored on the prototype of a list that is not an
    /// array (`NodeList.prototype.item`).
    pub(super) fn list_member(&self, array: &JsArray, prop: &str) -> Option<ScriptValue> {
        if array.kind() == ArrayKind::Array {
            return None;
        }
        self.fn_prototype_raw_property(self.array_class(array), prop)
    }
}
