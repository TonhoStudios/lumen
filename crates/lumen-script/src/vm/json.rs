//! `JSON.stringify` and the reviver of `JSON.parse`.
//!
//! Both call script code while they walk a value (`toJSON`, getters, the replacer, proxy
//! traps), so they live in the virtual machine. The text of `JSON.parse` is read by
//! `dom_api::parse_json_value`.

use super::*;
use crate::dom_api::{parse_json_value, push_json_escaped_str};

/// The most elements read from an object that only says its `length`.
const MAX_ARRAY_LIKE_LENGTH: f64 = 4_194_304.0;

/// What one `JSON.stringify` call works with.
struct Serializer {
    out: String,
    /// The indentation of one level; empty for compact output.
    gap: String,
    replacer: Option<usize>,
    /// The only keys to write, when the replacer is an array.
    allowed: Option<Vec<String>>,
    /// The objects being written, outermost first, to refuse cycles.
    open: Vec<ScriptValue>,
}

/// The identity that decides whether an object contains itself.
fn same_object(left: &ScriptValue, right: &ScriptValue) -> bool {
    match (left, right) {
        (ScriptValue::Array(a), ScriptValue::Array(b)) => a.same_array(b),
        (ScriptValue::Binary(a), ScriptValue::Binary(b)) => a.same(b),
        (ScriptValue::ObjectRef(a), ScriptValue::ObjectRef(b)) => a == b,
        (ScriptValue::Object(a), ScriptValue::Object(b)) => {
            let id = |pairs| host_usize_field(pairs, "__lumen_instance_id");
            id(a).is_some() && id(a) == id(b)
        }
        _ => false,
    }
}

impl Serializer {
    fn new_line(&mut self) {
        if !self.gap.is_empty() {
            self.out.push('\n');
            for _ in 0..self.open.len() {
                self.out.push_str(&self.gap);
            }
        }
    }
}

impl ScriptContext {
    /// `JSON.stringify(value, replacer, space)`.
    pub(super) fn json_stringify(
        &mut self,
        doc: &mut Document,
        args: &[ScriptValue],
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<ScriptValue, EvalAbort> {
        let mut job = Serializer {
            out: String::new(),
            gap: match args.get(2) {
                Some(ScriptValue::Number(n)) => " ".repeat(n.clamp(0.0, 10.0) as usize),
                Some(ScriptValue::String(text)) => text.chars().take(10).collect(),
                _ => String::new(),
            },
            replacer: None,
            allowed: None,
            open: Vec::new(),
        };
        match args.get(1) {
            Some(ScriptValue::Function(id)) => job.replacer = Some(*id),
            Some(ScriptValue::Array(keys)) => {
                job.allowed = Some(keys.items().iter().map(ScriptValue::to_js_string).collect());
            }
            _ => {}
        }
        let value = args.first().cloned().unwrap_or(ScriptValue::Undefined);
        let holder = if job.replacer.is_some() {
            self.alloc_plain_object(vec![(String::new(), value.clone())])?
        } else {
            ScriptValue::Undefined
        };
        let Some(value) = self.json_prepare(doc, &mut job, &holder, "", value, fuel, depth)? else {
            return Ok(ScriptValue::Undefined);
        };
        self.json_write(doc, &mut job, value, fuel, depth)?;
        self.alloc_heap(job.out.len().saturating_add(16))?;
        Ok(ScriptValue::String(job.out.into()))
    }

    /// Applies `toJSON` and the replacer. `None` when the result has no JSON form.
    #[allow(clippy::too_many_arguments)]
    fn json_prepare(
        &mut self,
        doc: &mut Document,
        job: &mut Serializer,
        holder: &ScriptValue,
        key: &str,
        mut value: ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<Option<ScriptValue>, EvalAbort> {
        if let Some(base) = self.native_base(&value) {
            if boxed::primitive_of(&base).is_some() {
                value = base;
            }
        }
        if let ScriptValue::Object(pairs) = &value {
            match host_object_tag(pairs) {
                Some("date") => {
                    value = crate::date::iso_string(value.to_number())
                        .map_or(ScriptValue::Null, |s| ScriptValue::String(s.into()));
                }
                Some("boxed") => {
                    let held = boxed::unboxed(pairs).filter(|held| {
                        !matches!(held, ScriptValue::String(text) if crate::symbols::is_symbol(text))
                    });
                    if let Some(primitive) = held {
                        value = primitive.clone();
                    }
                }
                Some("url" | "location") => {
                    value = self.get_member_value(doc, &value, "href")?;
                }
                // A settled promise made by the engine stands for its value.
                Some("promise") => {
                    if let Some((_, inner)) = pairs.iter().find(|(k, _)| k == "__lumen_value") {
                        value = inner.clone();
                    }
                }
                _ => {}
            }
        }
        if matches!(value, ScriptValue::Object(_) | ScriptValue::ObjectRef(_)) {
            let method = self.read_script_property(
                doc,
                &value,
                &ReceiverKey::Named("toJSON"),
                fuel,
                depth,
                None,
            )?;
            if let ScriptValue::Function(id) = method {
                let args = vec![ScriptValue::String(key.to_owned().into())];
                value =
                    self.call_user_fn_with_this(doc, id, args, Some(value), fuel, depth, None)?;
            }
        }
        if let Some(id) = job.replacer {
            let args = vec![ScriptValue::String(key.to_owned().into()), value];
            value = self.call_user_fn_with_this(
                doc,
                id,
                args,
                Some(holder.clone()),
                fuel,
                depth,
                None,
            )?;
        }
        Ok(match &value {
            ScriptValue::Undefined | ScriptValue::Function(_) => None,
            ScriptValue::String(text) if crate::symbols::is_symbol(text) => None,
            _ => Some(value),
        })
    }

    fn json_write(
        &mut self,
        doc: &mut Document,
        job: &mut Serializer,
        value: ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<(), EvalAbort> {
        self.step_fuel(fuel)?;
        match &value {
            ScriptValue::Undefined
            | ScriptValue::Null
            | ScriptValue::ArrayHole
            | ScriptValue::Function(_) => job.out.push_str("null"),
            ScriptValue::Bool(flag) => job.out.push_str(if *flag { "true" } else { "false" }),
            ScriptValue::Number(n) if n.is_finite() => {
                job.out.push_str(&crate::numconv::number_to_string(*n));
            }
            ScriptValue::Number(_) => job.out.push_str("null"),
            ScriptValue::BigInt(_) => {
                return Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    "Do not know how to serialize a BigInt",
                )));
            }
            ScriptValue::String(text) => push_json_escaped_str(text, &mut job.out),
            ScriptValue::Element(_) => job.out.push_str("{}"),
            ScriptValue::Array(_)
            | ScriptValue::Binary(_)
            | ScriptValue::Object(_)
            | ScriptValue::ObjectRef(_) => {
                self.json_write_object(doc, job, &value, fuel, depth)?;
            }
        }
        check_limit(
            LimitKind::StringBytes,
            job.out.len(),
            self.limits.max_string_bytes,
        )
        .map_err(json_limit)
    }

