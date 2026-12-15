//! `String.prototype.replace` and `replaceAll`, and the string methods that accept a regular
//! expression or any object implementing the matching `Symbol` protocol.
//!
//! The replacement is a string with `$` substitutions (`$$`, `$&`, `` $` ``, `$'`, `$1`–`$99`,
//! `$<name>`) or a function called once per match with the match, its groups, the match offset,
//! the whole string and the named groups.

use super::regexp::MatchText;
use super::{EvalAbort, EventRuntimeState, ReceiverKey, ScriptContext, ScriptValue};
use lumen_dom::Document;
use lumen_error::{record, ErrorTier, Subsystem};
use lumen_limits::BudgetCounter;

impl ScriptContext {
    /// `text.replace(pattern, ...)`, `match`, `split`, ...: an object that implements the
    /// protocol `symbol` handles the call. Returns `None` for other patterns.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn delegate_to_symbol(
        &mut self,
        doc: &mut Document,
        text: &str,
        args: &[ScriptValue],
        symbol: &'static str,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<Option<ScriptValue>, EvalAbort> {
        let Some(pattern) = args.first().filter(|value| {
            matches!(
                value,
                ScriptValue::Object(_)
                    | ScriptValue::ObjectRef(_)
                    | ScriptValue::Function(_)
                    | ScriptValue::Array(_)
            )
        }) else {
            return Ok(None);
        };
        let mut call_args = vec![ScriptValue::String(text.to_string())];
        call_args.extend(args.iter().skip(1).cloned());
        if self.is_regexp(pattern) {
            let (value, _) =
                self.regexp_method(doc, pattern.clone(), symbol, call_args, fuel, depth, event)?;
            return Ok(Some(value));
        }
        let method = self.read_script_property(
            doc,
            pattern,
            &ReceiverKey::Named(symbol),
            fuel,
            depth,
            event.as_deref_mut(),
        )?;
        let ScriptValue::Function(id) = method else {
            return Ok(None);
        };
        self.call_user_fn_with_this(
            doc,
            id,
            call_args,
            Some(pattern.clone()),
            fuel,
            depth,
            event,
        )
        .map(Some)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn string_replace(
        &mut self,
        doc: &mut Document,
        subject: &str,
        args: &[ScriptValue],
        replace_all: bool,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        if replace_all {
            if let Some((_, flags)) = args.first().and_then(|value| self.regexp_parts(value)) {
                if !flags.contains('g') {
                    return Err(EvalAbort::Lumen(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_TYPE_ERROR",
                        format!(
                            "replaceAll must be called with a global RegExp {}",
                            self.describe_origin()
                        ),
                    )));
                }
            }
        }
        if let Some(value) = self.delegate_to_symbol(
            doc,
            subject,
            args,
            "@@replace",
            fuel,
            call_depth,
            event_state.as_deref_mut(),
        )? {
            return Ok(value);
        }
        let needle = match args.first() {
            Some(value) => self.to_text(
                doc,
                value.clone(),
                fuel,
                call_depth,
                event_state.as_deref_mut(),
            )?,
            None => "undefined".to_string(),
        };
        let chars: Vec<char> = subject.chars().collect();
        let needle_chars: Vec<char> = needle.chars().collect();
        let matches = literal_matches(&chars, &needle_chars, replace_all)
            .into_iter()
            .map(|start| MatchText {
                start,
                text: needle.clone(),
                groups: Vec::new(),
                names: Vec::new(),
                named: None,
            })
            .collect();
        let replacement = args.get(1).cloned().unwrap_or(ScriptValue::Undefined);
        self.replace_matches(
            doc,
            subject,
            matches,
            replacement,
            fuel,
            call_depth,
            event_state,
        )
        .map(ScriptValue::String)
    }

    /// `RegExp.prototype[Symbol.replace]`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn regexp_replace(
        &mut self,
        doc: &mut Document,
        regexp: &mut ScriptValue,
        subject: &str,
        replacement: ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<String, EvalAbort> {
        let matches =
            self.regexp_results(doc, regexp, subject, fuel, depth, event.as_deref_mut())?;
        self.replace_matches(doc, subject, matches, replacement, fuel, depth, event)
    }

    /// Rebuilds `subject` with every match replaced.
    #[allow(clippy::too_many_arguments)]
    fn replace_matches(
        &mut self,
        doc: &mut Document,
        subject: &str,
        matches: Vec<MatchText>,
        replacement: ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<String, EvalAbort> {
        if matches.is_empty() {
            return Ok(subject.to_string());
        }
        let function = match &replacement {
            ScriptValue::Function(id) => Some(*id),
            _ => None,
        };
        let template: Vec<char> = if function.is_some() {
            Vec::new()
        } else {
            self.to_text(doc, replacement, fuel, depth, event.as_deref_mut())?
                .chars()
                .collect()
        };
        let chars: Vec<char> = subject.chars().collect();
        let mut out = String::with_capacity(subject.len());
        let mut cursor = 0usize;
        for found in matches {
            self.step_fuel(fuel)?;
            let start = found.start.min(chars.len());
            let end = start
                .saturating_add(found.text.chars().count())
                .min(chars.len());
            let named = match found.named.clone() {
                Some(named) => named,
                None => self.groups_object(&found.names, |slot| {
                    slot.checked_sub(1)
                        .and_then(|at| found.groups.get(at).cloned().flatten())
                        .map_or(ScriptValue::Undefined, ScriptValue::String)
                })?,
            };
            let text = if let Some(id) = function {
                let mut call_args = Vec::with_capacity(found.groups.len() + 4);
                call_args.push(ScriptValue::String(found.text.clone()));
                call_args.extend(found.groups.iter().map(|group| {
                    group
                        .clone()
                        .map_or(ScriptValue::Undefined, ScriptValue::String)
                }));
                call_args.push(ScriptValue::Number(start as f64));
                call_args.push(ScriptValue::String(subject.to_string()));
                if !matches!(named, ScriptValue::Undefined) {
                    call_args.push(named);
                }
                let value =
                    self.call_user_fn(doc, id, call_args, fuel, depth, event.as_deref_mut())?;
                self.to_text(doc, value, fuel, depth, event.as_deref_mut())?
            } else {
                let named = match &named {
                    ScriptValue::Undefined => None,
                    groups => Some(self.object_properties(groups).unwrap_or_default().to_vec()),
                };
                expand_template(&template, &chars, &found, (start, end), named.as_deref())
            };
            // A script's own `exec` may report matches out of order: those are dropped.
            if start >= cursor {
                out.extend(&chars[cursor..start]);
                out.push_str(&text);
                self.ensure_heap_room(out.len())?;
                cursor = end;
            }
        }
        out.extend(&chars[cursor..]);
        self.ensure_heap_room(out.len())?;
        Ok(out)
    }
}

