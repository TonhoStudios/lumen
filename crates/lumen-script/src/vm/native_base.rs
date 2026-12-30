//! Instances of classes that extend a built-in constructor (`class Cache extends Map`).
//!
//! The instance is a script object like any other; what the built-in keeps (the entries of a
//! map, the elements of an array, the state of a promise, the text of a string) is held in a built-in object stored
//! with it, its *base*. Reads the class does not answer go to the base, and native methods
//! called on the instance run on the base.

use super::*;

/// Whether an instance of a class that extends `builtin` needs a base.
pub(super) fn holds_contents(builtin: HostBuiltin) -> bool {
    matches!(
        builtin,
        HostBuiltin::Map
            | HostBuiltin::Set
            | HostBuiltin::WeakMap
            | HostBuiltin::WeakSet
            | HostBuiltin::Array
            | HostBuiltin::Binary(_)
            | HostBuiltin::Promise
            | HostBuiltin::Date
            | HostBuiltin::Url
            | HostBuiltin::UrlSearchParams
            | HostBuiltin::Event
            | HostBuiltin::CustomEvent
            | HostBuiltin::AbortController
            | HostBuiltin::Request
            | HostBuiltin::Headers
            | HostBuiltin::FormData
            | HostBuiltin::XmlHttpRequest
            | HostBuiltin::Number
            | HostBuiltin::GlobalFn("String" | "Number" | "Boolean")
    )
}

/// Whether the native function `builtin` works on the contents of its `this`.
pub(super) fn reads_contents(builtin: HostBuiltin) -> bool {
    matches!(
        builtin,
        HostBuiltin::ArrayMethod(_)
            | HostBuiltin::BinaryMethod(_)
            | HostBuiltin::CollectionMethod(_)
            | HostBuiltin::ThisMethod(_)
            | HostBuiltin::DateGetter(_)
            | HostBuiltin::Xhr(_)
            | HostBuiltin::MakeIterator
            // The other string methods convert `this` first, which a class can override.
            | HostBuiltin::StringMethod("toString" | "valueOf")
            | HostBuiltin::BooleanMethod(_)
    )
}

impl ScriptContext {
    pub(crate) fn instance_base(&self, inst_id: usize) -> Option<ScriptValue> {
        self.instances.get(inst_id)?.base.clone()
    }

    /// The built-in object behind an instance of a class that extends a built-in.
    pub(crate) fn native_base(&self, value: &ScriptValue) -> Option<ScriptValue> {
        let ScriptValue::Object(pairs) = value else {
            return None;
        };
        self.instance_base(host_usize_field(pairs, "__lumen_instance_id")?)
    }

    /// The text of an instance of a class that extends `String`, whose characters are its own
    /// properties.
    pub(super) fn instance_text(&self, value: &ScriptValue) -> Option<ScriptValue> {
        let base = self.native_base(value)?;
        let text = boxed::primitive_of(&base).unwrap_or(&base);
        matches!(text, ScriptValue::String(text) if !crate::symbols::is_symbol(text))
            .then(|| text.clone())
    }

    pub(super) fn set_native_base(
        &mut self,
        this: &ScriptValue,
        base: ScriptValue,
    ) -> Result<(), LumenError> {
        self.alloc_heap(16)?;
        let ScriptValue::Object(pairs) = this else {
            return Ok(());
        };
        if let Some(instance) =
            host_usize_field(pairs, "__lumen_instance_id").and_then(|id| self.instances.get_mut(id))
        {
            instance.base = Some(base);
        }
        Ok(())
    }

    /// An instance of `class_fn_id` around `base`: `Reflect.construct(Map, args, Class)`.
    pub(super) fn instance_with_base(
        &mut self,
        class_fn_id: usize,
        base: ScriptValue,
    ) -> Result<ScriptValue, LumenError> {
        self.alloc_heap(64)?;
        let id = self.instances.len();
        self.instances.push(InstanceState {
            class_fn_id,
            fields: Vec::new(),
            non_enumerable: Vec::new(),
            base: Some(base),
        });
        Ok(make_instance_object(id))
    }

    /// `instance[0] = value` and `instance.length = n` on an instance of an array class, and
    /// the native properties of other built-ins. Returns `false` when the property belongs to
    /// the instance itself.
    pub(crate) fn write_native_base(
        &mut self,
        doc: &mut Document,
        inst_id: usize,
        prop: &str,
        value: &ScriptValue,
    ) -> Result<bool, LumenError> {
        let Some(base) = self.instance_base(inst_id) else {
            return Ok(false);
        };
        match &base {
            ScriptValue::Array(items) => self.store_array_element(items, prop, value),
            ScriptValue::Binary(target) => {
                let Some(index) = property_ops::array_index(prop) else {
                    return Ok(false);
                };
                target.set(index, value);
                Ok(true)
            }
            ScriptValue::Object(pairs)
                if matches!(host_object_tag(pairs), Some("url" | "xhr"))
                    && get_host_object_property(self, doc, pairs, prop)?.is_some() =>
            {
                set_host_object_property(self, doc, pairs, prop, value.clone())
            }
            _ => Ok(false),
        }
    }

    /// Stores an index or the length of an array; `false` for any other property.
    fn store_array_element(
        &mut self,
        items: &JsArray,
        prop: &str,
        value: &ScriptValue,
    ) -> Result<bool, LumenError> {
        let Some(length) = (match prop {
            "length" => Some(value.to_number().max(0.0) as usize),
            _ => prop
                .parse::<usize>()
                .ok()
                .filter(|index| index.to_string() == prop)
                .map(|index| index.saturating_add(1).max(items.len())),
        }) else {
            return Ok(false);
        };
        let grown = length.saturating_sub(items.len());
        self.charge_large_string(value)?;
        self.alloc_heap(
            grown
                .saturating_mul(16)
                .saturating_add(estimate_value_bytes(value)),
        )?;
        let mut elements = items.items();
        elements.resize(length, ScriptValue::ArrayHole);
        if let Some(slot) = prop.parse::<usize>().ok().and_then(|i| elements.get_mut(i)) {
            *slot = value.clone();
        }
        Ok(true)
    }

    /// `Array.isArray(value)`.
    pub(super) fn is_array(&self, value: &ScriptValue) -> bool {
        let mut current = value.clone();
        for _ in 0..8 {
            if let ScriptValue::Array(array) = &current {
                return array.kind() == ArrayKind::Array;
            }
            let inner = self
                .proxy_target_handler(&current)
                .map(|(target, _)| target)
                .or_else(|| self.native_base(&current));
            match inner {
                Some(next) => current = next,
                None => return false,
            }
        }
        false
    }
}
