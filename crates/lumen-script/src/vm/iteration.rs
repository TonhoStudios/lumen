//! The iteration protocol: what `for...of`, spread, destructuring and `yield*` go through.
//!
//! Built-in iterables are read directly. Other objects go through their `[Symbol.iterator]`
//! method and the `next()` of what it returns, one value at a time, so a loop that stops early
//! also stops the iterator.

use lumen_dom::Document;
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::BudgetCounter;

use super::coroutines::Resume;
use super::{
    host_object_tag, host_usize_field, EvalAbort, EventRuntimeState, JsArray, ReceiverKey,
    ScriptContext, ScriptValue,
};

/// The most values one operation collects from an iterator at once.
const MAX_ITERATION_VALUES: usize = 100_000;

/// An iteration in progress.
#[derive(Debug, Clone)]
pub(super) enum ScriptIterator {
    /// An array, read as it is when each element is reached.
    Array(JsArray, usize),
    /// Values known in advance (characters, map entries, object keys).
    Values(std::vec::IntoIter<ScriptValue>),
    /// A built-in iterator object, by its index in `iterators`.
    Builtin(usize),
    /// A generator object, by its index in `coroutines`.
    Generator(usize),
    /// An object with a `next` method.
    Script(ScriptValue),
}

impl ScriptContext {
    /// `{ value, done }`.
    pub(super) fn iterator_result(
        &mut self,
        value: ScriptValue,
        done: bool,
    ) -> Result<ScriptValue, LumenError> {
        self.alloc_plain_object(vec![
            ("value".to_string(), value),
            ("done".to_string(), ScriptValue::Bool(done)),
        ])
    }

    /// Starts iterating over `value`, as `for (x of value)` does.
    pub(super) fn open_iterator(
        &mut self,
        doc: &mut Document,
        value: &ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptIterator, EvalAbort> {
        if let Some(iterator) = self.builtin_iterator(doc, value)? {
            return Ok(iterator);
        }
        if matches!(value, ScriptValue::Object(_) | ScriptValue::ObjectRef(_)) {
            let method = self.read_script_property(
                doc,
                value,
                &ReceiverKey::Named("@@iterator"),
                fuel,
                depth,
                event.as_deref_mut(),
            )?;
            if let ScriptValue::Function(fn_id) = method {
                let iterator = self.call_fn_with_this(
                    doc,
                    fn_id,
                    Vec::new(),
                    Some(value.clone()),
                    fuel,
                    depth,
                    event,
                )?;
                return Ok(match &iterator {
                    ScriptValue::Object(pairs)
                        if matches!(host_object_tag(pairs), Some("iterator" | "generator")) =>
                    {
                        self.builtin_iterator(doc, &iterator)?
                            .unwrap_or(ScriptIterator::Script(iterator))
                    }
                    _ => ScriptIterator::Script(iterator),
                });
            }
        }
        Err(EvalAbort::Lumen(self.not_iterable_error(value)))
    }

    /// The iterator over a built-in iterable; `None` when `value` is not one.
    fn builtin_iterator(
        &mut self,
        doc: &Document,
        value: &ScriptValue,
    ) -> Result<Option<ScriptIterator>, LumenError> {
        Ok(match value {
            ScriptValue::Array(items) if items.named_property("@@iterator").is_none() => {
                Some(ScriptIterator::Array(items.clone(), 0))
            }
            ScriptValue::Object(pairs) if matches!(host_object_tag(pairs), Some("map" | "set")) => {
                self.live_collection_iterator(value)
                    .map(ScriptIterator::Builtin)
            }
            ScriptValue::Object(pairs) => match host_object_tag(pairs) {
                Some("iterator") => {
                    host_usize_field(pairs, "__lumen_iter_id").map(ScriptIterator::Builtin)
                }
                Some("generator") => Self::sync_generator_id(value).map(ScriptIterator::Generator),
                Some("style") => {
                    let props = crate::dom_api::inline_style_property_names(doc, pairs);
                    let values: Vec<ScriptValue> = props
                        .into_iter()
                        .map(|name| ScriptValue::String(name.into()))
                        .collect();
                    Some(ScriptIterator::Values(values.into_iter()))
                }
                _ => self
                    .builtin_iterable_items(value)?
                    .map(|items| ScriptIterator::Values(items.into_iter())),
            },
            _ => self
                .builtin_iterable_items(value)?
                .map(|items| ScriptIterator::Values(items.into_iter())),
        })
    }

    /// The next value of `iterator`; `None` once it is done.
    pub(super) fn iterator_step(
        &mut self,
        doc: &mut Document,
        iterator: &mut ScriptIterator,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<Option<ScriptValue>, EvalAbort> {
        match iterator {
            ScriptIterator::Array(array, position) => {
                let value = array
                    .items()
                    .get(*position)
                    .map(|value| value.array_item_value().clone());
                *position += 1;
                Ok(value)
            }
            ScriptIterator::Values(values) => Ok(values.next()),
            ScriptIterator::Builtin(id) => {
                Ok(self.builtin_iterator_next(*id).map_err(EvalAbort::Lumen)?)
            }
            ScriptIterator::Generator(id) => {
                let (value, done) = self.resume_generator(
                    doc,
                    *id,
                    Resume::Next(ScriptValue::Undefined),
                    fuel,
                    depth,
                    event,
                )?;
                Ok((!done).then_some(value))
            }
            ScriptIterator::Script(object) => {
                let object = object.clone();
                let (step, _) = self.call_method(
                    doc,
                    object,
                    "next",
                    Vec::new(),
                    fuel,
                    depth,
                    event.as_deref_mut(),
                )?;
                let (value, done) = self.read_step(doc, &step, fuel, depth, event)?;
                Ok((!done).then_some(value))
            }
        }
    }

    /// Reads the `{ value, done }` an iterator returned.
    pub(super) fn read_step(
        &mut self,
        doc: &mut Document,
        step: &ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<(ScriptValue, bool), EvalAbort> {
        if !matches!(step, ScriptValue::Object(_) | ScriptValue::ObjectRef(_)) {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                format!(
                    "iterator result is not an object (it is {}) {}",
                    step.type_of(),
                    self.describe_origin()
                ),
            )));
        }
        let done = self
            .read_script_property(
                doc,
                step,
                &ReceiverKey::Named("done"),
                fuel,
                depth,
                event.as_deref_mut(),
            )?
            .is_truthy();
        let value =
            self.read_script_property(doc, step, &ReceiverKey::Named("value"), fuel, depth, event)?;
        Ok((value, done))
    }

