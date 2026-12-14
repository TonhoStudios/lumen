//! Generator functions (`function*`), run eagerly.
//!
//! The parser turns the body of a generator into an arrow function passed to
//! `__lumen_generator`, and each `yield v` / `yield* xs` into a call of `__lumen_yield` /
//! `__lumen_yield_all`. Calling the generator runs the whole body at once, collecting the
//! yielded values, and returns an iterator over them.
//!
//! What this does not do: the body runs when the generator is called, not as `next()` is
//! called; `yield` evaluates to `undefined` (values passed to `next(v)` are ignored); a
//! generator that keeps yielding stops after [`MAX_YIELDS`] values, which is logged. Bundles
//! mostly use generators to build finite sequences, which this covers.

use lumen_dom::Document;
use lumen_error::{record, report_error, ErrorTier, LumenError, Subsystem};
use lumen_limits::BudgetCounter;

use super::{CallableFn, EvalAbort, EventRuntimeState, ScriptContext, ScriptValue};

/// Global binding the parser calls with the body of a generator.
pub(crate) const RUN_BINDING: &str = "__lumen_generator";
/// Global binding the parser calls for `yield value`.
pub(crate) const YIELD_BINDING: &str = "__lumen_yield";
/// Global binding the parser calls for `yield* iterable`.
pub(crate) const YIELD_ALL_BINDING: &str = "__lumen_yield_all";

/// The most values one generator call collects before it is stopped.
const MAX_YIELDS: usize = 10_000;

/// Error code that stops a generator body once it has yielded [`MAX_YIELDS`] values; the
/// generator call catches it, so scripts never see it.
const LIMIT_CODE: &str = "SCRIPT_GENERATOR_LIMIT";

impl ScriptContext {
    /// `__lumen_generator(body)`: runs `body` and returns an iterator over what it yielded.
    pub(super) fn run_generator(
        &mut self,
        doc: &mut Document,
        body: ScriptValue,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let ScriptValue::Function(fn_id) = body else {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                "generator body is not a function",
            )));
        };
        self.generator_buffers.push(Vec::new());
        let result = self.call_user_fn(doc, fn_id, Vec::new(), fuel, call_depth, event_state);
        let items = self.generator_buffers.pop().unwrap_or_default();
        match result {
            Ok(_) => {}
            Err(EvalAbort::Lumen(err)) if err.code == LIMIT_CODE => {
                let name = match self.functions.get(fn_id) {
                    Some(CallableFn::User { .. }) => Some(self.function_name(fn_id)),
                    _ => None,
                }
                .filter(|name| !name.is_empty());
                report_error(&LumenError::new(
                    ErrorTier::Low,
                    Subsystem::Script,
                    "SCRIPT_UNSUPPORTED_FEATURE",
                    format!(
                        "generator{} yielded more than {MAX_YIELDS} values and was stopped: \
                         generators run to completion when called",
                        name.map(|n| format!(" in '{n}'")).unwrap_or_default()
                    ),
                ));
            }
            Err(other) => return Err(other),
        }
        let iter_id = self.iterator_new(items);
        Ok(ScriptValue::Object(vec![
            (
                "__lumen_kind".to_string(),
                ScriptValue::String("iterator".to_string()),
            ),
            (
                "__lumen_iter_id".to_string(),
                ScriptValue::Number(iter_id as f64),
            ),
        ]))
    }

    /// `__lumen_yield(value)` and `__lumen_yield_all(iterable)`: adds `values` to the
    /// innermost running generator.
    pub(super) fn generator_yield(
        &mut self,
        values: Vec<ScriptValue>,
    ) -> Result<ScriptValue, EvalAbort> {
        // `yield` outside a generator this runtime runs (an async generator, which runs as a
        // plain async function) drops the value.
        let Some(buffer) = self.generator_buffers.last_mut() else {
            return Ok(ScriptValue::Undefined);
        };
        let room = MAX_YIELDS.saturating_sub(buffer.len());
        let overflow = values.len() > room;
        buffer.extend(values.into_iter().take(room));
        if overflow {
            return Err(EvalAbort::Lumen(LumenError::new(
                ErrorTier::Low,
                Subsystem::Script,
                LIMIT_CODE,
                "generator yield limit reached",
            )));
        }
        Ok(ScriptValue::Undefined)
    }
}
