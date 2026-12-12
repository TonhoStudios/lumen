//! `String.prototype.replace` and `replaceAll`.
//!
//! The pattern is a string or a regular expression; the replacement is a string with `$`
//! substitutions (`$$`, `$&`, `` $` ``, `$'`, `$1`–`$99`, `$<name>`) or a function called once
//! per match with the match, its groups, the match offset and the whole string.

use super::{
    extract_regexp_parts, host_object_tag, EvalAbort, EventRuntimeState, ScriptContext,
    ScriptValue,
};
use crate::regex_lite::{regex_replace_matches, CaptureSpans, DEFAULT_REGEX_STEPS};
use lumen_dom::Document;
use lumen_error::{record, ErrorTier, Subsystem};
use lumen_limits::BudgetCounter;

/// The matches one call replaces, with spans counted in characters.
struct Matches {
    spans: Vec<CaptureSpans>,
    group_names: Vec<(String, usize)>,
}

impl ScriptContext {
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
    ) -> Result<String, EvalAbort> {
        let chars: Vec<char> = subject.chars().collect();
        let matches = match args.first() {
            Some(ScriptValue::Object(pairs)) if host_object_tag(pairs) == Some("regexp") => {
                let (pattern, mut flags) = extract_regexp_parts(pairs);
                if replace_all && !flags.contains('g') {
                    flags.push('g');
                }
                let (spans, group_names) =
                    regex_replace_matches(&pattern, &flags, subject, DEFAULT_REGEX_STEPS)
                        .map_err(|()| {
                            EvalAbort::Lumen(record(
                                ErrorTier::Medium,
                                Subsystem::Script,
                                "SCRIPT_REGEX_LIMIT",
                                format!(
                                    "String.prototype.{}: /{pattern}/{flags} exceeded the \
                                     regular expression parser or match budget",
                                    if replace_all { "replaceAll" } else { "replace" }
                                ),
                            ))
                        })?;
                Matches { spans, group_names }
            }
            pattern => {
                let needle: Vec<char> = pattern
                    .map(ScriptValue::to_js_string)
                    .unwrap_or_else(|| "undefined".to_string())
                    .chars()
                    .collect();
                Matches {
                    spans: literal_matches(&chars, &needle, replace_all),
                    group_names: Vec::new(),
                }
            }
        };
        if matches.spans.is_empty() {
            return Ok(subject.to_string());
        }

        let replacement = args.get(1).cloned().unwrap_or(ScriptValue::Undefined);
        let template = match &replacement {
            ScriptValue::Function(_) => None,
            other => Some(other.to_js_string().chars().collect::<Vec<char>>()),
        };
        let text = |span: Option<(usize, usize)>| -> Option<String> {
            span.map(|(from, to)| chars[from..to].iter().collect())
        };

        let mut out = String::with_capacity(subject.len());
        let mut cursor = 0usize;
        for groups in &matches.spans {
            self.step_fuel(fuel)?;
            let Some(Some((start, end))) = groups.first().copied() else {
                continue;
            };
            out.extend(&chars[cursor..start]);
            match (&template, &replacement) {
                (Some(template), _) => {
                    expand_template(&mut out, template, &chars, groups, &matches.group_names);
                }
                (None, ScriptValue::Function(fn_id)) => {
                    let mut call_args = Vec::with_capacity(groups.len() + 3);
                    call_args.extend(
                        groups
                            .iter()
                            .map(|span| text(*span).map_or(ScriptValue::Undefined, ScriptValue::String)),
                    );
                    call_args.push(ScriptValue::Number(start as f64));
                    call_args.push(ScriptValue::String(subject.to_string()));
                    let value = self.call_user_fn(
                        doc,
                        *fn_id,
                        call_args,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?;
                    out.push_str(&value.to_js_string());
                }
                (None, _) => {}
            }
            self.ensure_heap_room(out.len())?;
            cursor = end;
        }
        out.extend(&chars[cursor..]);
        self.ensure_heap_room(out.len())?;
        Ok(out)
    }
}

/// Where a literal string occurs: the first place, or every place when `all` is set. An
/// empty needle matches before every character and at the end, as in browsers.
fn literal_matches(haystack: &[char], needle: &[char], all: bool) -> Vec<CaptureSpans> {
    let mut spans = Vec::new();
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
        let end = start + needle.len();
        spans.push(vec![Some((start, end))]);
        if !all {
            break;
        }
        from = if needle.is_empty() { start + 1 } else { end };
    }
    spans
}

/// Appends `template` with its `$` substitutions for one match.
fn expand_template(
    out: &mut String,
    template: &[char],
    subject: &[char],
    groups: &CaptureSpans,
    group_names: &[(String, usize)],
) {
    let push_span = |out: &mut String, span: Option<(usize, usize)>| {
        if let Some((from, to)) = span {
            out.extend(&subject[from..to]);
        }
    };
    let whole = groups.first().copied().flatten().unwrap_or((0, 0));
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
                push_span(out, Some(whole));
                i += 2;
            }
            '`' => {
                push_span(out, Some((0, whole.0)));
                i += 2;
            }
            '\'' => {
                push_span(out, Some((whole.1, subject.len())));
                i += 2;
            }
            '0'..='9' => {
                let group_count = groups.len().saturating_sub(1);
                let one = next.to_digit(10).unwrap_or(0) as usize;
                let two = template
                    .get(i + 2)
                    .and_then(|c| c.to_digit(10))
                    .map(|d| one * 10 + d as usize);
                // Two digits win when they name an existing group, as in browsers.
                if let Some(index) = two.filter(|&n| n >= 1 && n <= group_count) {
                    push_span(out, groups[index]);
                    i += 3;
                } else if one >= 1 && one <= group_count {
                    push_span(out, groups[one]);
                    i += 2;
                } else {
                    out.push('$');
                    i += 1;
                }
            }
            '<' if !group_names.is_empty() => {
                let rest = &template[i + 2..];
                if let Some(close) = rest.iter().position(|&c| c == '>') {
                    let name: String = rest[..close].iter().collect();
                    if let Some((_, slot)) = group_names.iter().find(|(n, _)| *n == name) {
                        push_span(out, groups.get(*slot).copied().flatten());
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
}