    /// Tells `iterator` that no more values are wanted, by calling its `return()`.
    pub(super) fn close_iterator(
        &mut self,
        doc: &mut Document,
        iterator: &ScriptIterator,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<(), EvalAbort> {
        match iterator {
            ScriptIterator::Generator(id) => {
                self.resume_generator(
                    doc,
                    *id,
                    Resume::Return(ScriptValue::Undefined),
                    fuel,
                    depth,
                    event,
                )?;
            }
            ScriptIterator::Script(object) => {
                let method = self.read_script_property(
                    doc,
                    object,
                    &ReceiverKey::Named("return"),
                    fuel,
                    depth,
                    event.as_deref_mut(),
                )?;
                if let ScriptValue::Function(fn_id) = method {
                    self.call_fn_with_this(
                        doc,
                        fn_id,
                        Vec::new(),
                        Some(object.clone()),
                        fuel,
                        depth,
                        event,
                    )?;
                }
            }
            ScriptIterator::Array(..) | ScriptIterator::Values(_) | ScriptIterator::Builtin(_) => {}
        }
        Ok(())
    }

    /// `Array.from(value, mapper)`: each value is mapped as soon as it is read, and the
    /// iterator is told to stop when the mapper throws.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn map_iterable(
        &mut self,
        doc: &mut Document,
        value: &ScriptValue,
        (mapper, this): (usize, Option<ScriptValue>),
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<Vec<ScriptValue>, EvalAbort> {
        let mut iterator = self.open_iterator(doc, value, fuel, depth, event.as_deref_mut())?;
        let mut mapped = Vec::new();
        while let Some(item) =
            self.iterator_step(doc, &mut iterator, fuel, depth, event.as_deref_mut())?
        {
            self.step_fuel(fuel)?;
            let outcome = self.call_user_fn_with_this(
                doc,
                mapper,
                vec![item, ScriptValue::Number(mapped.len() as f64)],
                this.clone(),
                fuel,
                depth,
                event.as_deref_mut(),
            );
            match outcome {
                Ok(value) => {
                    self.charge_large_string(&value)?;
                    self.alloc_heap(super::estimate_value_bytes(&value))?;
                    mapped.push(value);
                }
                Err(err) => {
                    // The error of the mapper is the one the caller sees.
                    let _closed = self.close_iterator(doc, &iterator, fuel, depth, event);
                    return Err(err);
                }
            }
        }
        Ok(mapped)
    }

    /// All the values `[...value]` and `Array.from(value)` see.
    pub(super) fn iterable_values(
        &mut self,
        doc: &mut Document,
        value: &ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<Vec<ScriptValue>, EvalAbort> {
        let mut iterator = self.open_iterator(doc, value, fuel, depth, event.as_deref_mut())?;
        match iterator {
            ScriptIterator::Values(values) => return Ok(values.collect()),
            ScriptIterator::Array(array, _) => {
                return Ok(array
                    .items()
                    .iter()
                    .map(|value| value.array_item_value().clone())
                    .collect())
            }
            _ => {}
        }
        let mut values = Vec::new();
        while let Some(value) =
            self.iterator_step(doc, &mut iterator, fuel, depth, event.as_deref_mut())?
        {
            self.step_fuel(fuel)?;
            if values.len() >= MAX_ITERATION_VALUES {
                return Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_ITERATION_LIMIT",
                    format!("an iterator gave more than {MAX_ITERATION_VALUES} values"),
                )));
            }
            values.push(value);
        }
        self.charge_array_bytes(&values)?;
        Ok(values)
    }

    pub(super) fn not_iterable_error(&self, value: &ScriptValue) -> LumenError {
        let what = match value {
            ScriptValue::Object(pairs) => {
                format!("object tag: {}", host_object_tag(pairs).unwrap_or("none"))
            }
            ScriptValue::Null => "type: null".to_string(),
            other => format!("type: {}", other.type_of()),
        };
        record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_TYPE_ERROR",
            format!("value is not iterable ({what}) {}", self.describe_origin()),
        )
    }
}
