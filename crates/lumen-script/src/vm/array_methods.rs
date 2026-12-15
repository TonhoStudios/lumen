//! `Array.prototype` methods on shared arrays.
//!
//! Arrays are references ([`JsArray`]), so methods that change an array change it in place and
//! every holder sees the result. Methods that call back into scripts iterate over a snapshot and
//! never keep the array locked while script code runs, so a callback may read or change the same
//! array.

use super::{
    array_has_key, estimate_value_bytes, resolve_slice_index, strict_eq, EvalAbort,
    EventRuntimeState, ScriptContext, ScriptValue,
};
use crate::array::JsArray;
use lumen_dom::Document;
use lumen_error::{record, ErrorTier, Subsystem};
use lumen_limits::BudgetCounter;

/// Result of an array method: its value, and the receiver to store back (always `None` here,
/// since the array is shared and already changed in place).
type MethodResult = Result<(ScriptValue, Option<ScriptValue>), EvalAbort>;

fn slice_bounds(args: &[ScriptValue], len: usize) -> (usize, usize) {
    let len = len as isize;
    let start = resolve_slice_index(args.first().map_or(0, |v| v.to_number() as isize), len);
    let end = resolve_slice_index(args.get(1).map_or(len, |v| v.to_number() as isize), len);
    (start, end.max(start))
}

