//! Media query evaluation (`@media` preludes, `matchMedia`) against a [`MediaContext`].
//!
//! Covers Media Queries Level 4: media types, `not`/`only`, `and`/`or`, nested parentheses,
//! the range syntax (`(width >= 600px)`, `(400px < width <= 700px)`), and the features pages
//! test in practice. Lumen describes a desktop screen: a fine pointer that can hover, one
//! device pixel per CSS pixel, colour output, scripting enabled and no motion or contrast
//! preference. An unknown feature never matches, as browsers do.

use crate::parser::{parse_length, CssLength};
use crate::types::MediaContext;

/// Whether the media query list `query` (comma-separated) matches `media`. An empty list
/// matches.
#[must_use]
pub fn media_query_matches(query: &str, media: &MediaContext) -> bool {
    if !nesting_is_bounded(query) {
        return false;
    }
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return true;
    }
    split_top_level(trimmed, ',')
        .into_iter()
        .any(|branch| eval_query(branch.trim(), media as &dyn Features))
}

/// Whether `query` nests at most 32 parentheses deep, which bounds the
/// recursion of its evaluation; a deeper one is recorded and never matches.
fn nesting_is_bounded(query: &str) -> bool {
    let mut depth = 0usize;
    for byte in query.bytes() {
        match byte {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            _ => continue,
        }
        if depth > 32 {
            let _ = lumen_error::record(
                lumen_error::ErrorTier::Medium,
                lumen_error::Subsystem::Css,
                "CSS_MEDIA_DEPTH",
                "media or container query exceeds 32 nested parentheses",
            );
            return false;
        }
    }
    true
}

/// Where the features of a condition get their values: the viewport for
/// `@media`, a container's box for `@container`.
pub(crate) trait Features {
    /// The value of the feature `name`, or `None` when it has none here.
    fn feature(&self, name: &str) -> Option<FeatureValue>;
}

/// The size of a query container. An `inline-size` container has no height
/// to query.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ContainerBox {
    pub width: f64,
    pub height: Option<f64>,
}

impl Features for ContainerBox {
    fn feature(&self, name: &str) -> Option<FeatureValue> {
        let w = self.width;
        Some(match name {
            "width" | "inline-size" => FeatureValue::Number(w),
            "height" | "block-size" => FeatureValue::Number(self.height?),
            "aspect-ratio" => {
                let h = self.height?;
                FeatureValue::Number(if h > 0.0 { w / h } else { 0.0 })
            }
            "orientation" => FeatureValue::Keyword(if w > self.height? {
                "landscape"
            } else {
                "portrait"
            }),
            _ => return None,
        })
    }
}

/// Whether the `@container` condition `condition` holds for a container of
/// size `size`. A feature the container cannot answer makes it false.
pub(crate) fn container_condition_matches(condition: &str, size: &ContainerBox) -> bool {
    if !nesting_is_bounded(condition) {
        return false;
    }
    let lower = condition.trim().to_ascii_lowercase();
    !lower.is_empty() && eval_condition(&lower, size).unwrap_or(false)
}

/// One query of a list: `[not|only] type [and condition]` or a condition alone.
fn eval_query(query: &str, media: &dyn Features) -> bool {
    if query.is_empty() {
        return false;
    }
    let lower = query.to_ascii_lowercase();
    let rest = lower.trim();
    if rest.starts_with('(') {
        return eval_condition(rest, media).unwrap_or(false);
    }
    let (negated, rest) = if let Some(after) = strip_keyword(rest, "not") {
        (true, after)
    } else if let Some(after) = strip_keyword(rest, "only") {
        (false, after)
    } else {
        (false, rest)
    };
    if rest.starts_with('(') {
        // `not (condition)`.
        let result = eval_condition(rest, media).unwrap_or(false);
        return result != negated;
    }
    let (media_type, condition) = match rest.find(char::is_whitespace) {
        Some(idx) => (&rest[..idx], rest[idx..].trim()),
        None => (rest, ""),
    };
    let type_matches = matches!(media_type, "all" | "screen");
    let matched = if condition.is_empty() {
        type_matches
    } else {
        let Some(after_and) = strip_keyword(condition, "and") else {
            return false;
        };
        type_matches && eval_condition(after_and, media).unwrap_or(false)
    };
    matched != negated
}

