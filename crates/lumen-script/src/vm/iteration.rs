//! The iteration protocol for objects scripts define: `[Symbol.iterator]()` returning an
//! object whose `next()` gives `{ value, done }`.
//!
//! Built-in iterables (arrays, strings, maps, sets and iterators) are read directly; other
//! objects go through their `[Symbol.iterator]` method. The values are collected at once, up
//! to [`MAX_ITERATION_VALUES`], which stops iterators that never finish.

use lumen_dom::Document;
use lumen_error::{record, ErrorTier, Subsystem};
use lumen_limits::BudgetCounter;

use super::{EvalAbort, EventRuntimeState, ReceiverKey, ScriptContext, ScriptValue};

/// The most values one iteration of a script-defined iterator collects.
const MAX_ITERATION_VALUES: usize = 100_000;

impl ScriptContext {
    /// The values `for...of`, spread, `Array.from` and `yield*` see in `value`.
    pub(super) fn iterable_values(
        &mut self,
        doc: &mut Document,
        value: &ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<Vec<ScriptValue>, EvalAbort> {
        let not_iterable = match self.extract_iterable_items(value) {
            Ok(items) => return Ok(items),
            Err(err) => err,
        };
        if !matches!(value, ScriptValue::Object(_) | ScriptValue::ObjectRef(_)) {
            return Err(EvalAbort::Lumen(not_iterable));
        }
        let method = self.read_script_property(
            doc,
            value,
            &ReceiverKey::Named("@@iterator"),
            fuel,
            depth,
            event.as_deref_mut(),
        )?;
        let ScriptValue::Function(fn_id) = method else {
            return Err(EvalAbort::Lumen(not_iterable));
        };
        let iterator = self.call_fn_with_this(
            doc,
            fn_id,
            Vec::new(),
            Some(value.clone()),
            fuel,
            depth,
            event.as_deref_mut(),
        )?;
        if let Ok(items) = self.extract_iterable_items(&iterator) {
            return Ok(items);
        }
        let mut values = Vec::new();
        loop {
            self.step_fuel(fuel)?;
            let (step, _) = self.call_method(
                doc,
                iterator.clone(),
                "next",
                Vec::new(),
                fuel,
                depth,
                event.as_deref_mut(),
            )?;
            let done = self.read_script_property(
                doc,
                &step,
                &ReceiverKey::Named("done"),
                fuel,
                depth,
                event.as_deref_mut(),
            )?;
            if done.is_truthy() {
                return Ok(values);
            }
            if values.len() >= MAX_ITERATION_VALUES {
                return Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_ITERATION_LIMIT",
                    format!("an iterator gave more than {MAX_ITERATION_VALUES} values"),
                )));
            }
            values.push(self.read_script_property(
                doc,
                &step,
                &ReceiverKey::Named("value"),
                fuel,
                depth,
                event.as_deref_mut(),
            )?);
        }
    }
}