/// Where a literal string occurs: the first place, or every place when `all` is set. An
/// empty needle matches before every character and at the end, as in browsers.
fn literal_matches(haystack: &[char], needle: &[char], all: bool) -> Vec<usize> {
    let mut starts = Vec::new();
    let mut from = 0usize;
    while from <= haystack.len() {
        let found = if needle.is_empty() {
            Some(from)
        } else {
            haystack[from..]
                .windows(needle.len())
                .position(|window| window == needle)
                .map(|offset| from + offset)
        };
        let Some(start) = found else {
            break;
        };
        starts.push(start);
        if !all {
            break;
        }
        from = start + needle.len().max(1);
    }
    starts
}

/// `template` with its `$` substitutions for one match, which covers `start..end` of `subject`.
fn expand_template(
    template: &[char],
    subject: &[char],
    found: &MatchText,
    (start, end): (usize, usize),
    named: Option<&[(String, ScriptValue)]>,
) -> String {
    let mut out = String::with_capacity(template.len());
    let mut i = 0usize;
    while i < template.len() {
        let ch = template[i];
        if ch != '$' || i + 1 >= template.len() {
            out.push(ch);
            i += 1;
            continue;
        }
        let next = template[i + 1];
        match next {
            '$' => {
                out.push('$');
                i += 2;
            }
            '&' => {
                out.push_str(&found.text);
                i += 2;
            }
            '`' => {
                out.extend(&subject[..start]);
                i += 2;
            }
            '\'' => {
                out.extend(&subject[end..]);
                i += 2;
            }
            '0'..='9' => {
                let group_count = found.groups.len();
                let one = next.to_digit(10).unwrap_or(0) as usize;
                let two = template
                    .get(i + 2)
                    .and_then(|c| c.to_digit(10))
                    .map(|d| one * 10 + d as usize);
                // Two digits win when they name an existing group, as in browsers.
                let (index, width) = match two.filter(|&n| n >= 1 && n <= group_count) {
                    Some(index) => (index, 3),
                    None => (one, 2),
                };
                if index >= 1 && index <= group_count {
                    if let Some(text) = &found.groups[index - 1] {
                        out.push_str(text);
                    }
                    i += width;
                } else {
                    out.push('$');
                    i += 1;
                }
            }
            '<' if named.is_some() => {
                let rest = &template[i + 2..];
                if let Some(close) = rest.iter().position(|&c| c == '>') {
                    let name: String = rest[..close].iter().collect();
                    let value = named
                        .unwrap_or_default()
                        .iter()
                        .find(|(key, _)| *key == name)
                        .map(|(_, value)| value);
                    if let Some(value) = value.filter(|v| !matches!(v, ScriptValue::Undefined)) {
                        out.push_str(&value.to_js_string());
                    }
                    i += close + 3;
                } else {
                    out.push('$');
                    i += 1;
                }
            }
            _ => {
                out.push('$');
                i += 1;
            }
        }
    }
    out
}
