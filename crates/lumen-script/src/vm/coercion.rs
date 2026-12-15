//! `ToPrimitive`: converting objects with `Symbol.toPrimitive`, `valueOf` and `toString`.

use super::{
    host_object_tag, BinaryOp, EvalAbort, EventRuntimeState, ReceiverKey, ScriptContext,
    ScriptValue,
};
use lumen_dom::Document;
use lumen_error::{record, ErrorTier, Subsystem};
use lumen_limits::BudgetCounter;

/// The kind of primitive an operation prefers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Hint {
    Default,
    Number,
    String,
}

fn is_primitive(value: &ScriptValue) -> bool {
    matches!(
        value,
        ScriptValue::Undefined
            | ScriptValue::Null
            | ScriptValue::Bool(_)
            | ScriptValue::Number(_)
            | ScriptValue::String(_)
    )
}

impl ScriptContext {
    /// Whether converting `value` may run script code or needs the object's own methods.
    fn converts_through_methods(&self, value: &ScriptValue) -> bool {
        match value {
            ScriptValue::ObjectRef(_) => true,
            ScriptValue::Object(pairs) => {
                !matches!(host_object_tag(pairs), Some("date" | "fn_prototype"))
            }
            // Functions and arrays convert to their text unless a script says otherwise.
            ScriptValue::Function(id) => {
                self.function_property(*id, "toString").is_some()
                    || self.function_property(*id, "valueOf").is_some()
            }
            _ => false,
        }
    }

    /// `ToPrimitive(value, hint)`. Values that convert without running script are returned as
    /// they are.
    #[allow(clippy::too_many_arguments, clippy::wrong_self_convention)]
    pub(super) fn to_primitive(
        &mut self,
        doc: &mut Document,
        value: ScriptValue,
        hint: Hint,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        if let ScriptValue::Object(pairs) = &value {
            let textual = matches!(
                host_object_tag(pairs),
                Some("url" | "url_search_params" | "location" | "classList" | "relList")
            );
            if textual && self.patched_class_member(doc, pairs, "toString").is_none() {
                let text = crate::dom_api::call_host_object_method(
                    self,
                    doc,
                    pairs,
                    "toString",
                    Vec::new(),
                    None,
                )?;
                return Ok(text.unwrap_or(value));
            }
        }
        if !self.converts_through_methods(&value) {
            return Ok(match &value {
                ScriptValue::Array(_) => ScriptValue::String(value.to_js_string()),
                ScriptValue::Function(id) => ScriptValue::String(self.function_text(*id)),
                // A date converts to its text unless a number is asked for.
                ScriptValue::Object(pairs)
                    if hint != Hint::Number && host_object_tag(pairs) == Some("date") =>
                {
                    ScriptValue::String(value.to_js_string())
                }
                ScriptValue::Element(node) => {
                    let link = doc.tag_name(*node).is_some_and(|tag| {
                        matches!(tag.to_ascii_lowercase().as_str(), "a" | "area")
                    });
                    if link {
                        self.get_member_value(doc, &value, "href")?
                    } else {
                        let name = self.builtin_class_name(doc, &value);
                        ScriptValue::String(format!("[object {name}]"))
                    }
                }
                _ => value,
            });
        }
        let exotic = self.read_script_property(
            doc,
            &value,
            &ReceiverKey::Named("@@toPrimitive"),
            fuel,
            depth,
            event.as_deref_mut(),
        )?;
        if let ScriptValue::Function(id) = exotic {
            let name = match hint {
                Hint::Default => "default",
                Hint::Number => "number",
                Hint::String => "string",
            };
            let result = self.call_user_fn_with_this(
                doc,
                id,
                vec![ScriptValue::String(name.to_string())],
                Some(value),
                fuel,
                depth,
                event,
            )?;
            if is_primitive(&result) {
                return Ok(result);
            }
            return Err(self.no_primitive_value());
        }
        let order = if hint == Hint::String {
            ["toString", "valueOf"]
        } else {
            ["valueOf", "toString"]
        };
        let mut callable = false;
        for name in order {
            let method = self.read_script_property(
                doc,
                &value,
                &ReceiverKey::Named(name),
                fuel,
                depth,
                event.as_deref_mut(),
            )?;
            let ScriptValue::Function(id) = method else {
                continue;
            };
            callable = true;
            // `Object.prototype.valueOf` returns the object itself.
            if id == self.host_fns.obj_value_of {
                continue;
            }
            let result = self.call_user_fn_with_this(
                doc,
                id,
                Vec::new(),
                Some(value.clone()),
                fuel,
                depth,
                event.as_deref_mut(),
            )?;
            if is_primitive(&result) {
                return Ok(result);
            }
        }
        if callable {
            return Err(self.no_primitive_value());
        }
        Ok(value)
    }

