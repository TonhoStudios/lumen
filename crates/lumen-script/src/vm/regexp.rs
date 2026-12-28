//! `RegExp` objects: construction, properties, `exec` and the `Symbol.match`, `matchAll`,
//! `replace`, `search` and `split` protocols that string methods delegate to.
//!
//! A regular expression is an object of its own (`lastIndex` is shared by everything that
//! holds it). A literal written directly as the argument or receiver of a string or regexp
//! method is evaluated to the same properties as a temporary value instead, so a loop calling
//! `text.replace(/x/g, "")` creates no objects.
//!
//! Polyfills check these protocols with replaced `exec` methods before deciding to patch the
//! natives, so each one calls `exec` through the object when a script replaced it.

use super::{
    host_object_tag, CallableFn, EvalAbort, EventRuntimeState, HostBuiltin, JsArray, ReceiverKey,
    ScriptContext, ScriptValue,
};
use crate::regex_lite::{
    regex_captures_at, regex_find_matches, regex_group_names, regex_split, regex_validate,
    CaptureSpans, GroupNames, RegexError, DEFAULT_REGEX_STEPS,
};
use lumen_dom::Document;
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::BudgetCounter;

const SOURCE: &str = "__lumen_source";
const FLAGS: &str = "__lumen_flags";
const LAST_INDEX: &str = "lastIndex";

/// The native methods of `RegExp.prototype`.
pub(super) const REGEXP_METHODS: [&str; 9] = [
    "exec",
    "test",
    "toString",
    "compile",
    "@@match",
    "@@matchAll",
    "@@replace",
    "@@search",
    "@@split",
];

/// Methods whose regexp literal arguments and receivers are used at once and dropped.
pub(super) fn consumes_regexp(method: &str) -> bool {
    matches!(
        method,
        "replace" | "replaceAll" | "match" | "matchAll" | "split" | "search" | "test" | "exec"
    )
}

fn field<'a>(pairs: &'a [(String, ScriptValue)], name: &str) -> Option<&'a ScriptValue> {
    pairs.iter().find(|(key, _)| key == name).map(|(_, v)| v)
}

/// `source`: `/` and line breaks are escaped so `/${source}/` is the same literal.
fn escape_source(pattern: &str) -> String {
    if pattern.is_empty() {
        return "(?:)".to_string();
    }
    let mut out = String::with_capacity(pattern.len());
    let (mut escaped, mut in_class) = (false, false);
    for ch in pattern.chars() {
        match ch {
            '\n' => out.push_str(if escaped { "n" } else { "\\n" }),
            '\r' => out.push_str(if escaped { "r" } else { "\\r" }),
            '/' if !escaped && !in_class => out.push_str("\\/"),
            _ => out.push(ch),
        }
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '[' => in_class = true,
            ']' => in_class = false,
            _ => {}
        }
    }
    out
}

impl ScriptContext {
    fn regexp_pairs(&self, source: &str, flags: &str) -> Vec<(String, ScriptValue)> {
        vec![
            (
                "__lumen_kind".to_string(),
                ScriptValue::String("regexp".into()),
            ),
            (
                SOURCE.to_string(),
                ScriptValue::String(source.to_string().into()),
            ),
            (
                FLAGS.to_string(),
                ScriptValue::String(flags.to_string().into()),
            ),
            (LAST_INDEX.to_string(), ScriptValue::Number(0.0)),
            (
                "__lumen_proto_fn_id".to_string(),
                ScriptValue::Number(self.host_fns.regexp as f64),
            ),
        ]
    }

    /// An invalid pattern throws a `SyntaxError`.
    fn check_regexp(&self, source: &str, flags: &str) -> Result<(), LumenError> {
        if let Err(RegexError::Syntax(why)) = regex_validate(source, flags) {
            return Err(record(
                ErrorTier::Low,
                Subsystem::Script,
                "SCRIPT_SYNTAX_ERROR",
                format!(
                    "Invalid regular expression: /{}/{}: {why} {}",
                    super::truncate_chars(source, 160),
                    super::truncate_chars(flags, 16),
                    self.describe_origin()
                ),
            ));
        }
        Ok(())
    }

