//! Script errors: construction, catchable values and messages with their origin.

use super::*;

/// Logs a refused DOM operation and turns it into a catchable `NotSupportedError`.
pub(super) fn not_supported_error(message: String) -> EvalAbort {
    let err = record(
        ErrorTier::Low,
        Subsystem::Script,
        "SCRIPT_NOT_SUPPORTED",
        message,
    );
    EvalAbort::JsThrow(ScriptValue::Object(vec![
        (
            "name".into(),
            ScriptValue::String("NotSupportedError".into()),
        ),
        ("message".into(), ScriptValue::String(err.message)),
    ]))
}

pub(super) fn catchable_error_value(err: &LumenError) -> Option<ScriptValue> {
    let name = match err.code {
        "SCRIPT_TYPE_ERROR" => "TypeError",
        "SCRIPT_SYNTAX_ERROR" | "JSON_SYNTAX_ERROR" => "SyntaxError",
        "SCRIPT_DOM_ERROR" => "Error",
        "SCRIPT_RANGE_ERROR" => "RangeError",
        "SCRIPT_INDEX_SIZE_ERROR" => "IndexSizeError",
        "SCRIPT_QUOTA_EXCEEDED" => "QuotaExceededError",
        "SCRIPT_DATA_CLONE_ERROR" => "DataCloneError",
        _ => return None,
    };
    Some(ScriptValue::Object(vec![
        ("name".into(), ScriptValue::String(name.into())),
        ("message".into(), ScriptValue::String(err.message.clone())),
        (
            "stack".into(),
            ScriptValue::String(format!("{name}: {}", err.message)),
        ),
    ]))
}

pub(super) fn nullish_kind(obj: &ScriptValue) -> Option<&'static str> {
    match obj {
        ScriptValue::Null => Some("null"),
        ScriptValue::Undefined => Some("undefined"),
        _ => None,
    }
}

/// Where a function's body starts: the script it came from and the byte offset in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CodeOrigin {
    pub(super) script: u32,
    pub(super) offset: usize,
}

/// A short source-like description of a simple expression (`a.b.c`, `this.x`, `f()`), for
/// error messages. Computed keys and other expressions are elided.
pub(super) fn describe_expr(expr: &Expr, depth: usize) -> String {
    if depth == 0 {
        return "...".to_string();
    }
    match expr {
        Expr::Ident(name) => truncate_chars(name, 64),
        Expr::This => "this".to_string(),
        Expr::Member { object, property } => {
            format!(
                "{}.{}",
                describe_expr(object, depth - 1),
                truncate_chars(property, 64)
            )
        }
        Expr::Index { object, .. } => format!("{}[...]", describe_expr(object, depth - 1)),
        Expr::Call { callee, .. } => format!("{}(...)", describe_expr(callee, depth - 1)),
        // `(0, module.fn)`: bundlers call imported functions this way.
        Expr::Sequence(items) => items.last().map_or_else(
            || "an expression".to_string(),
            |last| format!("(..., {})", describe_expr(last, depth - 1)),
        ),
        _ => "an expression".to_string(),
    }
}

/// The first `max` characters of `text`, marked with an ellipsis when cut. Keys computed from
/// page data are shortened like this before they reach the error log.
pub(super) fn truncate_chars(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((cut, _)) => format!("{}...", &text[..cut]),
        None => text.to_string(),
    }
}

pub(super) fn json_error_to_abort(err: LumenError) -> EvalAbort {
    if err.code == "JSON_SYNTAX_ERROR" {
        EvalAbort::JsThrow(ScriptValue::Object(vec![
            ("name".into(), ScriptValue::String("SyntaxError".into())),
            ("message".into(), ScriptValue::String(err.message)),
        ]))
    } else {
        EvalAbort::Lumen(err)
    }
}

pub(super) fn enrich_error_line_col(message: &mut String, source: &str) {
    let Some(pos) = message.find("byte ") else {
        return;
    };
    let num_start = pos + 5;
    let digits_len = message[num_start..]
        .bytes()
        .take_while(u8::is_ascii_digit)
        .count();
    if digits_len == 0 {
        return;
    }
    let Ok(offset) = message[num_start..num_start + digits_len].parse::<usize>() else {
        return;
    };
    let clamped = offset.min(source.len());
    let prefix = &source.as_bytes()[..clamped];
    let mut line = 1usize;
    let mut last_nl = 0usize;
    for (i, &b) in prefix.iter().enumerate() {
        if b == b'\n' {
            line += 1;
            last_nl = i + 1;
        }
    }
    let col = clamped - last_nl + 1;
    let replacement = format!("byte {offset} (line {line}:{col})");
    message.replace_range(pos..num_start + digits_len, &replacement);
}

pub(super) fn abort_to_lumen_error(ctx: &ScriptContext, abort: EvalAbort) -> LumenError {
    match abort {
        EvalAbort::Lumen(err) => err,
        EvalAbort::JsThrow(val) => uncaught_throw_error(ctx, &val),
    }
}

pub(super) fn uncaught_throw_error(ctx: &ScriptContext, val: &ScriptValue) -> LumenError {
    record(
        ErrorTier::Medium,
        Subsystem::Script,
        "SCRIPT_UNCAUGHT_THROW",
        format!(
            "uncaught script exception: {} ({})",
            format_js_exception(ctx, val),
            ctx.describe_origin()
        ),
    )
}

pub(super) fn format_js_exception(ctx: &ScriptContext, val: &ScriptValue) -> String {
    if let Some(pairs) = ctx.object_properties(val) {
        let name = pairs
            .iter()
            .find(|(k, _)| k == "name")
            .map(|(_, v)| v.to_js_string());
        let msg = pairs
            .iter()
            .find(|(k, _)| k == "message")
            .map(|(_, v)| v.to_js_string());
        match (name, msg) {
            (Some(n), Some(m)) if !m.is_empty() => return format!("{n}: {m}"),
            (Some(n), _) => return n,
            (None, Some(m)) if !m.is_empty() => return m,
            _ => {}
        }
    }
    val.to_js_string()
}

/// The `AggregateError` that `Promise.any` rejects with when every item rejected.
pub(super) fn aggregate_error(errors: Vec<ScriptValue>) -> ScriptValue {
    ScriptValue::Object(vec![
        ("name".into(), ScriptValue::String("AggregateError".into())),
        (
            "message".into(),
            ScriptValue::String("All promises were rejected".into()),
        ),
        ("errors".into(), ScriptValue::Array(JsArray::from(errors))),
    ])
}

impl ScriptContext {
    /// A script reached a function the garbage collector freed: one of its roots is missing.
    pub(super) fn collected_function_error(&self, fn_id: usize) -> LumenError {
        record(
            ErrorTier::High,
            Subsystem::Script,
            "SCRIPT_GC_COLLECTED",
            format!(
                "function #{fn_id} was freed by the garbage collector while a script could still \
                 reach it (the collector missed a reference to it) {}",
                self.describe_origin()
            ),
        )
    }
}
