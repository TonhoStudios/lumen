//! `RegExp` matching with `lastIndex` and capture groups.

use super::*;

impl ScriptContext {
    /// Runs `exec`/`test` for a global or sticky regex: the search starts at `lastIndex`, which
    /// moves to the end of the match, or back to 0 when nothing matches. Returns the updated
    /// regex as the receiver to store, so `while ((m = re.exec(s)))` loops advance and end.
    pub(super) fn exec_from_last_index(
        &mut self,
        mut pairs: Vec<(String, ScriptValue)>,
        pattern: &str,
        flags: &str,
        input: &str,
        test_only: bool,
    ) -> Result<(ScriptValue, Option<ScriptValue>), LumenError> {
        let last_index = pairs
            .iter()
            .find(|(k, _)| k == "lastIndex")
            .map_or(0.0, |(_, v)| v.to_number());
        let start = if last_index.is_finite() && last_index > 0.0 {
            last_index as usize
        } else {
            0
        };
        let (value, end) = self.match_with_groups_at(pattern, flags, input, start)?;
        let next_index = end.unwrap_or(0) as f64;
        if let Some((_, slot)) = pairs.iter_mut().find(|(k, _)| k == "lastIndex") {
            *slot = ScriptValue::Number(next_index);
        } else {
            pairs.push(("lastIndex".to_owned(), ScriptValue::Number(next_index)));
        }
        let result = if test_only {
            ScriptValue::Bool(end.is_some())
        } else {
            value
        };
        Ok((result, Some(ScriptValue::Object(pairs))))
    }

    pub(super) fn match_with_groups(
        &mut self,
        pattern: &str,
        flags: &str,
        input: &str,
    ) -> Result<ScriptValue, LumenError> {
        Ok(self.match_with_groups_at(pattern, flags, input, 0)?.0)
    }

    /// Matches from character `start` and returns the captures (or `null`) with the match end.
    pub(super) fn match_with_groups_at(
        &mut self,
        pattern: &str,
        flags: &str,
        input: &str,
        start: usize,
    ) -> Result<(ScriptValue, Option<usize>), LumenError> {
        let captures =
            crate::regex_lite::regex_captures_at(pattern, flags, input, start, DEFAULT_REGEX_STEPS)
                .map_err(|()| {
                    record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_REGEX_LIMIT",
                        format!(
                            "/{}/{flags} exceeded the regular expression parser or match \
                             budget on a {}-character input {}",
                            truncate_chars(pattern, 160),
                            input.chars().count(),
                            self.describe_origin()
                        ),
                    )
                })?;
        let Some(Some((_, match_end))) = captures.first().copied() else {
            return Ok((ScriptValue::Null, None));
        };
        // The result is temporary: it is charged to the heap when a script stores it.
        let chars: Vec<_> = input.chars().collect();
        let values = captures
            .into_iter()
            .map(|span| match span {
                Some((from, to)) => ScriptValue::String(chars[from..to].iter().collect()),
                None => ScriptValue::Undefined,
            })
            .collect();
        Ok((ScriptValue::Array(values), Some(match_end)))
    }
}