    /// A regular expression object.
    pub(super) fn new_regexp(
        &mut self,
        source: &str,
        flags: &str,
    ) -> Result<ScriptValue, LumenError> {
        self.check_regexp(source, flags)?;
        let pairs = self.regexp_pairs(source, flags);
        self.alloc_plain_object(pairs)
    }

    /// A regular expression as a value that is used by one call and dropped.
    pub(super) fn literal_regexp(
        &mut self,
        source: &str,
        flags: &str,
    ) -> Result<ScriptValue, LumenError> {
        self.check_regexp(source, flags)?;
        Ok(ScriptValue::Object(self.regexp_pairs(source, flags).into()))
    }

    /// The pattern and flags of a regular expression; `None` for any other value.
    pub(super) fn regexp_parts(&self, value: &ScriptValue) -> Option<(String, String)> {
        let pairs = self
            .object_properties(value)
            .filter(|pairs| host_object_tag(pairs) == Some("regexp"))?;
        let text = |name| match field(pairs, name) {
            Some(ScriptValue::String(text)) => text.clone(),
            _ => String::new().into(),
        };
        Some((text(SOURCE).to_string(), text(FLAGS).to_string()))
    }

    pub(super) fn is_regexp(&self, value: &ScriptValue) -> bool {
        // The tag is always the first property, so other objects are ruled out at once.
        matches!(
            self.object_properties(value).and_then(<[_]>::first),
            Some((key, ScriptValue::String(kind))) if key == "__lumen_kind" && kind == "regexp"
        )
    }

    /// `/source/flags`.
    pub(super) fn regexp_text(&self, value: &ScriptValue) -> Option<String> {
        let (source, flags) = self.regexp_parts(value)?;
        Some(format!("/{}/{}", escape_source(&source), sorted(&flags)))
    }

    /// A built-in property or method of the regular expression `value`.
    pub(super) fn regexp_member(&self, value: &ScriptValue, prop: &str) -> Option<ScriptValue> {
        if let Some(&id) = self.regexp_methods.get(prop) {
            return self.is_regexp(value).then_some(ScriptValue::Function(id));
        }
        let flag = match prop {
            "source" | "flags" => None,
            "constructor" => {
                return self
                    .is_regexp(value)
                    .then_some(ScriptValue::Function(self.host_fns.regexp))
            }
            "global" => Some('g'),
            "ignoreCase" => Some('i'),
            "multiline" => Some('m'),
            "dotAll" => Some('s'),
            "unicode" => Some('u'),
            "unicodeSets" => Some('v'),
            "sticky" => Some('y'),
            "hasIndices" => Some('d'),
            _ => return None,
        };
        let (source, flags) = self.regexp_parts(value)?;
        Some(match flag {
            Some(letter) => ScriptValue::Bool(flags.contains(letter)),
            None if prop == "source" => ScriptValue::String(escape_source(&source).into()),
            None => ScriptValue::String(sorted(&flags).into()),
        })
    }

    fn regexp_last_index(&self, regexp: &ScriptValue) -> usize {
        let index = self
            .object_properties(regexp)
            .and_then(|pairs| field(pairs, LAST_INDEX))
            .map_or(0.0, ScriptValue::to_number);
        if index.is_finite() && index > 0.0 {
            index as usize
        } else {
            0
        }
    }

    fn set_regexp_last_index(&mut self, regexp: &mut ScriptValue, index: usize) {
        let pairs = match regexp {
            ScriptValue::ObjectRef(id) => self
                .plain_objects
                .get_mut(*id)
                .map(|properties| &mut **properties),
            ScriptValue::Object(pairs) => Some(&mut **pairs),
            _ => None,
        };
        let Some(pairs) = pairs else { return };
        let value = ScriptValue::Number(index as f64);
        match pairs.iter_mut().find(|(key, _)| key == LAST_INDEX) {
            Some((_, slot)) => *slot = value,
            None => pairs.push((LAST_INDEX.to_string(), value)),
        }
    }