/// A condition: `not <in-parens>`, or in-parens joined by `and` or by `or`. `None` when it
/// cannot be parsed (an invalid query never matches).
fn eval_condition(condition: &str, media: &dyn Features) -> Option<bool> {
    let condition = condition.trim();
    if let Some(after) = strip_keyword(condition, "not") {
        return eval_in_parens(after.trim(), media).map(|v| !v);
    }
    let and_parts = split_keyword(condition, "and");
    if and_parts.len() > 1 {
        let mut all = true;
        for part in and_parts {
            all &= eval_in_parens(part.trim(), media)?;
        }
        return Some(all);
    }
    let or_parts = split_keyword(condition, "or");
    if or_parts.len() > 1 {
        let mut any = false;
        for part in or_parts {
            any |= eval_in_parens(part.trim(), media)?;
        }
        return Some(any);
    }
    eval_in_parens(condition, media)
}

/// `( condition )` or `( feature )`.
fn eval_in_parens(text: &str, media: &dyn Features) -> Option<bool> {
    let text = text.trim();
    if !(text.starts_with('(') && text.ends_with(')'))
        || matching_close(text) != Some(text.len() - 1)
    {
        return None;
    }
    let inner = text[1..text.len() - 1].trim();
    if inner.starts_with('(') || inner.starts_with("not ") {
        return eval_condition(inner, media);
    }
    Some(eval_feature(inner, media))
}

