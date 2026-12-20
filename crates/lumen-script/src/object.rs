//! Bounded snapshots of script values that outlive the caller's object mutations.

use crate::array::JsArray;
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, BudgetCounter, LimitKind, LimitViolation};

use crate::{ScriptContext, ScriptValue};

/// Copies the object graph into history's independent, context-free representation.
pub(crate) fn snapshot_history_value(
    ctx: &ScriptContext,
    value: &ScriptValue,
    depth: usize,
    budget: &mut BudgetCounter,
) -> Result<ScriptValue, LumenError> {
    budget.consume(24).map_err(record_limit)?;
    let next_depth = depth.saturating_add(1);
    match value {
        ScriptValue::Object(_) | ScriptValue::ObjectRef(_) => {
            check_limit(
                LimitKind::JsonDepth,
                next_depth,
                ctx.limits().max_json_depth,
            )
            .map_err(record_limit)?;
            let fields = ctx.object_properties(value).unwrap_or_default();
            let mut copy = Vec::new();
            for (name, field) in fields {
                if matches!(value, ScriptValue::ObjectRef(_)) && name.starts_with("__lumen_") {
                    continue;
                }
                budget.consume(name.len()).map_err(record_limit)?;
                copy.push((
                    name.clone(),
                    snapshot_history_value(ctx, field, next_depth, budget)?,
                ));
            }
            Ok(ScriptValue::Object(copy.into()))
        }
        ScriptValue::Array(items) => {
            check_limit(
                LimitKind::JsonDepth,
                next_depth,
                ctx.limits().max_json_depth,
            )
            .map_err(record_limit)?;
            let Some(items) = items.items_unless_cyclic() else {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    "history state cannot contain an array that contains itself",
                ));
            };
            let mut copy = Vec::new();
            for item in items.iter() {
                copy.push(snapshot_history_value(ctx, item, next_depth, budget)?);
            }
            Ok(ScriptValue::Array(JsArray::from(copy)))
        }
        ScriptValue::String(text) => {
            budget.consume(text.len()).map_err(record_limit)?;
            Ok(value.clone())
        }
        _ => Ok(value.clone()),
    }
}

fn record_limit(violation: LimitViolation) -> LumenError {
    record(
        ErrorTier::Medium,
        Subsystem::Script,
        violation.kind.as_str(),
        violation.to_string(),
    )
}

/// Whether a property key is left out when scripts enumerate an object (`Object.keys`,
/// `for...in`, spread, `JSON.stringify`): engine bookkeeping (`__lumen_*`, and `__lib_*` for
/// the JavaScript prelude) and private class members (`#name`), which Lumen stores as properties under their `#` name.
pub(crate) fn is_hidden_key(key: &str) -> bool {
    key.starts_with("__lumen_") || key.starts_with("__lib_") || key.starts_with('#')
}