    fn json_write_object(
        &mut self,
        doc: &mut Document,
        job: &mut Serializer,
        value: &ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<(), EvalAbort> {
        if job.open.iter().any(|outer| same_object(outer, value)) {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                format!(
                    "JSON.stringify cannot convert {} that contains itself {}",
                    if matches!(value, ScriptValue::Array(_)) {
                        "an array"
                    } else {
                        "an object"
                    },
                    self.describe_origin()
                ),
            )));
        }
        check_limit(
            LimitKind::JsonDepth,
            job.open.len() + 1,
            self.limits.max_json_depth,
        )
        .map_err(json_limit)?;
        let list = self.array_length(doc, value, fuel, depth)?;
        job.open.push(value.clone());
        let mut wrote = false;
        if let Some(length) = list {
            job.out.push('[');
            for index in 0..length {
                let key = index.to_string();
                let item = match value {
                    ScriptValue::Array(items) => items
                        .items()
                        .get(index)
                        .cloned()
                        .unwrap_or(ScriptValue::Undefined),
                    _ => self.read_script_property(
                        doc,
                        value,
                        &ReceiverKey::Named(&key),
                        fuel,
                        depth,
                        None,
                    )?,
                };
                if wrote {
                    job.out.push(',');
                }
                wrote = true;
                job.new_line();
                let item = self
                    .json_prepare(doc, job, value, &key, item, fuel, depth)?
                    .unwrap_or(ScriptValue::Null);
                self.json_write(doc, job, item, fuel, depth)?;
            }
            job.open.pop();
            if wrote {
                job.new_line();
            }
            job.out.push(']');
            return Ok(());
        }
        let keys = match &job.allowed {
            Some(keys) => keys.clone(),
            None if self.proxy_id(value).is_some() => {
                self.proxy_own_keys(doc, value, fuel, depth, None)?
            }
            None if is_opaque(value) => Vec::new(),
            None => self.own_enumerable_keys(value),
        };
        job.out.push('{');
        for key in keys {
            let held = match self.own_value(value, &key) {
                Some(held) => self.resolve_accessor_read(doc, value, held, fuel, depth, None)?,
                None if self.proxy_id(value).is_some() => {
                    self.proxy_get(doc, value, &key, fuel, depth, None)?
                }
                None => continue,
            };
            let Some(held) = self.json_prepare(doc, job, value, &key, held, fuel, depth)? else {
                continue;
            };
            if wrote {
                job.out.push(',');
            }
            wrote = true;
            job.new_line();
            push_json_escaped_str(&key, &mut job.out);
            job.out
                .push_str(if job.gap.is_empty() { ":" } else { ": " });
            self.json_write(doc, job, held, fuel, depth)?;
        }
        job.open.pop();
        if wrote {
            job.new_line();
        }
        job.out.push('}');
        Ok(())
    }

    /// The length of a value that `Array.isArray` accepts, `None` for other values.
    pub(super) fn array_length(
        &mut self,
        doc: &mut Document,
        value: &ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<Option<usize>, EvalAbort> {
        if let ScriptValue::Array(items) = value {
            return Ok(Some(items.len()));
        }
        if !self.is_array(value) {
            return Ok(None);
        }
        let length = self.read_script_property(
            doc,
            value,
            &ReceiverKey::Named("length"),
            fuel,
            depth,
            None,
        )?;
        Ok(Some(
            length
                .to_number()
                .clamp(0.0, self.limits.max_script_steps as f64) as usize,
        ))
    }

    /// The values of an array or of an object with a `length`, as `fn.apply` takes them.
    pub(super) fn array_like_items(
        &mut self,
        doc: &mut Document,
        list: &ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<Vec<ScriptValue>, EvalAbort> {
        let items = match list {
            ScriptValue::Array(items) => items
                .items()
                .iter()
                .map(|value| value.array_item_value().clone())
                .collect(),
            ScriptValue::Binary(value) => value.values(),
            ScriptValue::Object(_)
            | ScriptValue::ObjectRef(_)
            | ScriptValue::Element(_)
            | ScriptValue::Function(_) => {
                let length = self
                    .read_script_property(
                        doc,
                        list,
                        &ReceiverKey::Named("length"),
                        fuel,
                        depth,
                        None,
                    )?
                    .to_number();
                let length = if length.is_finite() {
                    length.clamp(0.0, MAX_ARRAY_LIKE_LENGTH) as usize
                } else {
                    0
                };
                let mut items = Vec::with_capacity(length.min(65_536));
                for index in 0..length {
                    self.step_fuel(fuel)?;
                    items.push(self.read_script_property(
                        doc,
                        list,
                        &ReceiverKey::Named(&index.to_string()),
                        fuel,
                        depth,
                        None,
                    )?);
                }
                items
            }
            _ => Vec::new(),
        };
        self.charge_array_bytes(&items)?;
        Ok(items)
    }

    /// Runs an array method on a proxy: the elements are read through its traps, and what the
    /// method changed is written back through them.
    /// Runs Array method `name` on an array-like object or a proxy (`Array.prototype.push.call
    /// (object, x)`): on a copy of its items, then writes what the method changed back to it,
    /// since the methods are generic.
    pub(super) fn array_method_through_proxy(
        &mut self,
        doc: &mut Document,
        proxy: &ScriptValue,
        name: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<ScriptValue, EvalAbort> {
        // ECMA-262 23.1.3.20 Array.prototype.push on non-Array objects uses ToLength (up to
        // 2^53 - 1) and writes only the appended indices and new `length`, without materializing
        // 0..length (e.g. `[].push.call({ length: 0x100000000 }, 1) === 0x100000001`).
        if name == "push" {
            const MAX_SAFE_LEN: u64 = 9_007_199_254_740_991; // 2^53 - 1
            let raw_len = self.read_script_property(
                doc,
                proxy,
                &ReceiverKey::Named("length"),
                fuel,
                depth,
                None,
            )?;
            let n = raw_len.to_number();
            let len: u64 = if n.is_nan() || n <= 0.0 {
                0
            } else if n.is_infinite() || n >= MAX_SAFE_LEN as f64 {
                MAX_SAFE_LEN
            } else {
                n.trunc() as u64
            };
            let arg_count = args.len() as u64;
            if len.saturating_add(arg_count) > MAX_SAFE_LEN {
                return Err(self.method_type_error(
                    "Array.prototype.push: length exceeds 2^53 - 1".to_string(),
                ));
            }
            for (i, arg) in args.into_iter().enumerate() {
                self.step_fuel(fuel)?;
                let key = (len + i as u64).to_string();
                self.write_property(doc, proxy, &key, arg, fuel, depth, None)?;
            }
            let new_len = len + arg_count;
            self.write_property(
                doc,
                proxy,
                "length",
                ScriptValue::Number(new_len as f64),
                fuel,
                depth,
                None,
            )?;
            return Ok(ScriptValue::Number(new_len as f64));
        }
        let before = self.array_like_items(doc, proxy, fuel, depth)?;
        let copy = JsArray::from(before.clone());
        let (result, _) =
            self.call_array_method(doc, copy.clone(), name, args, fuel, depth, None)?;
        if matches!(
            name,
            "push"
                | "pop"
                | "shift"
                | "unshift"
                | "splice"
                | "sort"
                | "reverse"
                | "fill"
                | "copyWithin"
        ) {
            let after = copy.snapshot();
            for (index, value) in after.iter().enumerate() {
                let same = before
                    .get(index)
                    .is_some_and(|old| operators::strict_eq(old, value));
                if !same {
                    let key = index.to_string();
                    self.write_property(doc, proxy, &key, value.clone(), fuel, depth, None)?;
                }
            }
            // Indices past the new end are deleted, as `pop`, `shift` and `splice` do.
            for index in after.len()..before.len() {
                self.step_fuel(fuel)?;
                self.delete_property(doc, proxy, &index.to_string(), fuel, depth, None)?;
            }
            if after.len() != before.len() {
                let length = ScriptValue::Number(after.len() as f64);
                self.write_property(doc, proxy, "length", length, fuel, depth, None)?;
            }
        }
        Ok(match result {
            ScriptValue::Array(result) if result.same_array(&copy) => proxy.clone(),
            other => other,
        })
    }

    /// `JSON.parse(text, reviver)`.
    pub(super) fn json_parse(
        &mut self,
        doc: &mut Document,
        args: &[ScriptValue],
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<ScriptValue, EvalAbort> {
        let source = args.first().cloned().unwrap_or(ScriptValue::Undefined);
        let text = self.to_text(doc, source, fuel, depth, None)?;
        let value = parse_json_value(self, &text)?;
        let Some(ScriptValue::Function(reviver)) = args.get(1) else {
            return Ok(value);
        };
        let holder = self.alloc_plain_object(vec![(String::new(), value.clone())])?;
        self.json_revive(doc, *reviver, &holder, "", value, fuel, depth, 0)
    }

    /// Calls `reviver` for every property of `value`, innermost first, then for `value`.
    /// The nesting is bounded by the `max_json_depth` the parser enforced.
    #[allow(clippy::too_many_arguments)]
    fn json_revive(
        &mut self,
        doc: &mut Document,
        reviver: usize,
        holder: &ScriptValue,
        key: &str,
        value: ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
        nesting: usize,
    ) -> Result<ScriptValue, EvalAbort> {
        self.step_fuel(fuel)?;
        check_limit(LimitKind::JsonDepth, nesting, self.limits.max_json_depth)
            .map_err(json_limit)?;
        if matches!(value, ScriptValue::Array(_) | ScriptValue::ObjectRef(_)) {
            for name in self.own_enumerable_keys(&value) {
                let Some(held) = self.own_value(&value, &name) else {
                    continue;
                };
                let revived =
                    self.json_revive(doc, reviver, &value, &name, held, fuel, depth, nesting + 1)?;
                if matches!(revived, ScriptValue::Undefined) {
                    self.delete_property(doc, &value, &name, fuel, depth, None)?;
                } else {
                    self.write_property(doc, &value, &name, revived, fuel, depth, None)?;
                }
            }
        }
        let args = vec![ScriptValue::String(key.to_owned().into()), value];
        self.call_user_fn_with_this(doc, reviver, args, Some(holder.clone()), fuel, depth, None)
    }
}

/// Host objects (maps, sets, promises, the window) have no own enumerable properties;
/// instances and untagged objects do.
fn is_opaque(value: &ScriptValue) -> bool {
    matches!(
        value,
        ScriptValue::Object(pairs)
            if !matches!(host_object_tag(pairs), None | Some("instance" | "dataset" | "storage"))
    )
}

fn json_limit(violation: lumen_limits::LimitViolation) -> EvalAbort {
    EvalAbort::Lumen(record(
        ErrorTier::Medium,
        Subsystem::Script,
        violation.kind.as_str(),
        violation.to_string(),
    ))
}
