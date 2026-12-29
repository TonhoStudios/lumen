//! Script errors: construction, catchable values and messages with their origin.

use super::*;

/// Logs a refused DOM operation; scripts catch it as a `NotSupportedError`.
pub(super) fn not_supported_error(message: String) -> EvalAbort {
    EvalAbort::Lumen(record(
        ErrorTier::Low,
        Subsystem::Script,
        "SCRIPT_NOT_SUPPORTED",
        message,
    ))
}

/// The name of the exception scripts catch for `err`; `None` when they cannot catch it.
pub(super) fn catchable_error_name(err: &LumenError) -> Option<&'static str> {
    Some(match err.code {
        "SCRIPT_TYPE_ERROR" => "TypeError",
        "SCRIPT_REFERENCE_ERROR" => "ReferenceError",
        "SCRIPT_SYNTAX_ERROR" | "JSON_SYNTAX_ERROR" | "DOM_SELECTOR_SYNTAX" => "SyntaxError",
        "INVALID_URL" => "TypeError",
        "SCRIPT_DOM_ERROR" | "DOM_ERROR" | "INVALID_COOKIE" => "Error",
        "HISTORY_ORIGIN_DENIED" | "CSSOM_ORIGIN_DENIED" => "SecurityError",
        "DOM_CYCLE" => "HierarchyRequestError",
        "DOM_REFERENCE_NOT_CHILD" => "NotFoundError",
        "SCRIPT_RANGE_ERROR" | "SCRIPT_CALL_DEPTH" | "SCRIPT_REGEX_LIMIT" => "RangeError",
        "SCRIPT_INDEX_SIZE_ERROR" => "IndexSizeError",
        "SCRIPT_QUOTA_EXCEEDED" => "QuotaExceededError",
        "SCRIPT_DATA_CLONE_ERROR" => "DataCloneError",
        "SCRIPT_NOT_SUPPORTED" => "NotSupportedError",
        _ => return None,
    })
}

/// The `code` of a `DOMException` called `name`.
fn dom_exception_code(name: &str) -> u8 {
    match name {
        "IndexSizeError" => 1,
        "HierarchyRequestError" => 3,
        "WrongDocumentError" => 4,
        "InvalidCharacterError" => 5,
        "NoModificationAllowedError" => 7,
        "NotFoundError" => 8,
        "NotSupportedError" => 9,
        "InUseAttributeError" => 10,
        "InvalidStateError" => 11,
        "SyntaxError" => 12,
        "InvalidModificationError" => 13,
        "NamespaceError" => 14,
        "InvalidAccessError" => 15,
        "TypeMismatchError" => 17,
        "SecurityError" => 18,
        "NetworkError" => 19,
        "AbortError" => 20,
        "URLMismatchError" => 21,
        "QuotaExceededError" => 22,
        "TimeoutError" => 23,
        "InvalidNodeTypeError" => 24,
        "DataCloneError" => 25,
        _ => 0,
    }
}

/// The error constructors scripts see, besides `Error` itself.
pub(super) const ERROR_NAMES: [&str; 8] = [
    "TypeError",
    "RangeError",
    "SyntaxError",
    "ReferenceError",
    "URIError",
    "EvalError",
    "AggregateError",
    "DOMException",
];

/// Own properties of an error that `Object.keys` does not list.
pub(super) const HIDDEN_ERROR_FIELDS: [&str; 6] =
    ["stack", "message", "cause", "errors", "name", "code"];

/// Whether `LUMEN_TRACE_ERRORS` asks for every error object to be printed, also those a page
/// catches and keeps to itself.
fn traces_errors() -> bool {
    static TRACES: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *TRACES.get_or_init(|| std::env::var_os("LUMEN_TRACE_ERRORS").is_some_and(|v| !v.is_empty()))
}

pub(super) fn nullish_kind(obj: &ScriptValue) -> Option<&'static str> {
    match obj {
        ScriptValue::Null => Some("null"),
        ScriptValue::Undefined => Some("undefined"),
        _ => None,
    }
}

/// Where a function's body starts: the script it came from and the byte offset in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
        Expr::SuperMember { property } => format!("super.{}", truncate_chars(property, 64)),
        Expr::SuperIndex(_) => "super[...]".to_string(),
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

/// The callee of a `new` expression as its error message shows it, quoted.
pub(crate) fn describe_constructor(expr: &Expr) -> String {
    format!("'{}'", truncate_chars(&describe_callee(expr, 5), 160))
}