    fn regex_error(&self, pattern: &str, flags: &str, input: &str, error: RegexError) -> EvalAbort {
        let (code, why) = match error {
            RegexError::Syntax(why) => ("SCRIPT_SYNTAX_ERROR", why.to_string()),
            RegexError::Budget => (
                "SCRIPT_REGEX_LIMIT",
                format!(
                    "exceeded the match budget on a {}-character input",
                    input.chars().count()
                ),
            ),
        };
        EvalAbort::Lumen(record(
            ErrorTier::Medium,
            Subsystem::Script,
            code,
            format!(
                "regular expression /{}/{flags}: {why} {}",
                super::truncate_chars(pattern, 160),
                self.describe_origin()
            ),
        ))
    }

    /// The replacement a script installed for a native regexp method, on the object or on
    /// `RegExp.prototype`.
    fn replaced_regexp_method(&self, regexp: &ScriptValue, name: &str) -> Option<usize> {
        let own = self
            .object_properties(regexp)
            .and_then(|pairs| field(pairs, name))
            .cloned();
        let class = self.object_class(regexp).unwrap_or(self.host_fns.regexp);
        match own.or_else(|| self.fn_prototype_raw_property(class, name)) {
            Some(ScriptValue::Function(id)) if !self.is_native_regexp_method(id) => Some(id),
            _ => None,
        }
    }

    fn is_native_regexp_method(&self, id: usize) -> bool {
        matches!(
            self.functions.get(id),
            Some(CallableFn::Host(HostBuiltin::RegExpMethod(_)))
        )
    }

    /// The array `exec` returns: the match and its groups, with `index`, `input`, `groups`
    /// and (when the `d` flag is set) `indices`.
    fn match_array(
        &mut self,
        chars: &[char],
        input: &str,
        groups: &CaptureSpans,
        names: &GroupNames,
        has_indices: bool,
    ) -> Result<ScriptValue, LumenError> {
        let text = |span: &Option<(usize, usize)>| match span {
            Some((from, to)) => ScriptValue::String(chars[*from..*to].iter().collect()),
            None => ScriptValue::Undefined,
        };
        self.record_regexp_match(chars, input, groups);
        let start = groups
            .first()
            .copied()
            .flatten()
            .map_or(0, |(from, _)| from);
        let named = self.groups_object(names, |slot| {
            groups.get(slot).map_or(ScriptValue::Undefined, text)
        })?;
        // The result is temporary: it is charged to the heap when a script stores it.
        let array: JsArray = groups.iter().map(text).collect();
        array.set_named_property("index", ScriptValue::Number(start as f64));
        array.set_named_property("input", ScriptValue::String(input.to_string().into()));
        array.set_named_property("groups", named);
        if has_indices {
            let pair = |span: &Option<(usize, usize)>| match span {
                Some((from, to)) => ScriptValue::Array(
                    vec![
                        ScriptValue::Number(*from as f64),
                        ScriptValue::Number(*to as f64),
                    ]
                    .into(),
                ),
                None => ScriptValue::Undefined,
            };
            let indices: JsArray = groups.iter().map(pair).collect();
            let named_indices = self.groups_object(names, |slot| {
                groups.get(slot).map_or(ScriptValue::Undefined, pair)
            })?;
            indices.set_named_property("groups", named_indices);
            array.set_named_property("indices", ScriptValue::Array(indices));
        }
        Ok(ScriptValue::Array(array))
    }