    fn no_primitive_value(&self) -> EvalAbort {
        EvalAbort::Lumen(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_TYPE_ERROR",
            format!(
                "Cannot convert object to primitive value {}",
                self.describe_origin()
            ),
        ))
    }

    /// `ToString(value)`, running the object's own conversion methods.
    #[allow(clippy::too_many_arguments, clippy::wrong_self_convention)]
    pub(super) fn to_text(
        &mut self,
        doc: &mut Document,
        value: ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<String, EvalAbort> {
        // A symbol keeps its key here: the text may name a property.
        if let ScriptValue::String(text) = value {
            return Ok(text);
        }
        match self.to_primitive(doc, value, Hint::String, fuel, depth, event)? {
            ScriptValue::String(text) => Ok(text),
            primitive => Ok(self.coerce_string(&primitive)),
        }
    }
}

impl ScriptContext {
    /// Argument `index` of a string method as text; a missing argument is `"undefined"`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn text_argument(
        &mut self,
        doc: &mut Document,
        args: &[ScriptValue],
        index: usize,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<String, EvalAbort> {
        let value = args.get(index).cloned().unwrap_or(ScriptValue::Undefined);
        self.to_text(doc, value, fuel, depth, event)
    }

    /// The operands of `op` as primitives, where it converts them. Equality converts an
    /// object only when the other side is a primitive.
    pub(super) fn primitive_operands(
        &mut self,
        doc: &mut Document,
        op: BinaryOp,
        left: ScriptValue,
        right: ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<(ScriptValue, ScriptValue), EvalAbort> {
        let hint = match op {
            BinaryOp::StrictEq | BinaryOp::StrictNe | BinaryOp::In | BinaryOp::Instanceof => {
                return Ok((left, right))
            }
            BinaryOp::Eq | BinaryOp::Ne => {
                let nullish =
                    |v: &ScriptValue| matches!(v, ScriptValue::Undefined | ScriptValue::Null);
                if is_primitive(&left) == is_primitive(&right) || nullish(&left) || nullish(&right)
                {
                    return Ok((left, right));
                }
                Hint::Default
            }
            BinaryOp::Add => Hint::Default,
            _ => Hint::Number,
        };
        let left = self.to_primitive(doc, left, hint, fuel, depth, None)?;
        let right = self.to_primitive(doc, right, hint, fuel, depth, None)?;
        Ok((left, right))
    }

    /// Converts the first argument of the global functions that take text or a number.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn primitive_arguments(
        &mut self,
        doc: &mut Document,
        function: &str,
        mut args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<Vec<ScriptValue>, EvalAbort> {
        let hint = match function {
            "Number" => Hint::Number,
            "String" | "parseInt" | "parseFloat" | "encodeURI" | "encodeURIComponent"
            | "decodeURI" | "decodeURIComponent" | "atob" | "btoa" => Hint::String,
            _ => return Ok(args),
        };
        if let Some(first) = args.first_mut() {
            let value = std::mem::replace(first, ScriptValue::Undefined);
            *first = self.to_primitive(doc, value, hint, fuel, depth, event)?;
        }
        Ok(args)
    }

    /// The name `Object.prototype.toString` gives a built-in value: `[object <name>]`.
    pub(super) fn builtin_class_name(&self, doc: &Document, value: &ScriptValue) -> &'static str {
        match value {
            ScriptValue::Undefined | ScriptValue::ArrayHole => "Undefined",
            ScriptValue::Null => "Null",
            ScriptValue::Bool(_) => "Boolean",
            ScriptValue::Number(_) => "Number",
            ScriptValue::BigInt(_) => "BigInt",
            ScriptValue::String(text) if crate::symbols::is_symbol(text) => "Symbol",
            ScriptValue::String(_) => "String",
            ScriptValue::Array(_) => "Array",
            ScriptValue::Binary(value) => value.kind().class_name(),
            ScriptValue::Function(_) => "Function",
            ScriptValue::Element(node) => self
                .host_fn_names
                .get(&self.node_class(doc, *node))
                .copied()
                .unwrap_or("HTMLElement"),
            ScriptValue::Object(_) | ScriptValue::ObjectRef(_) => {
                if self.is_error(value) {
                    return "Error";
                }
                let pairs = self.object_properties(value).unwrap_or_default();
                match host_object_tag(pairs) {
                    Some("regexp") => "RegExp",
                    Some("date") => "Date",
                    Some("error") => "Error",
                    Some("map") => "Map",
                    Some("set") => "Set",
                    Some("promise" | "arena_promise") => "Promise",
                    Some("window") => "Window",
                    Some("document") => "HTMLDocument",
                    Some("location") => "Location",
                    Some("navigator") => "Navigator",
                    Some("history") => "History",
                    Some("storage") => "Storage",
                    Some("url") => "URL",
                    Some("search_params") => "URLSearchParams",
                    Some("headers") => "Headers",
                    Some("form_data") => "FormData",
                    Some("event") => "Event",
                    Some("custom_event") => "CustomEvent",
                    Some("abort_signal") => "AbortSignal",
                    Some("abort_controller") => "AbortController",
                    Some("math") => "Math",
                    Some("json") => "JSON",
                    _ => "Object",
                }
            }
        }
    }
}