impl ScriptContext {
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    pub(super) fn call_array_method(
        &mut self,
        doc: &mut Document,
        array: JsArray,
        method: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> MethodResult {
        match method {
            "push" => {
                self.charge_array_bytes(&args)?;
                let mut items = array.items();
                items.extend(args);
                Ok((ScriptValue::Number(items.len() as f64), None))
            }
            "pop" => {
                let popped = array.items().pop();
                let value = popped.map_or(ScriptValue::Undefined, |v| v.array_item_value().clone());
                Ok((value, None))
            }
            "shift" => {
                let mut items = array.items();
                let value = if items.is_empty() {
                    ScriptValue::Undefined
                } else {
                    items.remove(0).array_item_value().clone()
                };
                Ok((value, None))
            }
            "unshift" => {
                self.charge_array_bytes(&args)?;
                let mut items = array.items();
                items.splice(0..0, args);
                Ok((ScriptValue::Number(items.len() as f64), None))
            }
            "slice" | "subarray" => {
                let out = {
                    let items = array.items();
                    let (start, end) = slice_bounds(&args, items.len());
                    items[start..end].to_vec()
                };
                self.charge_array_bytes(&out)?;
                Ok((ScriptValue::Array(out.into()), None))
            }
            "splice" => {
                let insert_items: Vec<ScriptValue> = args.iter().skip(2).cloned().collect();
                self.charge_array_bytes(&insert_items)?;
                let mut items = array.items();
                let len = items.len();
                let start = resolve_slice_index(
                    args.first().map_or(0, |v| v.to_number() as isize),
                    len as isize,
                );
                let delete_count = args
                    .get(1)
                    .map_or(len.saturating_sub(start), |v| {
                        v.to_number().max(0.0) as usize
                    })
                    .min(len.saturating_sub(start));
                let removed: Vec<ScriptValue> = items
                    .splice(start..start + delete_count, insert_items)
                    .collect();
                Ok((ScriptValue::Array(removed.into()), None))
            }
            "concat" => {
                let mut out = array.snapshot();
                for arg in args {
                    match arg {
                        ScriptValue::Array(more) => {
                            let more = more.snapshot();
                            self.charge_array_bytes(&more)?;
                            out.extend(more);
                        }
                        other => {
                            self.alloc_heap(estimate_value_bytes(&other))?;
                            out.push(other);
                        }
                    }
                }
                Ok((ScriptValue::Array(out.into()), None))
            }
            "reverse" => {
                array.items().reverse();
                Ok((ScriptValue::Array(array), None))
            }
            "toReversed" => {
                let mut out = array.snapshot();
                out.reverse();
                self.charge_array_bytes(&out)?;
                Ok((ScriptValue::Array(out.into()), None))
            }
            "sort" => {
                let comparator = match args.first() {
                    Some(ScriptValue::Function(id)) => Some(*id),
                    _ => None,
                };
                let items = array.snapshot();
                let sorted =
                    self.sort_array_items(doc, items, comparator, fuel, call_depth, event_state)?;
                *array.items() = sorted;
                Ok((ScriptValue::Array(array), None))
            }
            "toSorted" => {
                let comparator = match args.first() {
                    Some(ScriptValue::Function(id)) => Some(*id),
                    _ => None,
                };
                let items = array.snapshot();
                let sorted =
                    self.sort_array_items(doc, items, comparator, fuel, call_depth, event_state)?;
                self.charge_array_bytes(&sorted)?;
                Ok((ScriptValue::Array(sorted.into()), None))
            }
            "fill" => {
                let fill_val = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                {
                    let mut items = array.items();
                    let len = items.len() as isize;
                    let start = args
                        .get(1)
                        .map_or(0, |v| resolve_slice_index(v.to_number() as isize, len));
                    let end = args.get(2).map_or(items.len(), |v| {
                        resolve_slice_index(v.to_number() as isize, len)
                    });
                    for slot in items.iter_mut().take(end).skip(start) {
                        *slot = fill_val.clone();
                    }
                }
                Ok((ScriptValue::Array(array), None))
            }
            "set" => {
                // TypedArray.prototype.set(source, offset)
                let offset = args
                    .get(1)
                    .map_or(0usize, |v| v.to_number().max(0.0).trunc() as usize);
                if let Some(src) = args.first() {
                    let src_items =
                        self.iterable_values(doc, src, fuel, call_depth, event_state)?;
                    let mut items = array.items();
                    for (i, v) in src_items.into_iter().enumerate() {
                        if let Some(slot) = items.get_mut(offset.saturating_add(i)) {
                            *slot = v;
                        }
                    }
                }
                Ok((ScriptValue::Undefined, None))
            }
            "indexOf" => {
                let target = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                let items = array.items();
                let from = args.get(1).map_or(0usize, |v| {
                    resolve_slice_index(v.to_number() as isize, items.len() as isize)
                });
                let found = items
                    .iter()
                    .enumerate()
                    .skip(from)
                    .find(|(_, item)| strict_eq(item, &target))
                    .map_or(-1.0, |(i, _)| i as f64);
                Ok((ScriptValue::Number(found), None))
            }
            "lastIndexOf" => {
                let target = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                let found = array
                    .items()
                    .iter()
                    .enumerate()
                    .rev()
                    .find(|(_, item)| strict_eq(item, &target))
                    .map_or(-1.0, |(i, _)| i as f64);
                Ok((ScriptValue::Number(found), None))
            }
            "includes" => {
                let target = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                let found = array.items().iter().any(|item| {
                    let item = item.array_item_value();
                    let both_nan = |a: &ScriptValue, b: &ScriptValue| {
                        matches!((a, b), (ScriptValue::Number(a), ScriptValue::Number(b))
                                if a.is_nan() && b.is_nan())
                    };
                    strict_eq(item, &target) || both_nan(item, &target)
                });
                Ok((ScriptValue::Bool(found), None))
            }
            "hasOwnProperty" => {
                let key = args
                    .first()
                    .map(ScriptValue::to_js_string)
                    .unwrap_or_default();
                let own =
                    array_has_key(&array.items(), &key) || array.named_property(&key).is_some();
                Ok((ScriptValue::Bool(own), None))
            }
            "join" | "toString" | "toLocaleString" => {
                let sep = match (method, args.first()) {
                    ("join", Some(value)) if !matches!(value, ScriptValue::Undefined) => {
                        value.to_js_string()
                    }
                    _ => ",".to_owned(),
                };
                // Joining an array that contains itself gives an empty string for that element.
                let joined = array
                    .items_unless_cyclic()
                    .map_or_else(String::new, |items| {
                        items
                            .iter()
                            .map(ScriptValue::array_item_string)
                            .collect::<Vec<_>>()
                            .join(&sep)
                    });
                self.ensure_heap_room(joined.len())?;
                Ok((ScriptValue::String(joined), None))
            }
            "at" => {
                let items = array.items();
                let len = items.len() as isize;
                let idx = args.first().map_or(0isize, |v| v.to_number() as isize);
                let resolved = if idx < 0 { len + idx } else { idx };
                let value = if (0..len).contains(&resolved) {
                    items[resolved as usize].array_item_value().clone()
                } else {
                    ScriptValue::Undefined
                };
                Ok((value, None))
            }
            // `array[Symbol.iterator]()`: an iterator over a snapshot of the elements.
            "@@iterator" => {
                let items: Vec<ScriptValue> = array
                    .items()
                    .iter()
                    .map(|value| value.array_item_value().clone())
                    .collect();
                self.charge_array_bytes(&items)?;
                let iter_id = self.iterator_new(items);
                Ok((
                    ScriptValue::Object(vec![
                        (
                            "__lumen_kind".to_string(),
                            ScriptValue::String("iterator".to_string()),
                        ),
                        (
                            "__lumen_iter_id".to_string(),
                            ScriptValue::Number(iter_id as f64),
                        ),
                    ]),
                    None,
                ))
            }
            "keys" | "values" | "entries" => {
                let out: Vec<ScriptValue> = array
                    .items()
                    .iter()
                    .enumerate()
                    .map(|(i, v)| match method {
                        "keys" => ScriptValue::Number(i as f64),
                        "values" => v.array_item_value().clone(),
                        _ => ScriptValue::Array(
                            vec![ScriptValue::Number(i as f64), v.array_item_value().clone()]
                                .into(),
                        ),
                    })
                    .collect();
                self.charge_array_bytes(&out)?;
                Ok((ScriptValue::Array(out.into()), None))
            }
            "flat" => {
                let depth = args
                    .first()
                    .filter(|value| !matches!(value, ScriptValue::Undefined))
                    .map_or(1.0, ScriptValue::to_number);
                let mut out = Vec::new();
                flatten_into(&array, depth, self.limits.max_json_depth, &mut out);
                self.charge_array_bytes(&out)?;
                Ok((ScriptValue::Array(out.into()), None))
            }
            "flatMap" => {
                let Some(&ScriptValue::Function(fn_id)) = args.first() else {
                    return Err(EvalAbort::Lumen(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_TYPE_ERROR",
                        "Array.prototype.flatMap expects a function",
                    )));
                };
                let this_arg = args.get(1).cloned();
                let items = array.snapshot();
                let mut out = Vec::new();
                for (idx, item) in items.into_iter().enumerate() {
                    self.step_fuel(fuel)?;
                    if item.is_array_hole() {
                        continue;
                    }
                    let call_args = vec![
                        item,
                        ScriptValue::Number(idx as f64),
                        ScriptValue::Array(array.clone()),
                    ];
                    let mapped = self.call_fn_with_this(
                        doc,
                        fn_id,
                        call_args,
                        this_arg.clone(),
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?;
                    match mapped {
                        ScriptValue::Array(inner) => {
                            out.extend(inner.snapshot().into_iter().filter(|v| !v.is_array_hole()))
                        }
                        other => out.push(other),
                    }
                }
                self.charge_array_bytes(&out)?;
                Ok((ScriptValue::Array(out.into()), None))
            }
            "map" | "filter" | "some" | "every" | "find" | "findIndex" | "forEach" => {
                let Some(&ScriptValue::Function(fn_id)) = args.first() else {
                    return Err(EvalAbort::Lumen(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_TYPE_ERROR",
                        format!("Array.prototype.{method} expects a function"),
                    )));
                };
                let this_arg = args.get(1).cloned();
                let items = array.snapshot();
                let mut out = Vec::new();
                for (idx, item) in items.into_iter().enumerate() {
                    self.step_fuel(fuel)?;
                    let is_hole = item.is_array_hole();
                    if is_hole && !matches!(method, "map" | "find" | "findIndex") {
                        continue;
                    }
                    if is_hole && method == "map" {
                        out.push(item);
                        continue;
                    }
                    let item = item.array_item_value().clone();
                    let result = self.call_user_fn_with_this(
                        doc,
                        fn_id,
                        vec![
                            item.clone(),
                            ScriptValue::Number(idx as f64),
                            ScriptValue::Array(array.clone()),
                        ],
                        this_arg.clone(),
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?;
                    match method {
                        "map" => out.push(result),
                        "filter" if result.is_truthy() => out.push(item),
                        "some" if result.is_truthy() => return Ok((ScriptValue::Bool(true), None)),
                        "every" if !result.is_truthy() => {
                            return Ok((ScriptValue::Bool(false), None))
                        }
                        "find" if result.is_truthy() => return Ok((item, None)),
                        "findIndex" if result.is_truthy() => {
                            return Ok((ScriptValue::Number(idx as f64), None))
                        }
                        _ => {}
                    }
                }
                match method {
                    "map" | "filter" => {
                        self.charge_array_bytes(&out)?;
                        Ok((ScriptValue::Array(out.into()), None))
                    }
                    "some" => Ok((ScriptValue::Bool(false), None)),
                    "every" => Ok((ScriptValue::Bool(true), None)),
                    "findIndex" => Ok((ScriptValue::Number(-1.0), None)),
                    _ => Ok((ScriptValue::Undefined, None)),
                }
            }
            "reduce" => {
                let Some(&ScriptValue::Function(fn_id)) = args.first() else {
                    return Ok((ScriptValue::Undefined, None));
                };
                let items = array.snapshot();
                let (mut acc, start_idx) = if args.len() >= 2 {
                    (args[1].clone(), 0usize)
                } else if let Some((index, first)) = items
                    .iter()
                    .enumerate()
                    .find(|(_, value)| !value.is_array_hole())
                {
                    (first.clone(), index + 1)
                } else {
                    return Ok((ScriptValue::Undefined, None));
                };
                for (idx, item) in items.into_iter().enumerate().skip(start_idx) {
                    self.step_fuel(fuel)?;
                    if item.is_array_hole() {
                        continue;
                    }
                    acc = self.call_user_fn(
                        doc,
                        fn_id,
                        vec![
                            acc,
                            item,
                            ScriptValue::Number(idx as f64),
                            ScriptValue::Array(array.clone()),
                        ],
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?;
                }
                Ok((acc, None))
            }
            // `item` and `getNamedItem` of the collections Lumen hands out as arrays
            // (`childNodes`, `querySelectorAll`, `attributes`).
            "item" => Ok((
                args.first()
                    .map(ScriptValue::to_number)
                    .filter(|n| n.is_finite() && *n >= 0.0)
                    .and_then(|n| array.items().get(n as usize).cloned())
                    .filter(|item| !item.is_array_hole())
                    .unwrap_or(ScriptValue::Null),
                None,
            )),
            "getNamedItem" => {
                let name = args
                    .first()
                    .map(ScriptValue::to_js_string)
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let items = array.items();
                let found = items.iter().find(|item| {
                    self.object_properties(item).is_some_and(|pairs| {
                        pairs.iter().any(|(k, v)| {
                            k == "name" && v.to_js_string().eq_ignore_ascii_case(&name)
                        })
                    })
                });
                Ok((found.cloned().unwrap_or(ScriptValue::Null), None))
            }
            "findLast" | "findLastIndex" => {
                let Some(&ScriptValue::Function(fn_id)) = args.first() else {
                    return Err(EvalAbort::Lumen(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_TYPE_ERROR",
                        format!("Array.prototype.{method} expects a function"),
                    )));
                };
                let this_arg = args.get(1).cloned();
                let items = array.snapshot();
                for (idx, item) in items.into_iter().enumerate().rev() {
                    self.step_fuel(fuel)?;
                    let item = item.array_item_value().clone();
                    let hit = self
                        .call_user_fn_with_this(
                            doc,
                            fn_id,
                            vec![
                                item.clone(),
                                ScriptValue::Number(idx as f64),
                                ScriptValue::Array(array.clone()),
                            ],
                            this_arg.clone(),
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?
                        .is_truthy();
                    if hit {
                        return Ok((
                            if method == "findLast" {
                                item
                            } else {
                                ScriptValue::Number(idx as f64)
                            },
                            None,
                        ));
                    }
                }
                Ok((
                    if method == "findLast" {
                        ScriptValue::Undefined
                    } else {
                        ScriptValue::Number(-1.0)
                    },
                    None,
                ))
            }
            "reduceRight" => {
                let Some(&ScriptValue::Function(fn_id)) = args.first() else {
                    return Err(EvalAbort::Lumen(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_TYPE_ERROR",
                        "Array.prototype.reduceRight expects a function",
                    )));
                };
                let items = array.snapshot();
                let mut indices = (0..items.len())
                    .rev()
                    .filter(|&i| !items[i].is_array_hole());
                let mut acc = if args.len() >= 2 {
                    args[1].clone()
                } else if let Some(first) = indices.next() {
                    items[first].clone()
                } else {
                    return Err(EvalAbort::Lumen(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_TYPE_ERROR",
                        "reduceRight of empty array with no initial value",
                    )));
                };
                for idx in indices {
                    self.step_fuel(fuel)?;
                    acc = self.call_user_fn(
                        doc,
                        fn_id,
                        vec![
                            acc,
                            items[idx].clone(),
                            ScriptValue::Number(idx as f64),
                            ScriptValue::Array(array.clone()),
                        ],
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?;
                }
                Ok((acc, None))
            }
            "with" => {
                let mut items: Vec<ScriptValue> = array
                    .items()
                    .iter()
                    .map(|v| v.array_item_value().clone())
                    .collect();
                let len = items.len() as isize;
                let idx = args.first().map_or(0isize, |v| v.to_number() as isize);
                let resolved = if idx < 0 { len + idx } else { idx };
                if !(0..len).contains(&resolved) {
                    return Err(EvalAbort::Lumen(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_RANGE_ERROR",
                        format!("Array.prototype.with index {idx} out of range"),
                    )));
                }
                items[resolved as usize] = args.get(1).cloned().unwrap_or(ScriptValue::Undefined);
                self.charge_array_bytes(&items)?;
                Ok((ScriptValue::Array(items.into()), None))
            }
            "toSpliced" => {
                let mut items: Vec<ScriptValue> = array
                    .items()
                    .iter()
                    .map(|v| v.array_item_value().clone())
                    .collect();
                let len = items.len() as isize;
                let start =
                    resolve_slice_index(args.first().map_or(0, |v| v.to_number() as isize), len);
                let delete = match args.get(1) {
                    None if args.is_empty() => 0,
                    None => items.len() - start,
                    Some(v) => (v.to_number().max(0.0) as usize).min(items.len() - start),
                };
                items.splice(start..start + delete, args.iter().skip(2).cloned());
                self.charge_array_bytes(&items)?;
                Ok((ScriptValue::Array(items.into()), None))
            }
            "copyWithin" => {
                let items = array.snapshot();
                let len = items.len() as isize;
                let num = |i: usize, default: isize| {
                    args.get(i)
                        .filter(|v| !matches!(v, ScriptValue::Undefined))
                        .map_or(default, |v| v.to_number() as isize)
                };
                let target = resolve_slice_index(num(0, 0), len);
                let start = resolve_slice_index(num(1, 0), len);
                let end = resolve_slice_index(num(2, len), len);
                let count = end.saturating_sub(start).min(items.len() - target);
                {
                    let mut live = array.items();
                    for k in 0..count {
                        if let Some(slot) = live.get_mut(target + k) {
                            *slot = items[start + k].clone();
                        }
                    }
                }
                Ok((ScriptValue::Array(array), None))
            }
            _ => Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                format!("unknown array method '{method}' {}", self.describe_origin()),
            ))),
        }
    }

    /// Sorts like `Array.prototype.sort`: a stable merge sort that calls `comparator` when one
    /// is given and otherwise compares string forms. `undefined` values go last, holes after them.
    fn sort_array_items(
        &mut self,
        doc: &mut Document,
        items: Vec<ScriptValue>,
        comparator: Option<usize>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<Vec<ScriptValue>, EvalAbort> {
        let mut holes = 0usize;
        let mut undefined = 0usize;
        let mut values = Vec::with_capacity(items.len());
        for item in items {
            match item {
                ScriptValue::ArrayHole => holes += 1,
                ScriptValue::Undefined => undefined += 1,
                other => values.push(other),
            }
        }
        let mut width = 1usize;
        while width < values.len() {
            let mut merged = Vec::with_capacity(values.len());
            let mut chunks = values.chunks(width * 2);
            for chunk in chunks.by_ref() {
                let (left, right) = chunk.split_at(width.min(chunk.len()));
                let (mut i, mut j) = (0usize, 0usize);
                while i < left.len() && j < right.len() {
                    self.step_fuel(fuel)?;
                    let right_first = match comparator {
                        Some(fn_id) => {
                            let order = self.call_user_fn(
                                doc,
                                fn_id,
                                vec![left[i].clone(), right[j].clone()],
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?;
                            order.to_number() > 0.0
                        }
                        None => left[i].to_js_string() > right[j].to_js_string(),
                    };
                    if right_first {
                        merged.push(right[j].clone());
                        j += 1;
                    } else {
                        merged.push(left[i].clone());
                        i += 1;
                    }
                }
                merged.extend_from_slice(&left[i..]);
                merged.extend_from_slice(&right[j..]);
            }
            values = merged;
            width *= 2;
        }
        values.extend(std::iter::repeat_n(ScriptValue::Undefined, undefined));
        values.extend(std::iter::repeat_n(ScriptValue::ArrayHole, holes));
        Ok(values)
    }
}

/// `array.flat(depth)`. `nesting` bounds `flat(Infinity)` on arrays that contain themselves.
fn flatten_into(array: &JsArray, depth: f64, nesting: usize, out: &mut Vec<ScriptValue>) {
    for item in array.snapshot() {
        match item {
            ScriptValue::Array(inner) if depth >= 1.0 && nesting > 0 => {
                flatten_into(&inner, depth - 1.0, nesting - 1, out);
            }
            ScriptValue::ArrayHole => {}
            other => out.push(other),
        }
    }
}