/// Index of the `)` closing the `(` at index 0.
fn matching_close(text: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (i, ch) in text.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

fn eval_feature(feature: &str, media: &dyn Features) -> bool {
    if let Some((name, value)) = feature.split_once(':') {
        return eval_plain_feature(name.trim(), value.trim(), media);
    }
    if feature.contains(['<', '>', '=']) {
        return eval_range_feature(feature, media).unwrap_or(false);
    }
    eval_boolean_feature(feature.trim(), media)
}

/// The value a feature has in this environment, for comparisons.
pub(crate) enum FeatureValue {
    Number(f64),
    Keyword(&'static str),
}

impl Features for MediaContext {
    fn feature(&self, name: &str) -> Option<FeatureValue> {
        let media = self;
        let w = f64::from(media.viewport_width);
        let h = f64::from(media.viewport_height);
        Some(match name {
            "width" | "device-width" => FeatureValue::Number(w),
            "height" | "device-height" => FeatureValue::Number(h),
            "aspect-ratio" | "device-aspect-ratio" => {
                FeatureValue::Number(if h > 0.0 { w / h } else { 0.0 })
            }
            "resolution" | "-webkit-device-pixel-ratio" | "device-pixel-ratio" => {
                FeatureValue::Number(1.0)
            }
            "color" => FeatureValue::Number(8.0),
            "color-index" | "monochrome" | "grid" => FeatureValue::Number(0.0),
            "orientation" => {
                FeatureValue::Keyword(if media.viewport_width >= media.viewport_height {
                    "landscape"
                } else {
                    "portrait"
                })
            }
            "prefers-color-scheme" => {
                FeatureValue::Keyword(if media.dark_mode { "dark" } else { "light" })
            }
            "hover" | "any-hover" => FeatureValue::Keyword("hover"),
            "pointer" | "any-pointer" => FeatureValue::Keyword("fine"),
            "prefers-reduced-motion"
            | "prefers-reduced-transparency"
            | "prefers-reduced-data"
            | "prefers-contrast" => FeatureValue::Keyword("no-preference"),
            "forced-colors" | "inverted-colors" => FeatureValue::Keyword("none"),
            "display-mode" => FeatureValue::Keyword("browser"),
            "scripting" => FeatureValue::Keyword("enabled"),
            "update" => FeatureValue::Keyword("fast"),
            "overflow-block" => FeatureValue::Keyword("scroll"),
            "overflow-inline" => FeatureValue::Keyword("scroll"),
            "color-gamut" => FeatureValue::Keyword("srgb"),
            "dynamic-range" | "video-dynamic-range" => FeatureValue::Keyword("standard"),
            _ => return None,
        })
    }
}

/// Parses a comparison value for `name`: a length for sizes, a ratio for aspect ratios, a
/// resolution for resolutions, a plain number otherwise.
fn parse_feature_number(name: &str, value: &str) -> Option<f64> {
    let value = value.trim();
    match name {
        "width" | "height" | "device-width" | "device-height" | "inline-size" | "block-size" => {
            parse_length_px(value)
        }
        "aspect-ratio" | "device-aspect-ratio" => parse_ratio(value),
        "resolution" => parse_resolution(value),
        _ => value.parse::<f64>().ok(),
    }
}

fn eval_plain_feature(name: &str, value: &str, media: &dyn Features) -> bool {
    // Prefixed legacy forms (`-webkit-min-device-pixel-ratio`, `min--moz-device-pixel-ratio`).
    let normalized = name
        .replace("min--moz-device-pixel-ratio", "min-resolution")
        .replace("max--moz-device-pixel-ratio", "max-resolution")
        .replace("-webkit-min-device-pixel-ratio", "min-resolution")
        .replace("-webkit-max-device-pixel-ratio", "max-resolution")
        .replace("-webkit-device-pixel-ratio", "resolution");
    let (prefix, base) = if let Some(base) = normalized.strip_prefix("min-") {
        (Some(true), base)
    } else if let Some(base) = normalized.strip_prefix("max-") {
        (Some(false), base)
    } else {
        (None, normalized.as_str())
    };
    let Some(actual) = media.feature(base) else {
        return false;
    };
    match actual {
        FeatureValue::Keyword(keyword) => prefix.is_none() && keyword_matches(base, keyword, value),
        FeatureValue::Number(actual) => {
            let wanted = if name.contains("pixel-ratio") {
                value.parse::<f64>().ok()
            } else {
                parse_feature_number(base, value)
            };
            let Some(wanted) = wanted else {
                return false;
            };
            match prefix {
                Some(true) => actual >= wanted - 1e-9,
                Some(false) => actual <= wanted + 1e-9,
                None => {
                    (actual - wanted).abs() < 1e-6
                        || (base == "width" || base == "height") && (actual - wanted).abs() < 0.5
                }
            }
        }
    }
}

fn keyword_matches(name: &str, actual: &str, wanted: &str) -> bool {
    match name {
        // A mouse also satisfies the coarser levels' tests of `any-*` features only when
        // they name it exactly.
        "hover" | "any-hover" => wanted == actual,
        _ => wanted == actual,
    }
}

/// A feature in a boolean context (`(hover)`, `(color)`): true unless its value is zero or
/// `none`.
fn eval_boolean_feature(name: &str, media: &dyn Features) -> bool {
    match media.feature(name) {
        Some(FeatureValue::Number(n)) => n != 0.0,
        Some(FeatureValue::Keyword(k)) => !matches!(k, "none" | "no-preference"),
        None => false,
    }
}

/// `(width >= 600px)`, `(600px <= width)`, `(400px < width <= 700px)`.
fn eval_range_feature(feature: &str, media: &dyn Features) -> Option<bool> {
    let tokens = split_range(feature)?;
    let is_name = |s: &str| s.chars().all(|c| c.is_ascii_alphabetic() || c == '-');
    match tokens.as_slice() {
        [a, op, b] => {
            if is_name(a) && !is_name(b) {
                let actual = numeric_feature(a, media)?;
                let wanted = parse_feature_number(a, b)?;
                Some(compare(actual, op, wanted))
            } else if is_name(b) {
                let actual = numeric_feature(b, media)?;
                let wanted = parse_feature_number(b, a)?;
                Some(compare(wanted, op, actual))
            } else {
                None
            }
        }
        [a, op1, name, op2, b] if is_name(name) => {
            let actual = numeric_feature(name, media)?;
            let low = parse_feature_number(name, a)?;
            let high = parse_feature_number(name, b)?;
            Some(compare(low, op1, actual) && compare(actual, op2, high))
        }
        _ => None,
    }
}

fn numeric_feature(name: &str, media: &dyn Features) -> Option<f64> {
    match media.feature(name)? {
        FeatureValue::Number(n) => Some(n),
        FeatureValue::Keyword(_) => None,
    }
}

fn compare(a: f64, op: &str, b: f64) -> bool {
    match op {
        "<" => a < b,
        "<=" => a <= b + 1e-9,
        ">" => a > b,
        ">=" => a >= b - 1e-9,
        "=" => (a - b).abs() < 1e-6,
        _ => false,
    }
}

/// Splits a range feature into operands and operators.
fn split_range(text: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if matches!(ch, '<' | '>' | '=') {
            if !current.trim().is_empty() {
                out.push(current.trim().to_string());
            }
            current.clear();
            let mut op = ch.to_string();
            if ch != '=' && chars.peek() == Some(&'=') {
                op.push('=');
                chars.next();
            }
            out.push(op);
        } else {
            current.push(ch);
        }
    }
    if !current.trim().is_empty() {
        out.push(current.trim().to_string());
    }
    (out.len() == 3 || out.len() == 5).then_some(out)
}

fn parse_length_px(value: &str) -> Option<f64> {
    match parse_length(value, false)? {
        CssLength::Px(px) => Some(f64::from(px)),
        CssLength::Em(em) | CssLength::Rem(em) => Some(f64::from(em) * 16.0),
        _ => None,
    }
}

fn parse_ratio(value: &str) -> Option<f64> {
    match value.split_once('/') {
        Some((a, b)) => {
            let a: f64 = a.trim().parse().ok()?;
            let b: f64 = b.trim().parse().ok()?;
            (b != 0.0).then(|| a / b)
        }
        None => value.parse().ok(),
    }
}

/// A resolution in dots per CSS pixel (`2dppx`, `2x`, `192dpi`, `75.6dpcm`).
fn parse_resolution(value: &str) -> Option<f64> {
    let value = value.trim();
    let split = value
        .find(|c: char| c.is_ascii_alphabetic())
        .unwrap_or(value.len());
    let number: f64 = value[..split].trim().parse().ok()?;
    match &value[split..] {
        "dppx" | "x" => Some(number),
        "dpi" => Some(number / 96.0),
        "dpcm" => Some(number * 2.54 / 96.0),
        _ => None,
    }
}

fn strip_keyword<'a>(input: &'a str, kw: &str) -> Option<&'a str> {
    let after = input.strip_prefix(kw)?;
    if after.starts_with(char::is_whitespace) || after.starts_with('(') {
        Some(after.trim_start())
    } else {
        None
    }
}

