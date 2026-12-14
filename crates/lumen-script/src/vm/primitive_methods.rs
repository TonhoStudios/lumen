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
                .or_else(|| {
                    self.fn_prototype_raw_property(self.host_fns.array, method)
                        .filter(|v| matches!(v, ScriptValue::Function(id) if !matches!(self.functions.get(*id), Some(CallableFn::Host(HostBuiltin::ArrayMethod(_))))))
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
            self.call_array_method(doc, array, method, args, fuel, call_depth, event_state)
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn string_method(
        &mut self,
        doc: &mut Document,
        s: String,
        method: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        match method {
            "hasOwnProperty" | "propertyIsEnumerable" => {
                let key = args
                    .first()
                    .map(ScriptValue::to_js_string)
                    .unwrap_or_default();
                let found = key == "length"
                    || key
                        .parse::<usize>()
                        .is_ok_and(|idx| idx < s.chars().count());
                Ok((ScriptValue::Bool(found), None))
            }
            "trim" => {
                let res = s.trim().to_string();
                self.ensure_heap_room(res.len())?;
                Ok((ScriptValue::String(res), None))
            }
            "toUpperCase" => {
                let res = s.to_uppercase();
                self.ensure_heap_room(res.len())?;
                Ok((ScriptValue::String(res), None))
            }
            "toLowerCase" => {
                let res = s.to_lowercase();
                self.ensure_heap_room(res.len())?;
                Ok((ScriptValue::String(res), None))
            }
            "includes" => {
                let sub = args
                    .first()
                    .map(ScriptValue::to_js_string)
                    .unwrap_or_default();
                Ok((ScriptValue::Bool(s.contains(&sub)), None))
            }
            "startsWith" => {
                let pre = args
                    .first()
                    .map(ScriptValue::to_js_string)
                    .unwrap_or_default();
                Ok((ScriptValue::Bool(s.starts_with(&pre)), None))
            }
            "endsWith" => {
                let suf = args
                    .first()
                    .map(ScriptValue::to_js_string)
                    .unwrap_or_default();
                Ok((ScriptValue::Bool(s.ends_with(&suf)), None))
            }
            "split" => {
                let parts: Vec<ScriptValue> = if let Some(ScriptValue::Object(re_pairs)) =
                    args.first()
                {
                    if host_object_tag(re_pairs) == Some("regexp") {
                        let (pat, flags) = extract_regexp_parts(re_pairs);
                        regex_split(&pat, &flags, &s, DEFAULT_REGEX_STEPS)
                            .unwrap_or_else(|()| vec![Some(s.clone())])
                            .into_iter()
                            .map(|part| part.map_or(ScriptValue::Undefined, ScriptValue::String))
                            .collect()
                    } else {
                        let sep = ScriptValue::Object(re_pairs.clone()).to_js_string();
                        s.split(&sep)
                            .map(|part| ScriptValue::String(part.to_string()))
                            .collect()
                    }
                } else {
                    let sep = args
                        .first()
                        .map(ScriptValue::to_js_string)
                        .unwrap_or_default();
                    if sep.is_empty() {
                        s.chars()
                            .map(|c| ScriptValue::String(c.to_string()))
                            .collect()
                    } else {
                        s.split(&sep)
                            .map(|part| ScriptValue::String(part.to_string()))
                            .collect()
                    }
                };
                self.charge_array_bytes(&parts)?;
                Ok((ScriptValue::Array(JsArray::from(parts)), None))
            }
            "replace" | "replaceAll" => {
                let out = self.string_replace(
                    doc,
                    &s,
                    &args,
                    method == "replaceAll",
                    fuel,
                    call_depth,
                    event_state,
                )?;
                Ok((ScriptValue::String(out), None))
            }
            "match" => {
                let (pat, flags) = match args.first() {
                    Some(ScriptValue::Object(re_pairs))
                        if host_object_tag(re_pairs) == Some("regexp") =>
                    {
                        extract_regexp_parts(re_pairs)
                    }
                    Some(v) => (v.to_js_string(), String::new()),
                    None => (String::new(), String::new()),
                };
                if !flags.contains('g') {
                    return Ok((self.match_with_groups(&pat, &flags, &s)?, None));
                }
                let hits =
                    regex_match_all(&pat, &flags, &s, DEFAULT_REGEX_STEPS).unwrap_or_default();
                if hits.is_empty() {
                    Ok((ScriptValue::Null, None))
                } else {
                    let arr: Vec<ScriptValue> = hits.into_iter().map(ScriptValue::String).collect();
                    self.charge_array_bytes(&arr)?;
                    Ok((ScriptValue::Array(JsArray::from(arr)), None))
                }
            }
            "search" => {
                let (pat, flags) = match args.first() {
                    Some(ScriptValue::Object(re_pairs))
                        if host_object_tag(re_pairs) == Some("regexp") =>
                    {
                        extract_regexp_parts(re_pairs)
                    }
                    Some(v) => (v.to_js_string(), String::new()),
                    None => (String::new(), String::new()),
                };
                let idx = regex_find_chars(&pat, &flags, &s, 0, DEFAULT_REGEX_STEPS)
                    .unwrap_or(None)
                    .map_or(-1.0, |(start, _)| start as f64);
                Ok((ScriptValue::Number(idx), None))
            }
            "indexOf" => {
                let needle = args
                    .first()
                    .map(ScriptValue::to_js_string)
                    .unwrap_or_default();
                let from = args
                    .get(1)
                    .map_or(0usize, |v| v.to_number().max(0.0) as usize);
                Ok((ScriptValue::Number(str_index_of(&s, &needle, from)), None))
            }
            "lastIndexOf" => {
                let needle = args
                    .first()
                    .map(ScriptValue::to_js_string)
                    .unwrap_or_default();
                Ok((ScriptValue::Number(str_last_index_of(&s, &needle)), None))
            }
            "charAt" => {
                let idx = args
                    .first()
                    .map_or(0usize, |v| v.to_number().max(0.0) as usize);
                let ch = self
                    .str_char_at_cached(&s, idx)
                    .map_or_else(String::new, |c| c.to_string());
                Ok((ScriptValue::String(ch), None))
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
                Ok((ScriptValue::String(res), None))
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
                Ok((ScriptValue::String(res), None))
            }
            "repeat" => {
                let n = args
                    .first()
                    .map_or(0usize, |v| v.to_number().max(0.0) as usize)
                    .min(10_000);
                let res = s.repeat(n);
                self.ensure_heap_room(res.len())?;
                Ok((ScriptValue::String(res), None))
            }
            "slice" => {
                let len = self.str_char_len_cached(&s) as isize;
                let raw_start = args.first().map_or(0, |v| v.to_number() as isize);
                let raw_end = args.get(1).map_or(len, |v| v.to_number() as isize);
                let start = resolve_slice_index(raw_start, len);
                let end = resolve_slice_index(raw_end, len);
                let res = self.str_slice_chars_cached(&s, start, end);
                self.ensure_heap_room(res.len())?;
                Ok((ScriptValue::String(res), None))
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
                let res = s.trim_start().to_string();
                self.ensure_heap_room(res.len())?;
                Ok((ScriptValue::String(res), None))
            }
            "trimEnd" | "trimRight" => {
                let res = s.trim_end().to_string();
                self.ensure_heap_room(res.len())?;
                Ok((ScriptValue::String(res), None))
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
                        Ok((ScriptValue::String(res), None))
                    }
                }
            }
            "concat" => {
                let mut res = s;
                for a in &args {
                    res.push_str(&a.to_js_string());
                }
                self.ensure_heap_room(res.len())?;
                Ok((ScriptValue::String(res), None))
            }
            "localeCompare" => {
                let other = args
                    .first()
                    .map_or_else(String::new, ScriptValue::to_js_string);
                let cmp = match s.cmp(&other) {
                    std::cmp::Ordering::Less => -1.0,
                    std::cmp::Ordering::Equal => 0.0,
                    std::cmp::Ordering::Greater => 1.0,
                };
                Ok((ScriptValue::Number(cmp), None))
            }
            "normalize" | "toString" | "valueOf" => Ok((ScriptValue::String(s), None)),
            "at" => {
                let len = self.str_char_len_cached(&s) as isize;
                let idx = args.first().map_or(0isize, |v| v.to_number() as isize);
                let resolved = if idx < 0 { len + idx } else { idx };
                if resolved >= 0 && resolved < len {
                    Ok((
                        self.str_char_at_cached(&s, resolved as usize)
                            .map_or(ScriptValue::Undefined, |c| {
                                ScriptValue::String(c.to_string())
                            }),
                        None,
                    ))
                } else {
                    Ok((ScriptValue::Undefined, None))
                }
            }
            _ => Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                format!(
                    "unknown string method '{method}' (str len {}) {}",
                    s.len(),
                    self.describe_origin()
                ),
            ))),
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
                let radix = args
                    .first()
                    .map_or(10u32, |v| (v.to_number() as u32).clamp(2, 36));
                let s = if radix == 10 {
                    ScriptValue::Number(n).to_js_string()
                } else if n.is_finite() {
                    format_int_radix(n.trunc() as i64, radix)
                } else {
                    ScriptValue::Number(n).to_js_string()
                };
                self.ensure_heap_room(s.len())?;
                Ok((ScriptValue::String(s), None))
            }
            "toFixed" => {
                let digits = args
                    .first()
                    .map_or(0usize, |v| (v.to_number().max(0.0) as usize).min(100));
                let s = crate::numconv::to_fixed(n, digits);
                self.ensure_heap_room(s.len())?;
                Ok((ScriptValue::String(s), None))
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
                    Some(text) => Ok((ScriptValue::String(text), None)),
                    None => Err(EvalAbort::Lumen(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_RANGE_ERROR",
                        format!(
                            "{method}() argument must be between 0 and 100 {}",
                            self.describe_origin()
                        ),
                    ))),
                }
            }
            "toLocaleString" => {
                let s = ScriptValue::Number(n).to_js_string();
                Ok((ScriptValue::String(s), None))
            }
            _ => Ok((ScriptValue::Undefined, None)),
        }
    }

    pub(super) fn bool_method(
        &mut self,
        b: bool,
        method: &str,
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        match method {
            "toString" => Ok((
                ScriptValue::String(if b { "true" } else { "false" }.to_string()),
                None,
            )),
            "valueOf" => Ok((ScriptValue::Bool(b), None)),
            _ => Ok((ScriptValue::Undefined, None)),
        }
    }
}