    /// Updates legacy `RegExp.$1`..`$9` and context statics from a successful match, bounded by
    /// `max_string_bytes` so untrusted inputs cannot retain unbounded strings.
    pub(super) fn record_regexp_match(
        &mut self,
        chars: &[char],
        input: &str,
        groups: &CaptureSpans,
    ) {
        let Some(Some((start, end))) = groups.first().copied() else {
            return;
        };
        let limit = self.limits.max_string_bytes;
        let clamp = |s: String| -> String {
            if s.len() <= limit {
                s
            } else {
                String::new()
            }
        };
        self.last_regexp_match.input = clamp(input.to_string());
        self.last_regexp_match.last_match = clamp(chars[start..end].iter().collect());
        self.last_regexp_match.left_context = clamp(chars[..start].iter().collect());
        self.last_regexp_match.right_context = clamp(chars[end..].iter().collect());
        let mut last_paren = String::new();
        for (slot, dest) in self.last_regexp_match.captures.iter_mut().enumerate() {
            let cap = groups
                .get(slot + 1)
                .copied()
                .flatten()
                .map(|(from, to)| clamp(chars[from..to].iter().collect()))
                .unwrap_or_default();
            if !cap.is_empty() {
                last_paren = cap.clone();
            }
            *dest = cap;
        }
        self.last_regexp_match.last_paren = last_paren;
    }

    /// `groups`: an object with every named group, or `undefined` when there is none.
    pub(super) fn groups_object(
        &mut self,
        names: &GroupNames,
        value: impl Fn(usize) -> ScriptValue,
    ) -> Result<ScriptValue, LumenError> {
        if names.is_empty() {
            return Ok(ScriptValue::Undefined);
        }
        let mut pairs: Vec<(String, ScriptValue)> = Vec::with_capacity(names.len());
        for (name, slot) in names {
            let group = value(*slot);
            // Alternatives may reuse a name; the one that took part wins.
            match pairs.iter_mut().find(|(key, _)| key == name) {
                Some((_, held)) if matches!(held, ScriptValue::Undefined) => *held = group,
                Some(_) => {}
                None => pairs.push((name.clone(), group)),
            }
        }
        self.alloc_plain_object(pairs)
    }

    /// The built-in `exec`: a global or sticky regexp searches from `lastIndex`, which moves to
    /// the end of the match, or back to 0 when nothing matches.
    fn native_exec(
        &mut self,
        regexp: &mut ScriptValue,
        input: &str,
    ) -> Result<ScriptValue, EvalAbort> {
        let (pattern, flags) = self.regexp_parts(regexp).unwrap_or_default();
        let stateful = flags.contains(['g', 'y']);
        let from = if stateful {
            self.regexp_last_index(regexp)
        } else {
            0
        };
        let groups = regex_captures_at(&pattern, &flags, input, from, DEFAULT_REGEX_STEPS)
            .map_err(|error| self.regex_error(&pattern, &flags, input, error))?;
        let end = groups.first().copied().flatten().map(|(_, end)| end);
        if stateful {
            self.set_regexp_last_index(regexp, end.unwrap_or(0));
        }
        if end.is_none() {
            return Ok(ScriptValue::Null);
        }
        let chars: Vec<char> = input.chars().collect();
        let names = regex_group_names(&pattern, &flags);
        Ok(self.match_array(&chars, input, &groups, &names, flags.contains('d'))?)
    }

