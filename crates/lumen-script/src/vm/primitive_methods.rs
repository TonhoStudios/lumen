//! Methods called on arrays, strings, numbers and booleans.

use super::*;

impl ScriptContext {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn array_receiver_method(
        &mut self,
        doc: &mut Document,
        array: JsArray,
        method: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        {
            // An own property (`chunks.push = callback`, as webpack's chunk loading does)
            // or a method scripts added to `Array.prototype` comes before the native one.
            let custom = array
                .named_property(method)
                .or_else(|| self.list_member(&array, method))
                .or_else(|| {
                    self.fn_prototype_raw_property(self.host_fns.array, method)
                        .filter(|v| {
                            matches!(
                                v,
                                ScriptValue::Function(id)
                                    if !matches!(
                                        self.functions.get(*id),
                                        Some(CallableFn::Host(HostBuiltin::ArrayMethod(native)))
                                            if *native == method
                                    )
                            )
                        })
                });
            if let Some(ScriptValue::Function(fn_id)) = custom {
                let result = self.call_fn_with_this(
                    doc,
                    fn_id,
                    args,
                    Some(ScriptValue::Array(array)),
                    fuel,
                    call_depth,
                    event_state,
                )?;
                return Ok((result, None));
            }
            if self.native_array_method(method).is_some()
                && self.array_native_method(&array, method).is_none()
            {
                return Err(self.method_type_error(format!(
                    "{method} is not a function: the list is not an array"
                )));
            }
            if self.native_array_method(method).is_none() {
                // Not an array method: what the array inherits (`list.constructor(n)`, as
                // lodash's deep clone does, or a method of `Object.prototype`).
                let receiver = ScriptValue::Array(array.clone());
                let mut event_state = event_state;
                let found = self.read_script_property(
                    doc,
                    &receiver,
                    &ReceiverKey::Named(method),
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                )?;
                if let ScriptValue::Function(fn_id) = found {
                    let result = self.call_fn_with_this(
                        doc,
                        fn_id,
                        args,
                        Some(receiver),
                        fuel,
                        call_depth,
                        event_state,
                    )?;
                    return Ok((result, None));
                }
                if let Some(proxy) = self.proxy_id(&found) {
                    let result = self.proxy_apply(
                        doc,
                        proxy,
                        args,
                        Some(receiver),
                        fuel,
                        call_depth,
                        event_state,
                    )?;
                    return Ok((result, None));
                }
                return self.call_array_method(
                    doc,
                    array,
                    method,
                    args,
                    fuel,
                    call_depth,
                    event_state,
                );
            }
            self.call_array_method(doc, array, method, args, fuel, call_depth, event_state)
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn string_method(
        &mut self,
        doc: &mut Document,
        s: crate::JsStr,
        method: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        if crate::symbols::is_symbol(&s) {
            match method {
                "toString" => {
                    return Ok((
                        ScriptValue::String(crate::symbols::display(&s).into()),
                        None,
                    ));
                }
                "valueOf" => return Ok((ScriptValue::String(s), None)),
                _ => {}
            }
        }
        match method {
            // `text[Symbol.iterator]()` goes over the characters.
            "@@iterator" => {
                let characters: Vec<ScriptValue> = s
                    .chars()
                    .map(|c| ScriptValue::String(c.to_string().into()))
                    .collect();
                self.charge_array_bytes(&characters)?;
                Ok((self.iterator_over(characters, "string_iterator"), None))
            }
            "hasOwnProperty" | "propertyIsEnumerable" => Ok((
                self.own_property_test(
                    doc,
                    &ScriptValue::String(s),
                    method,
                    &args,
                    fuel,
                    call_depth,
                    event_state,
                )?,
                None,
            )),
            "trim" => {
                let res = s.trim_matches(is_script_space).to_string();
                self.ensure_heap_room(res.len())?;
                Ok((ScriptValue::String(res.into()), None))
            }
            "toUpperCase" | "toLocaleUpperCase" => {
                let res = s.to_uppercase();
                self.ensure_heap_room(res.len())?;
                Ok((ScriptValue::String(res.into()), None))
            }
            "toLowerCase" | "toLocaleLowerCase" => {
                let res = s.to_lowercase();
                self.ensure_heap_room(res.len())?;
                Ok((ScriptValue::String(res.into()), None))
            }
            "includes" | "startsWith" | "endsWith" => {
                // A pattern that says it is not one (`re[Symbol.match] = false`) is text.
                let pattern = args.first().filter(|value| self.is_regexp(value));
                let refused = match pattern {
                    Some(pattern) => !matches!(
                        self.get_member_value(doc, pattern, "@@match")?,
                        ScriptValue::Bool(false)
                    ),
                    None => false,
                };
                if refused {
                    return Err(self.method_type_error(format!(
                        "First argument to String.prototype.{method} must not be a regular expression"
                    )));
                }
                let needle =
                    self.text_argument(doc, &args, 0, fuel, call_depth, event_state.take())?;
                let position = args
                    .get(1)
                    .filter(|value| !matches!(value, ScriptValue::Undefined))
                    .map(|value| value.to_number().max(0.0) as usize);
                let found = match (method, position) {
                    ("endsWith", None) => s.ends_with(&needle),
                    ("endsWith", Some(end)) => {
                        self.str_slice_chars_cached(&s, 0, end).ends_with(&needle)
                    }
                    ("startsWith", None | Some(0)) => s.starts_with(&needle),
                    ("includes", None | Some(0)) => s.contains(&needle),
                    (_, position) => {
                        let len = self.str_char_len_cached(&s);
                        let rest =
                            self.str_slice_chars_cached(&s, position.unwrap_or(0).min(len), len);
                        if method == "startsWith" {
                            rest.starts_with(&needle)
                        } else {
                            rest.contains(&needle)
                        }
                    }
                };
                Ok((ScriptValue::Bool(found), None))
            }
            "split" => {
                if let Some(value) = self.delegate_to_symbol(
                    doc,
                    &s,
                    &args,
                    "@@split",
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                )? {
                    return Ok((value, None));
                }
                let limit = super::regexp::split_limit(args.get(1));
                let parts: Vec<ScriptValue> = match args.first() {
                    None | Some(ScriptValue::Undefined) => std::iter::once(ScriptValue::String(s))
                        .take(limit)
                        .collect(),
                    Some(_) => {
                        let separator =
                            self.text_argument(doc, &args, 0, fuel, call_depth, event_state)?;
                        if separator.is_empty() {
                            s.chars()
                                .take(limit)
                                .map(|c| ScriptValue::String(c.to_string().into()))
                                .collect()
                        } else {
                            s.split(&separator)
                                .take(limit)
                                .map(|part| ScriptValue::String(part.to_string().into()))
                                .collect()
                        }
                    }
                };
                self.charge_array_bytes(&parts)?;
                Ok((ScriptValue::Array(JsArray::from(parts)), None))
            }
            "replace" | "replaceAll" => {
                if let [ScriptValue::String(search), ScriptValue::String(replacement), ..] =
                    args.as_slice()
                {
                    if super::string_replace::is_literal(search, replacement) {
                        let out = self.replace_literal(
                            s,
                            search,
                            replacement,
                            method == "replaceAll",
                            fuel,
                        )?;
                        return Ok((out, None));
                    }
                }
                let out = self.string_replace(
                    doc,
                    &s,
                    &args,
                    method == "replaceAll",
                    fuel,
                    call_depth,
                    event_state,
                )?;
                Ok((out, None))
            }
            "match" | "matchAll" | "search" => {
                let symbol = match method {
                    "match" => "@@match",
                    "matchAll" => "@@matchAll",
                    _ => "@@search",
                };
                if let (true, Some(pattern)) = (method == "matchAll", args.first()) {
                    if self.is_regexp(pattern) {
                        let flags = self
                            .read_script_property(
                                doc,
                                pattern,
                                &ReceiverKey::Named("flags"),
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?
                            .to_js_string();
                        if !flags.contains('g') {
                            let source = self
                                .read_script_property(
                                    doc,
                                    pattern,
                                    &ReceiverKey::Named("source"),
                                    fuel,
                                    call_depth,
                                    event_state.as_deref_mut(),
                                )
                                .map(|v| v.to_js_string())
                                .unwrap_or_default();
                            return Err(self.method_type_error(format!(
                                "String.prototype.matchAll needs a regular expression with the g flag \
                                 (got /{source}/{flags})"
                            )));
                        }
                    }
                }
                if let Some(value) = self.delegate_to_symbol(
                    doc,
                    &s,
                    &args,
                    symbol,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                )? {
                    return Ok((value, None));
                }
                // Anything else is the source of a regular expression.
                let source = match args.first() {
                    None | Some(ScriptValue::Undefined) => String::new(),
                    Some(_) => self.text_argument(
                        doc,
                        &args,
                        0,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?,
                };
                let flags = if method == "matchAll" { "g" } else { "" };
                let regexp = self.literal_regexp(&source, flags)?;
                self.regexp_method(
                    doc,
                    regexp,
                    symbol,
                    vec![ScriptValue::String(s)],
                    fuel,
                    call_depth,
                    event_state,
                )
            }
            "indexOf" => {
                let converted;
                let needle: &str = match args.first() {
                    Some(ScriptValue::String(text)) => text,
                    _ => {
                        converted =
                            self.text_argument(doc, &args, 0, fuel, call_depth, event_state)?;
                        &converted
                    }
                };
                let from = args
                    .get(1)
                    .map_or(0usize, |v| v.to_number().max(0.0) as usize);
                Ok((ScriptValue::Number(str_index_of(&s, needle, from)), None))
            }
            "lastIndexOf" => {
                let needle = self.text_argument(doc, &args, 0, fuel, call_depth, event_state)?;
                let from = args.get(1).map_or(f64::NAN, ScriptValue::to_number);
                let found = if from.is_nan() {
                    str_last_index_of(&s, &needle)
                } else {
                    // The match may start at `from` and run past it.
                    let end = (from.max(0.0) as usize).saturating_add(needle.chars().count());
                    str_last_index_of(&self.str_slice_chars_cached(&s, 0, end), &needle)
                };
                Ok((ScriptValue::Number(found), None))
            }
            "charAt" => {
                let idx = args
                    .first()
                    .map_or(0usize, |v| v.to_number().max(0.0) as usize);
                let ch = self
                    .str_char_at_cached(&s, idx)
                    .map_or_else(String::new, |c| c.to_string());
                Ok((ScriptValue::String(ch.into()), None))
            }
            "charCodeAt" => {
                let idx = args
                    .first()
                    .map_or(0usize, |v| v.to_number().max(0.0) as usize);
                let code = self
                    .str_char_at_cached(&s, idx)
                    .map_or(f64::NAN, |c| f64::from(c as u32));
                Ok((ScriptValue::Number(code), None))
            }
            "substring" => {
                let len = self.str_char_len_cached(&s);
                let a = args
                    .first()
                    .map_or(0usize, |v| v.to_number().max(0.0) as usize)
                    .min(len);
                let b = args
                    .get(1)
                    .map_or(len, |v| v.to_number().max(0.0) as usize)
                    .min(len);
                let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                let res = self.str_slice_chars_cached(&s, lo, hi);
                self.ensure_heap_room(res.len())?;
                Ok((ScriptValue::String(res.into()), None))
            }
            "substr" => {
                let char_len = self.str_char_len_cached(&s);
                let len = char_len as isize;
                let raw_start = args.first().map_or(0, |v| v.to_number() as isize);
                let start = resolve_slice_index(raw_start, len);
                let count = args
                    .get(1)
                    .map_or(char_len, |v| v.to_number().max(0.0) as usize);
                let end = start.saturating_add(count).min(char_len);
                let res = self.str_slice_chars_cached(&s, start, end);
                self.ensure_heap_room(res.len())?;
                Ok((ScriptValue::String(res.into()), None))
            }
            "repeat" => {
                let n = args
                    .first()
                    .map_or(0usize, |v| v.to_number().max(0.0) as usize)
                    .min(10_000);
                let res = s.repeat(n);
                self.ensure_heap_room(res.len())?;
                Ok((ScriptValue::String(res.into()), None))
            }
            "slice" => {
                let len = self.str_char_len_cached(&s) as isize;
                let to_index = |value: Option<&ScriptValue>, default: isize| match value {
                    None | Some(ScriptValue::Undefined) => default,
                    Some(v) => {
                        let n = v.to_number();
                        if n.is_nan() {
                            0
                        } else if n.is_infinite() {
                            if n.is_sign_positive() {
                                len
                            } else {
                                0
                            }
                        } else {
                            n.trunc().clamp(isize::MIN as f64, isize::MAX as f64) as isize
                        }
                    }
                };
                let start = resolve_slice_index(to_index(args.first(), 0), len);
                let end = resolve_slice_index(to_index(args.get(1), len), len);
                let res = self.str_slice_chars_cached(&s, start, end);
                self.ensure_heap_room(res.len())?;
                Ok((ScriptValue::String(res.into()), None))
            }
            "codePointAt" => {
                let idx = args.first().map_or(0.0, ScriptValue::to_number);
                if idx.is_nan() || idx < 0.0 {
                    Ok((ScriptValue::Undefined, None))
                } else {
                    let out = self
                        .str_char_at_cached(&s, idx.trunc() as usize)
                        .map_or(ScriptValue::Undefined, |c| {
                            ScriptValue::Number(f64::from(c as u32))
                        });
                    Ok((out, None))
                }
            }
            "trimStart" | "trimLeft" => {
                let res = s.trim_start_matches(is_script_space).to_string();
                self.ensure_heap_room(res.len())?;
                Ok((ScriptValue::String(res.into()), None))
            }
            "trimEnd" | "trimRight" => {
                let res = s.trim_end_matches(is_script_space).to_string();
                self.ensure_heap_room(res.len())?;
                Ok((ScriptValue::String(res.into()), None))
            }
            "padStart" | "padEnd" => {
                let target_len = args
                    .first()
                    .map_or(0usize, |v| v.to_number().max(0.0) as usize)
                    .min(65_536);
                let cur_len = self.str_char_len_cached(&s);
                if target_len <= cur_len {
                    Ok((ScriptValue::String(s), None))
                } else {
                    let pad_str = args
                        .get(1)
                        .filter(|v| !matches!(v, ScriptValue::Undefined))
                        .map_or_else(|| " ".to_string(), ScriptValue::to_js_string);
                    if pad_str.is_empty() {
                        Ok((ScriptValue::String(s), None))
                    } else {
                        let needed = target_len - cur_len;
                        let pad: String = pad_str.chars().cycle().take(needed).collect();
                        let res = if method == "padStart" {
                            format!("{pad}{s}")
                        } else {
                            format!("{s}{pad}")
                        };
                        self.ensure_heap_room(res.len())?;
                        Ok((ScriptValue::String(res.into()), None))
                    }
                }
            }
            "concat" => {
                let mut res = s.to_string();
                for a in &args {
                    res.push_str(&a.to_js_string());
                }
                self.ensure_heap_room(res.len())?;
                Ok((ScriptValue::String(res.into()), None))
            }
            "localeCompare" => {
                let other = args
                    .first()
                    .map_or_else(String::new, ScriptValue::to_js_string);
                let cmp = match s.as_str().cmp(other.as_str()) {
                    std::cmp::Ordering::Less => -1.0,
                    std::cmp::Ordering::Equal => 0.0,
                    std::cmp::Ordering::Greater => 1.0,
                };
                Ok((ScriptValue::Number(cmp), None))
            }
            "isWellFormed" => Ok((ScriptValue::Bool(true), None)),
            "normalize" | "toString" | "toLocaleString" | "valueOf" | "toWellFormed" => {
                Ok((ScriptValue::String(s), None))
            }
            "at" => {
                let len = self.str_char_len_cached(&s) as isize;
                let idx = args.first().map_or(0isize, |v| v.to_number() as isize);
                let resolved = if idx < 0 { len + idx } else { idx };
                if resolved >= 0 && resolved < len {
                    Ok((
                        self.str_char_at_cached(&s, resolved as usize)
                            .map_or(ScriptValue::Undefined, |c| {
                                ScriptValue::String(c.to_string().into())
                            }),
                        None,
                    ))
                } else {
                    Ok((ScriptValue::Undefined, None))
                }
            }
            _ => {
                let Some((tag, attribute)) = html_method(method) else {
                    return Err(self.method_type_error(format!(
                        "unknown string method '{method}' (str len {})",
                        s.len()
                    )));
                };
                // CreateHTML (ECMAScript Annex B.2.2.2.1).
                let mut res = format!("<{tag}");
                if !attribute.is_empty() {
                    let value = args
                        .first()
                        .map_or_else(|| "undefined".to_owned(), ScriptValue::to_js_string);
                    res.push_str(&format!(
                        " {attribute}=\"{}\"",
                        value.replace('"', "&quot;")
                    ));
                }
                res.push_str(&format!(">{s}</{tag}>"));
                self.ensure_heap_room(res.len())?;
                Ok((ScriptValue::String(res.into()), None))
            }
        }
    }

    pub(super) fn number_method(
        &mut self,
        n: f64,
        method: &str,
        args: Vec<ScriptValue>,
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        match method {
            "toString" => {
                let radix = match args.first() {
                    None | Some(ScriptValue::Undefined) => 10,
                    Some(value) => (value.to_number() as u32).clamp(2, 36),
                };
                let s = if radix == 10 {
                    ScriptValue::Number(n).to_js_string()
                } else if n.is_finite() {
                    crate::numconv::number_to_radix_string(n, radix)
                } else {
                    ScriptValue::Number(n).to_js_string()
                };
                self.ensure_heap_room(s.len())?;
                Ok((ScriptValue::String(s.into()), None))
            }
            "toFixed" => {
                let digits = args
                    .first()
                    .map_or(0usize, |v| (v.to_number().max(0.0) as usize).min(100));
                let s = crate::numconv::to_fixed(n, digits);
                self.ensure_heap_room(s.len())?;
                Ok((ScriptValue::String(s.into()), None))
            }
            "valueOf" => Ok((ScriptValue::Number(n), None)),
            "toPrecision" | "toExponential" => {
                let arg = args
                    .first()
                    .filter(|v| !matches!(v, ScriptValue::Undefined))
                    .map(ScriptValue::to_number);
                let out = if method == "toPrecision" {
                    crate::numconv::to_precision(n, arg)
                } else {
                    crate::numconv::to_exponential(n, arg)
                };
                match out {
                    Some(text) => Ok((ScriptValue::String(text.into()), None)),
                    None => Err(self.script_range_error(format!(
                        "{method}() argument must be between 0 and 100"
                    ))),
                }
            }
            "toLocaleString" => {
                let s = ScriptValue::Number(n).to_js_string();
                Ok((ScriptValue::String(s.into()), None))
            }
            _ => Err(self.method_type_error(format!(
                "unknown number method '{}'",
                truncate_chars(method, 64)
            ))),
        }
    }

    pub(super) fn bool_method(
        &mut self,
        b: bool,
        method: &str,
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        match method {
            "toString" => Ok((
                ScriptValue::String((if b { "true" } else { "false" }.to_string()).into()),
                None,
            )),
            "valueOf" => Ok((ScriptValue::Bool(b), None)),
            _ => Err(self.method_type_error(format!(
                "unknown boolean method '{}'",
                truncate_chars(method, 64)
            ))),
        }
    }
}

/// White space and line ends of the language: what `trim` removes. Unlike
/// [`char::is_whitespace`], the byte order mark is one and U+0085 is not.
fn is_script_space(c: char) -> bool {
    c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}')
}

/// The element and attribute of an Annex B string HTML method, such as `"x".link(url)`.
fn html_method(method: &str) -> Option<(&'static str, &'static str)> {
    Some(match method {
        "anchor" => ("a", "name"),
        "big" => ("big", ""),
        "blink" => ("blink", ""),
        "bold" => ("b", ""),
        "fixed" => ("tt", ""),
        "fontcolor" => ("font", "color"),
        "fontsize" => ("font", "size"),
        "italics" => ("i", ""),
        "link" => ("a", "href"),
        "small" => ("small", ""),
        "strike" => ("strike", ""),
        "sub" => ("sub", ""),
        "sup" => ("sup", ""),
        _ => return None,
    })
}