/// Splits `input` on `sep` outside parentheses.
pub(crate) fn split_top_level(input: &str, sep: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    for (i, ch) in input.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            c if c == sep && depth == 0 => {
                parts.push(&input[start..i]);
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&input[start..]);
    parts
}

/// Splits `input` on the keyword `kw` (`and`, `or`) outside parentheses.
fn split_keyword<'a>(input: &'a str, kw: &str) -> Vec<&'a str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            _ if depth == 0
                && input[i..].starts_with(kw)
                && (i == 0 || bytes[i - 1].is_ascii_whitespace() || bytes[i - 1] == b')')
                && input[i + kw.len()..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_whitespace() || c == '(') =>
            {
                parts.push(&input[start..i]);
                i += kw.len();
                start = i;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    parts.push(&input[start..]);
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(query: &str) -> bool {
        media_query_matches(query, &MediaContext::new(800, 600))
    }

    #[test]
    fn deeply_nested_queries_fail_closed() {
        let logs = lumen_error::ScopedThreadLogDir::new_temp("media_depth");
        let nested = |n| format!("{}color{}", "(".repeat(n), ")".repeat(n));
        assert!(m(&nested(32)));
        assert!(!m(&nested(4096)));
        assert!(std::fs::read_to_string(logs.path().join("medium.jsonl"))
            .unwrap()
            .contains("CSS_MEDIA_DEPTH"));
    }

    #[test]
    fn types_and_classic_features() {
        assert!(m(""));
        assert!(m("screen"));
        assert!(m("all and (min-width: 600px)"));
        assert!(!m("print"));
        assert!(m("not print"));
        assert!(!m("only screen and (max-width: 599px)"));
        assert!(m("(max-width: 500px), (min-width: 700px)"));
        assert!(m("(min-width: 40em)"));
        assert!(m("(orientation: landscape)"));
        assert!(!m("(prefers-color-scheme: dark)"));
        assert!(!m("(unknown-feature: 1)"));
        assert!(!m("screen and"));
    }

    #[test]
    fn range_syntax_and_logic() {
        assert!(m("(width >= 600px)"));
        assert!(!m("(width < 600px)"));
        assert!(m("(600px <= width)"));
        assert!(m("(400px < width <= 800px)"));
        assert!(!m("(400px < width < 800px)"));
        assert!(m("(max-width: 500px) or (hover: hover)"));
        assert!(m("not (max-width: 500px)"));
        assert!(m("screen and ((min-width: 700px) or (max-width: 100px))"));
        assert!(m("(height > 500px) and (width > 700px)"));
    }

    #[test]
    fn desktop_environment_features() {
        assert!(m("(hover: hover)"));
        assert!(m("(hover)"));
        assert!(!m("(hover: none)"));
        assert!(m("(pointer: fine)"));
        assert!(!m("(any-pointer: coarse)"));
        assert!(m("(prefers-reduced-motion: no-preference)"));
        assert!(!m("(prefers-reduced-motion: reduce)"));
        assert!(!m("(prefers-reduced-motion)"));
        assert!(!m("(min-resolution: 2dppx)"));
        assert!(m("(max-resolution: 1.5dppx)"));
        assert!(!m("(-webkit-min-device-pixel-ratio: 2)"));
        assert!(m("(min-aspect-ratio: 4/3)"));
        assert!(!m("(max-aspect-ratio: 1/1)"));
        assert!(m("(display-mode: browser)"));
        assert!(m("(color)"));
        assert!(!m("(monochrome)"));
        assert!(!m("(forced-colors: active)"));
    }
}