    /// `RegExpExec`: the regexp's own or patched `exec` when a script replaced it, which must
    /// return an object or `null`; otherwise the built-in one.
    #[allow(clippy::too_many_arguments)]
    fn regexp_exec(
        &mut self,
        doc: &mut Document,
        regexp: &mut ScriptValue,
        input: &str,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let Some(id) = self.replaced_regexp_method(regexp, "exec") else {
            return self.native_exec(regexp, input);
        };
        let result = self.call_fn_with_this(
            doc,
            id,
            vec![ScriptValue::String(input.to_string().into())],
            Some(regexp.clone()),
            fuel,
            depth,
            event,
        )?;
        match result {
            ScriptValue::Null
            | ScriptValue::Object(_)
            | ScriptValue::ObjectRef(_)
            | ScriptValue::Array(_) => Ok(result),
            _ => Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                format!(
                    "RegExp exec method returned something other than an object or null {}",
                    self.describe_origin()
                ),
            ))),
        }
    }

    /// Calls `method` on a regular expression: the one a script installed, or the native one.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn regexp_method(
        &mut self,
        doc: &mut Document,
        regexp: ScriptValue,
        method: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        if let Some(id) = self.replaced_regexp_method(&regexp, method) {
            let value =
                self.call_user_fn_with_this(doc, id, args, Some(regexp), fuel, depth, event)?;
            return Ok((value, None));
        }
        if !self.regexp_methods.contains_key(method) {
            if let ScriptValue::Function(id) = self.get_member_value(doc, &regexp, method)? {
                let value =
                    self.call_user_fn_with_this(doc, id, args, Some(regexp), fuel, depth, event)?;
                return Ok((value, None));
            }
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                format!(
                    "'{}' is not a method of a regular expression {}",
                    super::truncate_chars(method, 64),
                    self.describe_origin()
                ),
            )));
        }
        self.native_regexp_method(doc, regexp, method, args, fuel, depth, event)
    }

    /// The native method itself, never a replacement a script installed under the same name.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn native_regexp_method(
        &mut self,
        doc: &mut Document,
        mut regexp: ScriptValue,
        method: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        if !self.is_regexp(&regexp) {
            // `RegExp.prototype` itself, or any object with its own `exec`.
            if method == "toString" {
                return Ok((ScriptValue::String("/(?:)/".into()), None));
            }
            let generic = (method == "@@split" && regexp.is_object())
                .then(|| self.function_property(self.host_fns.regexp, "__lib_split"))
                .flatten()
                .cloned();
            if let Some(ScriptValue::Function(split)) = generic {
                let parts = self.call_user_fn_with_this(
                    doc,
                    split,
                    args,
                    Some(regexp),
                    fuel,
                    depth,
                    event,
                )?;
                return Ok((parts, None));
            }
            return Err(self.method_type_error(format!(
                "RegExp.prototype.{method} called on an incompatible receiver ({})",
                regexp.type_of()
            )));
        }
        if method == "toString" {
            let text = self.regexp_text(&regexp).unwrap_or_default();
            return Ok((ScriptValue::String(text.into()), None));
        }
        if method == "compile" {
            let (source, flags) = self.regexp_arguments(&args);
            let compiled = self.regexp_pairs(&source, &flags);
            if let ScriptValue::ObjectRef(id) = &regexp {
                if let Some(slot) = self.plain_objects.get_mut(*id) {
                    *slot = compiled.into();
                }
            }
            return Ok((regexp, None));
        }
        let input = match args.first() {
            Some(value) => self.to_text(doc, value.clone(), fuel, depth, event.as_deref_mut())?,
            None => "undefined".to_string(),
        };
        let result = match method {
            "exec" => self.native_exec(&mut regexp, &input)?,
            "test" => {
                let found = self.regexp_exec(doc, &mut regexp, &input, fuel, depth, event)?;
                ScriptValue::Bool(!matches!(found, ScriptValue::Null))
            }
            "@@match" => self.regexp_match(doc, &mut regexp, &input, fuel, depth, event)?,
            "@@matchAll" => self.regexp_match_all(doc, &mut regexp, &input, fuel, depth, event)?,
            "@@search" => {
                let saved = self.regexp_last_index(&regexp);
                self.set_regexp_last_index(&mut regexp, 0);
                let found =
                    self.regexp_exec(doc, &mut regexp, &input, fuel, depth, event.as_deref_mut())?;
                self.set_regexp_last_index(&mut regexp, saved);
                match found {
                    ScriptValue::Null => ScriptValue::Number(-1.0),
                    found => self.read_script_property(
                        doc,
                        &found,
                        &ReceiverKey::Named("index"),
                        fuel,
                        depth,
                        event,
                    )?,
                }
            }
            "@@replace" => {
                let replacement = args.get(1).cloned().unwrap_or(ScriptValue::Undefined);
                ScriptValue::String(
                    (self.regexp_replace(
                        doc,
                        &mut regexp,
                        &input,
                        replacement,
                        fuel,
                        depth,
                        event,
                    )?)
                    .into(),
                )
            }
            _ => self.regexp_split(&regexp, &input, args.get(1))?,
        };
        Ok((result, None))
    }

    /// `new RegExp(pattern, flags)`'s arguments as text.
    pub(super) fn regexp_arguments(&self, args: &[ScriptValue]) -> (String, String) {
        let defined = |index: usize| {
            args.get(index)
                .filter(|value| !matches!(value, ScriptValue::Undefined))
        };
        let (source, flags) = match defined(0) {
            Some(value) => self
                .regexp_parts(value)
                .unwrap_or_else(|| (self.coerce_string(value), String::new())),
            None => (String::new(), String::new()),
        };
        (source, defined(1).map_or(flags, ScriptValue::to_js_string))
    }

    #[allow(clippy::too_many_arguments)]
    fn regexp_match(
        &mut self,
        doc: &mut Document,
        regexp: &mut ScriptValue,
        input: &str,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let (_, flags) = self.regexp_parts(regexp).unwrap_or_default();
        if !flags.contains('g') {
            return self.regexp_exec(doc, regexp, input, fuel, depth, event);
        }
        let texts: Vec<ScriptValue> = self
            .regexp_results(doc, regexp, input, fuel, depth, event)?
            .into_iter()
            .map(|found| ScriptValue::String(found.text.into()))
            .collect();
        if texts.is_empty() {
            return Ok(ScriptValue::Null);
        }
        self.charge_array_bytes(&texts)?;
        Ok(ScriptValue::Array(JsArray::from(texts)))
    }

    #[allow(clippy::too_many_arguments)]
    fn regexp_match_all(
        &mut self,
        doc: &mut Document,
        regexp: &mut ScriptValue,
        input: &str,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        // Works on a copy, so the original's `lastIndex` stays as it is.
        let (source, flags) = self.regexp_parts(regexp).unwrap_or_default();
        let mut items = Vec::new();
        if self.replaced_regexp_method(regexp, "exec").is_some() {
            let from = self.regexp_last_index(regexp);
            let mut copy = self.new_regexp(&source, &flags)?;
            self.set_regexp_last_index(&mut copy, from);
            loop {
                self.step_fuel(fuel)?;
                let found =
                    self.regexp_exec(doc, &mut copy, input, fuel, depth, event.as_deref_mut())?;
                if matches!(found, ScriptValue::Null) {
                    break;
                }
                let empty = self
                    .get_member_value(doc, &found, "0")?
                    .to_js_string()
                    .is_empty();
                if empty {
                    let next = self.regexp_last_index(&copy) + 1;
                    self.set_regexp_last_index(&mut copy, next);
                }
                items.push(found);
                if !flags.contains('g') {
                    break;
                }
            }
        } else {
            let from = self.regexp_last_index(regexp);
            let (matches, names) =
                regex_find_matches(&source, &flags, input, from, DEFAULT_REGEX_STEPS)
                    .map_err(|error| self.regex_error(&source, &flags, input, error))?;
            let chars: Vec<char> = input.chars().collect();
            for groups in &matches {
                self.step_fuel(fuel)?;
                items.push(self.match_array(&chars, input, groups, &names, flags.contains('d'))?);
            }
        }
        self.charge_array_bytes(&items)?;
        Ok(self.iterator_over(items, "regexp_string_iterator"))
    }

    fn regexp_split(
        &mut self,
        regexp: &ScriptValue,
        input: &str,
        limit: Option<&ScriptValue>,
    ) -> Result<ScriptValue, EvalAbort> {
        let (source, flags) = self.regexp_parts(regexp).unwrap_or_default();
        let mut parts: Vec<ScriptValue> = regex_split(&source, &flags, input, DEFAULT_REGEX_STEPS)
            .map_err(|error| self.regex_error(&source, &flags, input, error))?
            .into_iter()
            .map(|part| part.map_or(ScriptValue::Undefined, |s| ScriptValue::String(s.into())))
            .collect();
        parts.truncate(split_limit(limit));
        self.charge_array_bytes(&parts)?;
        Ok(ScriptValue::Array(JsArray::from(parts)))
    }

    /// Every match `@@replace` and `@@match` visit. Resets and advances `lastIndex` as the
    /// repeated `exec` calls they stand for would.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn regexp_results(
        &mut self,
        doc: &mut Document,
        regexp: &mut ScriptValue,
        input: &str,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<Vec<MatchText>, EvalAbort> {
        let (source, flags) = self.regexp_parts(regexp).unwrap_or_default();
        let global = flags.contains('g');
        if global {
            self.set_regexp_last_index(regexp, 0);
        }
        if self.replaced_regexp_method(regexp, "exec").is_none() {
            let from = if flags.contains('y') {
                self.regexp_last_index(regexp)
            } else {
                0
            };
            let (matches, names) =
                regex_find_matches(&source, &flags, input, from, DEFAULT_REGEX_STEPS)
                    .map_err(|error| self.regex_error(&source, &flags, input, error))?;
            if flags.contains('y') && !global {
                let end = matches
                    .first()
                    .and_then(|groups| groups[0])
                    .map_or(0, |(_, end)| end);
                self.set_regexp_last_index(regexp, end);
            }
            let chars: Vec<char> = input.chars().collect();
            let text = |span: &Option<(usize, usize)>| {
                span.map(|(from, to)| chars[from..to].iter().collect::<String>())
            };
            return Ok(matches
                .iter()
                .map(|groups| MatchText {
                    start: groups[0].map_or(0, |(from, _)| from),
                    text: groups.first().and_then(text).unwrap_or_default(),
                    groups: groups.iter().skip(1).map(text).collect(),
                    names: names.clone(),
                    named: None,
                })
                .collect());
        }
        let mut found = Vec::new();
        loop {
            self.step_fuel(fuel)?;
            let result = self.regexp_exec(doc, regexp, input, fuel, depth, event.as_deref_mut())?;
            if matches!(result, ScriptValue::Null) {
                return Ok(found);
            }
            let mut read = |ctx: &mut Self, doc: &mut Document, name: &str| {
                ctx.read_script_property(
                    doc,
                    &result,
                    &ReceiverKey::Named(name),
                    fuel,
                    depth,
                    event.as_deref_mut(),
                )
            };
            let text = match &result {
                ScriptValue::Array(items) => items
                    .items()
                    .first()
                    .cloned()
                    .unwrap_or(ScriptValue::Undefined),
                _ => read(self, doc, "0")?,
            }
            .to_js_string();
            let index = read(self, doc, "index")?.to_number();
            let named = read(self, doc, "groups")?;
            let groups = match &result {
                ScriptValue::Array(items) => items
                    .items()
                    .iter()
                    .skip(1)
                    .map(|value| {
                        (!matches!(value, ScriptValue::Undefined)).then(|| value.to_js_string())
                    })
                    .collect(),
                _ => Vec::new(),
            };
            if global && text.is_empty() {
                let next = self.regexp_last_index(regexp) + 1;
                self.set_regexp_last_index(regexp, next);
            }
            found.push(MatchText {
                start: if index.is_finite() && index > 0.0 {
                    index as usize
                } else {
                    0
                },
                text,
                groups,
                names: Vec::new(),
                named: Some(named),
            });
            if !global {
                return Ok(found);
            }
        }
    }
}

/// One match that `replace` substitutes.
pub(super) struct MatchText {
    /// Where the match starts, in characters.
    pub(super) start: usize,
    pub(super) text: String,
    /// The captured groups, without the whole match.
    pub(super) groups: Vec<Option<String>>,
    pub(super) names: GroupNames,
    /// The `groups` object a script's own `exec` returned.
    pub(super) named: Option<ScriptValue>,
}

/// Flags in the order `RegExp.prototype.flags` lists them.
fn sorted(flags: &str) -> String {
    "dgimsuvy".chars().filter(|&c| flags.contains(c)).collect()
}

/// The `limit` argument of `split`: no limit when it is missing.
pub(super) fn split_limit(limit: Option<&ScriptValue>) -> usize {
    match limit {
        None | Some(ScriptValue::Undefined) => usize::MAX,
        Some(value) => super::js_to_u32(value) as usize,
    }
}