fn describe_callee(expr: &Expr, depth: usize) -> String {
    if depth == 0 {
        return "...".to_string();
    }
    let inner = |expr: &Expr| describe_callee(expr, depth - 1);
    match expr {
        Expr::Ident(name) => truncate_chars(name, 64),
        Expr::This => "this".to_string(),
        Expr::NewTarget => "new.target".to_string(),
        Expr::ImportMeta => "import.meta".to_string(),
        Expr::Undefined => "undefined".to_string(),
        Expr::Null => "null".to_string(),
        Expr::Bool(value) => value.to_string(),
        Expr::Number(value) => value.to_string(),
        Expr::Str(text) => format!("\"{}\"", truncate_chars(text, 32)),
        Expr::SuperMember { property } => format!("super.{}", truncate_chars(property, 64)),
        Expr::SuperIndex(index) => format!("super[{}]", inner(index)),
        Expr::Member { object, property } => {
            format!("{}.{}", inner(object), truncate_chars(property, 64))
        }
        Expr::OptionalMember { object, property } => {
            format!("{}?.{}", inner(object), truncate_chars(property, 64))
        }
        Expr::Index { object, index } => format!("{}[{}]", inner(object), inner(index)),
        Expr::OptionalIndex { object, index } => format!("{}?.[{}]", inner(object), inner(index)),
        Expr::Call { callee, .. } => format!("{}(...)", inner(callee)),
        Expr::OptionalCall { callee, .. } => format!("{}?.(...)", inner(callee)),
        Expr::New { callee, .. } => format!("new {}(...)", inner(callee)),
        Expr::Sequence(items) => items.last().map_or_else(
            || "(...)".to_string(),
            |last| format!("(..., {})", inner(last)),
        ),
        Expr::Logical { op, left, right } => {
            let op = match op {
                LogicalOp::And => "&&",
                LogicalOp::Or => "||",
                LogicalOp::Nullish => "??",
            };
            format!("({} {op} {})", inner(left), inner(right))
        }
        Expr::Ternary {
            cond,
            then_expr,
            else_expr,
        } => format!(
            "({} ? {} : {})",
            inner(cond),
            inner(then_expr),
            inner(else_expr)
        ),
        Expr::Binary { left, right, .. } => format!("({} <op> {})", inner(left), inner(right)),
        Expr::Unary { op, expr } => match op {
            UnaryOp::Void => format!("(void {})", inner(expr)),
            UnaryOp::Typeof => format!("(typeof {})", inner(expr)),
            UnaryOp::Not => format!("(!{})", inner(expr)),
            _ => format!("(<unary> {})", inner(expr)),
        },
        Expr::Assign { target, value, .. } => {
            let target = match target {
                AssignTarget::Ident(name) => truncate_chars(name, 64),
                AssignTarget::Member { object, property } => {
                    format!("{}.{}", inner(object), truncate_chars(property, 64))
                }
                AssignTarget::Index { object, index } => {
                    format!("{}[{}]", inner(object), inner(index))
                }
                _ => "...".to_string(),
            };
            format!("({target} = {})", inner(value))
        }
        Expr::Await(value) => format!("(await {})", inner(value)),
        Expr::Array(_) => "[...]".to_string(),
        Expr::Object(_) => "{...}".to_string(),
        Expr::Template { .. } => "a template string".to_string(),
        Expr::Regex { .. } => "a regular expression".to_string(),
        _ => describe_expr(expr, depth),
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
    let stack_suffix = ctx
        .own_property_entries(val)
        .and_then(|pairs| {
            pairs
                .into_iter()
                .find(|(k, _)| k == "stack")
                .map(|(_, v)| v)
        })
        .and_then(|v| match v {
            ScriptValue::String(s) if !s.trim().is_empty() => {
                let compact = s
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                Some(format!(" [stack: {}]", truncate_chars(&compact, 240)))
            }
            _ => None,
        })
        .unwrap_or_default();
    record(
        ErrorTier::Medium,
        Subsystem::Script,
        "SCRIPT_UNCAUGHT_THROW",
        format!(
            "uncaught script exception: {} ({}){stack_suffix}",
            format_js_exception(ctx, val),
            ctx.describe_origin()
        ),
    )
}

pub(super) fn format_js_exception(ctx: &ScriptContext, val: &ScriptValue) -> String {
    ctx.error_text(val).unwrap_or_else(|| val.to_js_string())
}

impl ScriptContext {
    /// The presence of a synchronous catch handler only changes the diagnostic.
    /// The original exception still reaches the script, and rethrows are reported separately.
    pub(super) fn guarded_error(
        &self,
        code: &'static str,
        protected_code: &'static str,
        message: String,
    ) -> EvalAbort {
        EvalAbort::Lumen(self.guarded_record(code, protected_code, message))
    }

    /// Records a script error as `code` (medium), or as `protected_code` (low) when a `catch`
    /// around the running code will receive it; the error returned keeps `code`.
    pub(crate) fn guarded_record(
        &self,
        code: &'static str,
        protected_code: &'static str,
        message: String,
    ) -> LumenError {
        if self.inside_try_catch {
            let _ = record(
                ErrorTier::Low,
                Subsystem::Script,
                protected_code,
                format!("{message} (inside try with catch)"),
            );
            return LumenError::new(ErrorTier::Medium, Subsystem::Script, code, message);
        }
        record(ErrorTier::Medium, Subsystem::Script, code, message)
    }

    pub(super) fn method_type_error(&self, message: String) -> EvalAbort {
        self.guarded_error(
            "SCRIPT_TYPE_ERROR",
            "SCRIPT_TYPE_IN_TRY",
            format!("{message} {}", self.describe_origin()),
        )
    }

    pub(super) fn script_range_error(&self, message: String) -> EvalAbort {
        self.guarded_error(
            "SCRIPT_RANGE_ERROR",
            "SCRIPT_RANGE_IN_TRY",
            format!("{message} {}", self.describe_origin()),
        )
    }

    /// Makes the error object scripts catch. `name` is an error constructor or the name of a
    /// `DOMException`.
    pub(super) fn error_value(
        &mut self,
        name: &str,
        message: &str,
    ) -> Result<ScriptValue, LumenError> {
        let mut fields = vec![
            (
                "stack".to_string(),
                ScriptValue::String(self.error_stack(name, message).into()),
            ),
            (
                "message".to_string(),
                ScriptValue::String(message.to_string().into()),
            ),
        ];
        let class = match self.error_constructors.get(name) {
            Some(&class) => class,
            None => {
                fields.push((
                    "name".to_string(),
                    ScriptValue::String(name.to_string().into()),
                ));
                fields.push((
                    "code".to_string(),
                    ScriptValue::Number(f64::from(dom_exception_code(name))),
                ));
                self.error_constructors
                    .get("DOMException")
                    .copied()
                    .unwrap_or(self.host_fns.object)
            }
        };
        self.alloc_error(class, fields)
    }

    fn alloc_error(
        &mut self,
        class: usize,
        mut fields: Vec<(String, ScriptValue)>,
    ) -> Result<ScriptValue, LumenError> {
        if traces_errors() {
            if let Some((_, stack)) = fields.iter().find(|(key, _)| key == "stack") {
                eprintln!("[lumen-trace] error made: {}", stack.to_js_string());
            }
        }
        fields.push((
            "__lumen_proto_fn_id".to_string(),
            ScriptValue::Number(class as f64),
        ));
        let error = self.alloc_plain_object(fields)?;
        if let ScriptValue::ObjectRef(id) = error {
            for name in HIDDEN_ERROR_FIELDS {
                self.mark_non_enumerable(id, name);
            }
        }
        Ok(error)
    }

    /// Returns a sanitized `http(s)://host/path` location for `Error.prototype.stack` frames
    /// (stripping credentials, query strings, and fragments so secrets never leak), falling back
    /// to the script's human-readable name when no HTTP(S) source URL is known.
    fn stack_frame_location(&self, script: u32) -> String {
        if script != prelude::PRELUDE_SCRIPT {
            if let Some(source) = self.script_sources.get(script as usize) {
                if let Some(sanitized) = sanitize_stack_url(&source.url) {
                    return sanitized;
                }
            }
        }
        self.script_name(script).to_string()
    }

    /// The text of `error.stack`: the error, then the functions running now.
    pub(super) fn error_stack(&self, name: &str, message: &str) -> String {
        let mut stack = if message.is_empty() {
            name.to_string()
        } else {
            format!("{name}: {message}")
        };
        for origin in self.active_origins.iter().rev().take(10) {
            stack.push_str(&format!(
                "\n    at {} (byte {})",
                self.stack_frame_location(origin.script),
                origin.offset
            ));
        }
        if self.active_origins.is_empty() {
            stack.push_str(&format!(
                "\n    at {}",
                self.stack_frame_location(self.current_script)
            ));
        }
        stack
    }

    /// `new Error(message, { cause })` and the other error constructors, with the text of the
    /// message already computed.
    pub(super) fn construct_error(
        &mut self,
        name: &str,
        args: &[ScriptValue],
        message: &str,
    ) -> Result<ScriptValue, LumenError> {
        if name == "DOMException" {
            let given = match args.get(1) {
                Some(ScriptValue::String(given)) => given.as_str(),
                _ => "Error",
            };
            let error = self.error_value("DOMException", message)?;
            if let ScriptValue::ObjectRef(id) = error {
                let code = f64::from(dom_exception_code(given));
                self.set_plain_property(id, "name", ScriptValue::String(given.to_string().into()))?;
                self.set_plain_property(id, "code", ScriptValue::Number(code))?;
            }
            return Ok(error);
        }
        let error = self.error_value(name, message)?;
        let options = if name == "AggregateError" { 2 } else { 1 };
        let cause = args
            .get(options)
            .and_then(|options| self.object_properties(options))
            .and_then(|pairs| pairs.iter().find(|(key, _)| key == "cause"))
            .map(|(_, cause)| cause.clone());
        if let (ScriptValue::ObjectRef(id), Some(cause)) = (&error, cause) {
            self.set_plain_property(*id, "cause", cause)?;
        }
        Ok(error)
    }

    /// The `AggregateError` that `Promise.any` rejects with when every item rejected.
    pub(super) fn aggregate_error(
        &mut self,
        errors: Vec<ScriptValue>,
        message: &str,
    ) -> Result<ScriptValue, LumenError> {
        let error = self.error_value("AggregateError", message)?;
        if let ScriptValue::ObjectRef(id) = error {
            let errors = ScriptValue::Array(JsArray::from(errors));
            self.set_plain_property(id, "errors", errors)?;
        }
        Ok(error)
    }

    /// What a script catches for `err`; `None` when scripts cannot catch it (a budget ran
    /// out).
    pub(super) fn caught_error(&mut self, err: &LumenError) -> Option<ScriptValue> {
        let name = catchable_error_name(err)?;
        self.error_value(name, &err.message).ok()
    }

    /// Whether `value` is an error: its prototype chain reaches `Error.prototype`.
    pub(super) fn is_error(&self, value: &ScriptValue) -> bool {
        let Some(&root) = self.error_constructors.get("Error") else {
            return false;
        };
        self.object_class(value)
            .is_some_and(|class| self.class_chain_contains(class, root))
    }

    /// The text of an exception as `name: message`, from what the object has or inherits;
    /// `None` when it has neither.
    pub(crate) fn error_text(&self, value: &ScriptValue) -> Option<String> {
        let field = |key: &str| -> Option<String> {
            let found = self
                .own_property_entries(value)
                .and_then(|pairs| pairs.into_iter().find(|(name, _)| name == key))
                .map(|(_, value)| value)
                .or_else(|| self.fn_prototype_raw_property(self.object_class(value)?, key))?;
            match found {
                ScriptValue::String(text) => Some(text.to_string()),
                ScriptValue::Number(_) | ScriptValue::Bool(_) => Some(found.to_js_string()),
                _ => None,
            }
        };
        if !matches!(value, ScriptValue::Object(_) | ScriptValue::ObjectRef(_)) {
            return None;
        }
        match (field("name"), field("message").filter(|m| !m.is_empty())) {
            (Some(name), Some(message)) => Some(format!("{name}: {message}")),
            (name, message) => name.or(message),
        }
    }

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

/// Sanitizes an HTTP(S) script URL for `Error.prototype.stack` by stripping any userinfo
/// (`user:pass@`), query string (`?...`), and fragment (`#...`).
fn sanitize_stack_url(url: &str) -> Option<String> {
    let scheme_end = url.find("://")?;
    let scheme = &url[..scheme_end];
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let after_scheme = &url[scheme_end + 3..];
    let without_qf = after_scheme
        .split(['?', '#'])
        .next()
        .unwrap_or(after_scheme);
    let authority_end = without_qf.find('/').unwrap_or(without_qf.len());
    let (authority, path) = without_qf.split_at(authority_end);
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    if host.is_empty() {
        return None;
    }
    Some(format!("{scheme}://{host}{path}"))
}
