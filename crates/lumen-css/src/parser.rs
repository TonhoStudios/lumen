#![forbid(unsafe_code)]

//! Safe CSS3 tokenizer, stylesheet parser, inline declaration parser, and value parsers.

use std::collections::HashSet;

use lumen_error::{ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, BudgetCounter, LimitKind, LimitViolation, ResourceLimits};

use crate::layers::ANONYMOUS_LAYER;
use crate::selectors::{parse_selector_list, split_top_level_commas as split_selector_list};
use crate::types::{
    AnimationDirection, AnimationIterationCount, ColorRgba, ContainerQuery, CssAnimationSpec,
    CssTransitionSpec, Declaration, Dimension, FontFaceRule, GradientStop, KeyframeStop,
    KeyframesRule, LinearGradient, MediaContext, ObjectFit, RadialGradient, Rule, Stylesheet,
};

mod aliases;
mod rules;

use rules::SheetParser;

const MAX_MEDIA_NESTING_DEPTH: usize = 16;
const MAX_UNKNOWN_LOG_DEDUP: usize = 64;

pub(crate) use crate::color::{parse_color, ColorContext, ColorValue};

/// Parsed CSS length or dimension token before resolving `em` / `rem`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum CssLength {
    Auto,
    Px(f32),
    Em(f32),
    Rem(f32),
    Percent(f32),
    Calc {
        px: f32,
        em: f32,
        rem: f32,
        percent: f32,
    },
    /// `min()`, `max()` or `clamp()` of terms that cannot be compared yet.
    Bounded(crate::bounded::BoundedTerms),
}

impl CssLength {
    /// The expression of a `Bounded` length with ems and rems resolved, and whether it
    /// depends on a percentage.
    pub(crate) fn bounded(
        self,
        em_base: f32,
        rem_base: f32,
    ) -> Option<(crate::bounded::Bounds<crate::bounded::Linear>, bool)> {
        let Self::Bounded(terms) = self else {
            return None;
        };
        let bounds = terms.resolve(em_base, rem_base)?;
        let relative = [Some(bounds.value), bounds.low, bounds.high]
            .into_iter()
            .flatten()
            .any(|part| part.percent != 0.0);
        Some((bounds, relative))
    }

    #[must_use]
    pub(crate) fn resolve_px(self, em_base: f32, rem_base: f32) -> Option<f32> {
        let val = match self {
            Self::Auto | Self::Percent(_) => return None,
            Self::Px(px) => px,
            Self::Em(em) => em * em_base,
            Self::Rem(rem) => rem * rem_base,
            Self::Calc {
                px,
                em,
                rem,
                percent: 0.0,
            } => px + em * em_base + rem * rem_base,
            Self::Calc { .. } => return None,
            Self::Bounded(_) => match self.bounded(em_base, rem_base)? {
                (bounds, false) => bounds.resolve(0.0),
                (_, true) => return None,
            },
        };
        if val.is_finite() {
            Some(val)
        } else {
            None
        }
    }

    /// The pixels and the percentage of the container that make up the length.
    #[must_use]
    pub(crate) fn resolve_parts(self, em_base: f32, rem_base: f32) -> Option<(f32, f32)> {
        match self {
            Self::Percent(percent) => Some((0.0, percent)),
            Self::Calc {
                px,
                em,
                rem,
                percent,
            } => {
                let length = Self::Calc {
                    px,
                    em,
                    rem,
                    percent: 0.0,
                };
                length.resolve_px(em_base, rem_base).map(|px| (px, percent))
            }
            // Only a fixed bound has parts; one that depends on a percentage has none.
            _ => self.resolve_px(em_base, rem_base).map(|px| (px, 0.0)),
        }
    }

    #[must_use]
    pub(crate) fn resolve_dimension(self, em_base: f32, rem_base: f32) -> Option<Dimension> {
        match self {
            Self::Auto => Some(Dimension::Auto),
            Self::Percent(percent) => Some(Dimension::Percent(percent)),
            Self::Bounded(_) => match self.bounded(em_base, rem_base)? {
                (bounds, false) => Some(Dimension::Px(bounds.resolve(0.0))),
                (bounds, true) => {
                    crate::bounded::BoundedLength::intern(bounds).map(Dimension::Bounded)
                }
            },
            _ => self.resolve_parts(em_base, rem_base).map(|(px, percent)| {
                if percent == 0.0 {
                    Dimension::Px(px)
                } else {
                    Dimension::Calc { px, percent }
                }
            }),
        }
    }
}

fn limit_error(violation: LimitViolation) -> LumenError {
    lumen_error::record(
        ErrorTier::Medium,
        Subsystem::Css,
        violation.kind.as_str(),
        violation.to_string(),
    )
}

/// Whether `err` is a limit that only drops the rule that broke it.
///
/// Rules over their own size budgets (selectors, declarations, `@keyframes` stops, the size
/// of one selector) are dropped, and so are `@keyframes` and `@font-face` rules past the
/// sheet's count of them, as browsers ignore rules they cannot use. `CSS_BYTES` and
/// `CSS_RULES` still stop parsing the sheet.
fn is_per_rule_limit(err: &LumenError) -> bool {
    [
        LimitKind::SelectorsPerRule,
        LimitKind::DeclarationsPerRule,
        LimitKind::KeyframesStops,
        LimitKind::StringBytes,
        LimitKind::SelectorNestingDepth,
        LimitKind::KeyframesRules,
        LimitKind::WebFonts,
    ]
    .iter()
    .any(|kind| err.code == kind.as_str())
}

pub(crate) fn record_unknown_property(prop: &str, seen: Option<&mut HashSet<String>>) {
    if let Some(set) = seen {
        if set.contains(prop) {
            return;
        }
        if set.len() < MAX_UNKNOWN_LOG_DEDUP {
            set.insert(prop.to_string());
        }
    }
    let preview: String = prop.chars().take(64).collect();
    let _ = lumen_error::record(
        ErrorTier::Low,
        Subsystem::Css,
        "UNKNOWN_CSS_PROPERTY",
        format!("ignored unknown CSS property '{preview}'"),
    );
}

/// Parses a complete CSS stylesheet using default [`MediaContext`] (`800x600`, light mode) while
/// enforcing all resource limits.
pub fn parse_stylesheet(css: &str, limits: &ResourceLimits) -> Result<Stylesheet, LumenError> {
    parse_stylesheet_with_media(css, &MediaContext::default(), limits)
}

/// Parses a complete CSS stylesheet evaluating `@media` rules against `media` while enforcing all
/// resource limits.
fn is_active_supports_query(prelude: &str, limits: &ResourceLimits, depth: usize) -> bool {
    if depth >= MAX_MEDIA_NESTING_DEPTH {
        return false;
    }
    let trimmed = prelude.trim();
    if trimmed.is_empty() {
        return false;
    }
    // Split on top-level `or` / `and` keywords outside parentheses.
    let or_parts = split_supports_combinator(trimmed, "or");
    if or_parts.len() > 1 {
        return or_parts
            .into_iter()
            .any(|part| is_active_supports_query(part, limits, depth + 1));
    }
    let and_parts = split_supports_combinator(trimmed, "and");
    if and_parts.len() > 1 {
        return and_parts
            .into_iter()
            .all(|part| is_active_supports_query(part, limits, depth + 1));
    }
    if let Some(rest) = trimmed
        .strip_prefix("not")
        .filter(|r| r.starts_with(char::is_whitespace) || r.starts_with('('))
    {
        return !is_active_supports_query(rest, limits, depth + 1);
    }
    if trimmed.starts_with('(') && trimmed.ends_with(')') {
        let inner = trimmed[1..trimmed.len() - 1].trim();
        if inner.starts_with("not")
            && inner[3..]
                .chars()
                .next()
                .is_some_and(|c| c.is_whitespace() || c == '(')
            || !split_supports_combinator(inner, "and").is_empty()
                && split_supports_combinator(inner, "and").len() > 1
            || split_supports_combinator(inner, "or").len() > 1
            || (inner.starts_with('(') && inner.ends_with(')'))
        {
            return is_active_supports_query(inner, limits, depth + 1);
        }
        if inner.contains(':') {
            let mut seen = HashSet::new();
            return parse_declarations_block(inner, limits, &mut seen).is_ok_and(|decls| {
                !decls.is_empty() && decls.iter().all(supports_declaration_value)
            });
        }
    }
    false
}

/// Whether `@supports` should accept a declaration's value. Color properties
/// must hold colors Lumen can parse; other known properties are accepted.
fn supports_declaration_value(decl: &Declaration) -> bool {
    let value = decl.value.trim();
    if value.to_ascii_lowercase().contains("var(") {
        return true;
    }
    match decl.property.to_ascii_lowercase().as_str() {
        "color"
        | "background-color"
        | "border-top-color"
        | "border-right-color"
        | "border-bottom-color"
        | "border-left-color"
        | "outline-color"
        | "text-decoration-color"
        | "caret-color"
        | "accent-color"
        | "column-rule-color"
        | "fill"
        | "stroke"
        | "stop-color"
        | "flood-color"
        | "lighting-color"
        | "-webkit-text-fill-color" => is_css_wide_keyword(value) || parse_color(value).is_some(),
        "border-color" => {
            is_css_wide_keyword(value) || {
                let sides = split_top_level_whitespace(value);
                (1..=4).contains(&sides.len()) && sides.iter().all(|v| parse_color(v).is_some())
            }
        }
        _ => true,
    }
}

/// Whether a script may set `property` to `value`. An unknown color leaves the old one, as in
/// browsers; the values of other properties are not checked.
pub(crate) fn accepts_value(property: &str, value: &str) -> bool {
    // Paints may also be `none` or an address, as in `url(#gradient)`.
    matches!(property, "fill" | "stroke")
        || supports_declaration_value(&Declaration {
            property: property.to_owned(),
            value: value.to_owned(),
            important: false,
        })
}

fn is_css_wide_keyword(value: &str) -> bool {
    ["inherit", "initial", "unset", "revert", "revert-layer"]
        .iter()
        .any(|kw| value.eq_ignore_ascii_case(kw))
}

fn split_supports_combinator<'a>(input: &'a str, kw: &str) -> Vec<&'a str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    let bytes = input.as_bytes();
    let kw_bytes = kw.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            _ if depth == 0 && bytes[i..].len() >= kw_bytes.len() => {
                let prev_ok = i == 0 || bytes[i - 1].is_ascii_whitespace() || bytes[i - 1] == b')';
                let next_idx = i + kw_bytes.len();
                let next_ok = next_idx < bytes.len()
                    && (bytes[next_idx].is_ascii_whitespace() || bytes[next_idx] == b'(');
                if prev_ok && next_ok && bytes[i..next_idx].eq_ignore_ascii_case(kw_bytes) {
                    parts.push(input[start..i].trim());
                    start = next_idx;
                    i = next_idx;
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }
    parts.push(input[start..].trim());
    parts
}

pub fn parse_stylesheet_with_media(
    css: &str,
    media: &MediaContext,
    limits: &ResourceLimits,
) -> Result<Stylesheet, LumenError> {
    if let Err(v) = check_limit(LimitKind::CssBytes, css.len(), limits.max_css_bytes) {
        return Err(limit_error(v));
    }

    let trimmed = css.trim_start_matches('\u{feff}');
    let cleaned = strip_css_comments(trimmed);
    SheetParser::new(media, limits).parse(&cleaned)
}

/// Parses an inline `style="..."` declaration list while enforcing declaration and size limits.
pub fn parse_inline_declarations(
    css: &str,
    limits: &ResourceLimits,
) -> Result<Vec<Declaration>, LumenError> {
    if let Err(v) = check_limit(LimitKind::CssBytes, css.len(), limits.max_css_bytes) {
        return Err(limit_error(v));
    }

    let trimmed = css.trim_start_matches('\u{feff}');
    let cleaned = strip_css_comments(trimmed);
    let mut unknown_seen = HashSet::new();
    parse_declarations_block(&cleaned, limits, &mut unknown_seen)
}

fn parse_declarations_block(
    block: &str,
    limits: &ResourceLimits,
    unknown_seen: &mut HashSet<String>,
) -> Result<Vec<Declaration>, LumenError> {
    let items = split_top_level_semicolons(block);
    let mut decl_budget = BudgetCounter::new(
        LimitKind::DeclarationsPerRule,
        limits.max_declarations_per_rule,
    );
    let mut declarations = Vec::new();

    for raw_item in items {
        let trimmed = raw_item.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Err(v) = decl_budget.step() {
            return Err(limit_error(v));
        }

        let Some((raw_prop, raw_val)) = split_first_top_level_colon(trimmed) else {
            continue;
        };

        let prop_trimmed = raw_prop.trim();
        let prop = if prop_trimmed.starts_with("--") {
            prop_trimmed.to_owned()
        } else {
            prop_trimmed.to_ascii_lowercase()
        };
        if prop.is_empty() {
            continue;
        }
        if let Err(v) = check_limit(LimitKind::StringBytes, prop.len(), limits.max_string_bytes) {
            return Err(limit_error(v));
        }

        let (val_slice, important) = strip_important(raw_val);
        if val_slice.is_empty() {
            continue;
        }
        if let Err(v) = check_limit(
            LimitKind::StringBytes,
            val_slice.len(),
            limits.max_string_bytes,
        ) {
            return Err(limit_error(v));
        }

        if let Some(expanded) = aliases::expand(&prop, val_slice) {
            declarations.extend(expanded.into_iter().map(|(property, value)| Declaration {
                property,
                value,
                important,
            }));
            continue;
        }

        if !is_known_property(&prop) {
            record_unknown_property(&prop, Some(unknown_seen));
            continue;
        }

        declarations.push(Declaration {
            property: prop,
            value: val_slice.to_string(),
            important,
        });
    }

    Ok(declarations)
}

fn is_active_media_query(prelude: &str, media: &MediaContext) -> bool {
    crate::media::media_query_matches(prelude, media)
}

/// Strips `/* ... */` comments outside quoted strings, inserting a space when needed to keep
/// adjacent identifier/numeric tokens separated.
pub(crate) fn strip_css_comments(input: &str) -> String {
    if !input.contains("/*") {
        return input.to_string();
    }

    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0usize;
    let mut quote: Option<u8> = None;

    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                if let Some(next_ch) = input[i + 1..].chars().next() {
                    out.push('\\');
                    out.push(next_ch);
                    i += 1 + next_ch.len_utf8();
                    continue;
                }
            }
            if b == q {
                quote = None;
            }
            if let Some(ch) = input[i..].chars().next() {
                out.push(ch);
                i += ch.len_utf8();
            } else {
                break;
            }
            continue;
        }

        if b == b'\'' || b == b'"' {
            quote = Some(b);
            out.push(b as char);
            i += 1;
            continue;
        }

        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            let prev_char = out.chars().next_back();
            i += 2;
            while i < bytes.len() {
                if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                    i += 2;
                    break;
                }
                if let Some(ch) = input[i..].chars().next() {
                    i += ch.len_utf8();
                } else {
                    break;
                }
            }
            let next_char = input[i..].chars().next();
            if prev_char.is_some_and(needs_comment_separator)
                && next_char.is_some_and(needs_comment_separator)
            {
                out.push(' ');
            }
            continue;
        }

        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    out
}

const fn needs_comment_separator(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '%' | '#')
}

fn skip_ws_and_semicolons(src: &str, mut pos: usize) -> usize {
    while pos < src.len() {
        let Some(ch) = src[pos..].chars().next() else {
            break;
        };
        if ch.is_ascii_whitespace() || ch == ';' {
            pos += ch.len_utf8();
        } else {
            break;
        }
    }
    pos
}

fn read_at_rule_name(src: &str, start: usize) -> (&str, usize) {
    let mut pos = start;
    while pos < src.len() {
        let Some(ch) = src[pos..].chars().next() else {
            break;
        };
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            pos += ch.len_utf8();
        } else {
            break;
        }
    }
    (&src[start..pos], pos)
}

pub(crate) fn read_until_brace_or_semicolon(
    src: &str,
    start: usize,
) -> (&str, Option<char>, usize) {
    let mut pos = start;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut paren_depth = 0usize;

    while pos < src.len() {
        let Some(ch) = src[pos..].chars().next() else {
            break;
        };
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            pos += ch.len_utf8();
            continue;
        }

        if escaped {
            escaped = false;
            pos += ch.len_utf8();
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '\'' | '"' => quote = Some(ch),
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            '{' | ';' if paren_depth == 0 => {
                return (&src[start..pos], Some(ch), pos + 1);
            }
            _ => {}
        }
        pos += ch.len_utf8();
    }

    (&src[start..pos], None, pos)
}

fn read_until_brace_or_semicolon_or_close(src: &str, start: usize) -> (&str, Option<char>, usize) {
    let mut pos = start;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;

    while pos < src.len() {
        let Some(ch) = src[pos..].chars().next() else {
            break;
        };
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            pos += ch.len_utf8();
            continue;
        }

        if escaped {
            escaped = false;
            pos += ch.len_utf8();
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '\'' | '"' => quote = Some(ch),
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            '{' | ';' | '}' if paren_depth == 0 && bracket_depth == 0 => {
                return (&src[start..pos], Some(ch), pos + 1);
            }
            _ => {}
        }
        pos += ch.len_utf8();
    }

    (&src[start..pos], None, pos)
}

/// Reads inside an already-consumed `{` until the matching `}` or EOF.
fn read_balanced_block(src: &str, start: usize) -> (&str, usize) {
    let mut pos = start;
    let mut depth = 1usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;

    while pos < src.len() {
        let Some(ch) = src[pos..].chars().next() else {
            break;
        };
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            pos += ch.len_utf8();
            continue;
        }

        if escaped {
            escaped = false;
            pos += ch.len_utf8();
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '\'' | '"' => quote = Some(ch),
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return (&src[start..pos], pos + 1);
                }
            }
            _ => {}
        }
        pos += ch.len_utf8();
    }

    (&src[start..pos], pos)
}

pub(crate) fn split_top_level_semicolons(input: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut brace_depth = 0usize;

    for (idx, ch) in input.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }

        match ch {
            '\'' | '"' => quote = Some(ch),
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            '{' => brace_depth += 1,
            '}' => brace_depth = brace_depth.saturating_sub(1),
            ';' if paren_depth == 0 && bracket_depth == 0 && brace_depth == 0 => {
                out.push(&input[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    out.push(&input[start..]);
    out
}

pub(crate) fn split_first_top_level_colon(input: &str) -> Option<(&str, &str)> {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;

    for (idx, ch) in input.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }

        match ch {
            '\'' | '"' => quote = Some(ch),
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            ':' if paren_depth == 0 && bracket_depth == 0 => {
                return Some((&input[..idx], &input[idx + 1..]));
            }
            _ => {}
        }
    }
    None
}

pub(crate) fn strip_important(raw: &str) -> (&str, bool) {
    let trimmed = raw.trim_end();
    if trimmed.len() >= 9 {
        let split_idx = trimmed.len() - 9;
        if trimmed.is_char_boundary(split_idx)
            && trimmed[split_idx..].eq_ignore_ascii_case("important")
        {
            let before = trimmed[..split_idx].trim_end();
            if let Some(without_bang) = before.strip_suffix('!') {
                return (without_bang.trim(), true);
            }
        }
    }
    (trimmed.trim(), false)
}

/// Splits a CSS value string on top-level whitespace, preserving `rgb(...)` function tokens.
pub(crate) fn split_top_level_whitespace(input: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut token_start: Option<usize> = None;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;

    for (idx, ch) in input.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }

        if token_start.is_none() && !ch.is_ascii_whitespace() {
            token_start = Some(idx);
        }

        match ch {
            '\'' | '"' => quote = Some(ch),
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            _ if ch.is_ascii_whitespace() && paren_depth == 0 && bracket_depth == 0 => {
                if let Some(start) = token_start.take() {
                    tokens.push(&input[start..idx]);
                }
            }
            _ => {}
        }
    }

    if let Some(start) = token_start {
        tokens.push(&input[start..]);
    }
    tokens
}

/// Returns `true` if `name` (already lowercase ASCII) is a recognized CSS property in Lumen.
#[must_use]
/// Whether Lumen's style engine knows the CSS property `name` (lowercase).
pub fn is_known_property(name: &str) -> bool {
    (name.starts_with("--") && name.len() > 2)
        || crate::svg_properties::svg_property(name).is_some()
        || matches!(
            name,
            "display"
                | "visibility"
                | "pointer-events"
                | "float"
                | "clear"
                | "box-sizing"
                | "width"
                | "height"
                | "min-width"
                | "min-height"
                | "max-width"
                | "max-height"
                | "margin"
                | "margin-top"
                | "margin-right"
                | "margin-bottom"
                | "margin-left"
                | "padding"
                | "padding-top"
                | "padding-right"
                | "padding-bottom"
                | "padding-left"
                | "border"
                | "border-top"
                | "border-right"
                | "border-bottom"
                | "border-left"
                | "outline"
                | "outline-style"
                | "outline-width"
                | "outline-offset"
                | "outline-color"
                | "border-width"
                | "border-top-width"
                | "border-right-width"
                | "border-bottom-width"
                | "border-left-width"
                | "border-style"
                | "border-top-style"
                | "border-right-style"
                | "border-bottom-style"
                | "border-left-style"
                | "border-color"
                | "border-top-color"
                | "border-right-color"
                | "border-bottom-color"
                | "border-left-color"
                | "border-radius"
                | "border-top-left-radius"
                | "border-top-right-radius"
                | "border-bottom-right-radius"
                | "border-bottom-left-radius"
                | "background"
                | "background-color"
                | "background-image"
                | "background-size"
                | "background-position"
                | "background-repeat"
                | "mask-size"
                | "mask-position"
                | "mask-repeat"
                | "-webkit-mask-size"
                | "-webkit-mask-position"
                | "-webkit-mask-repeat"
                | "mask-image"
                | "-webkit-mask-image"
                | "color"
                | "opacity"
                | "clip"
                | "clip-path"
                | "-webkit-clip-path"
                | "overflow"
                | "vertical-align"
                | "text-overflow"
                | "overflow-x"
                | "overflow-y"
                | "appearance"
                | "object-fit"
                | "aspect-ratio"
                | "container"
                | "container-type"
                | "container-name"
                | "font-size"
                | "line-height"
                | "font-weight"
                | "font-style"
                | "font"
                | "font-family"
                | "content"
                | "text-align"
                | "text-indent"
                | "text-decoration"
                | "text-decoration-line"
                | "text-decoration-color"
                | "text-decoration-thickness"
                | "text-underline-offset"
                | "text-transform"
                | "letter-spacing"
                | "word-spacing"
                | "overflow-wrap"
                | "word-wrap"
                | "list-style"
                | "list-style-image"
                | "list-style-type"
                | "list-style-position"
                | "word-break"
                | "color-scheme"
                | "white-space"
                | "white-space-collapse"
                | "text-wrap-mode"
                | "flex"
                | "flex-direction"
                | "flex-wrap"
                | "justify-content"
                | "align-items"
                | "justify-items"
                | "align-self"
                | "justify-self"
                | "place-items"
                | "place-self"
                | "place-content"
                | "order"
                | "align-content"
                | "grid"
                | "grid-template"
                | "grid-auto-flow"
                | "grid-auto-columns"
                | "grid-auto-rows"
                | "grid-template-areas"
                | "grid-area"
                | "gap"
                | "row-gap"
                | "column-gap"
                | "flex-grow"
                | "flex-shrink"
                | "flex-basis"
                | "position"
                | "top"
                | "right"
                | "bottom"
                | "left"
                | "inset"
                | "z-index"
                | "isolation"
                | "grid-template-columns"
                | "grid-template-rows"
                | "grid-column"
                | "grid-row"
                | "grid-column-start"
                | "grid-column-end"
                | "grid-row-start"
                | "grid-row-end"
                | "border-collapse"
                | "transform"
                | "transition"
                | "transition-property"
                | "transition-duration"
                | "box-shadow"
                | "text-shadow"
                | "animation"
                | "animation-name"
                | "animation-duration"
                | "animation-iteration-count"
                | "animation-direction"
        )
}

/// Parses a finite `f32`, rejecting `NaN` and `Infinity`.
pub(crate) fn parse_f32_finite(input: &str) -> Option<f32> {
    let val = input.trim().parse::<f32>().ok()?;
    if val.is_finite() {
        Some(val)
    } else {
        None
    }
}

/// Returns `true` when CSS math function nesting (`calc`, `min`, `max`, `clamp`) stays within `max_depth`.
#[must_use]
pub(crate) fn check_css_math_depth(input: &str, max_depth: usize) -> bool {
    if !input.bytes().any(|b| b == b'(') {
        return true;
    }
    let lower = input.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut stack: Vec<bool> = Vec::new();
    let mut math_depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'\'' | b'"' => quote = Some(b),
            b'(' => {
                let prefix = lower[..i].trim_end();
                let ident_start = prefix
                    .rfind(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
                    .map_or(0, |p| p + 1);
                let fn_name = &prefix[ident_start..];
                let is_math_fn = matches!(fn_name, "calc" | "min" | "max" | "clamp")
                    || (math_depth > 0 && fn_name.is_empty());
                if is_math_fn {
                    math_depth += 1;
                    if math_depth > max_depth {
                        return false;
                    }
                    stack.push(true);
                } else {
                    stack.push(false);
                }
            }
            b')' if stack.pop() == Some(true) => {
                math_depth = math_depth.saturating_sub(1);
            }
            _ => {}
        }
        i += 1;
    }
    true
}

/// Parses a CSS length, percentage (`px`, `em`, `rem`, `%`, `pt`, `0`, `auto`), or math
/// function (`calc()`, `min()`, `max()`, `clamp()`).
pub(crate) fn parse_length(input: &str, allow_auto: bool) -> Option<CssLength> {
    let lower = input.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if allow_auto && lower == "auto" {
        return Some(CssLength::Auto);
    }
    if is_css_math_expr(&lower) {
        return parse_css_math_length(&lower);
    }
    if let Some(num) = lower.strip_suffix("px") {
        return Some(CssLength::Px(parse_f32_finite(num)?));
    }
    if let Some(num) = lower.strip_suffix("rem") {
        return Some(CssLength::Rem(parse_f32_finite(num)?));
    }
    if let Some(num) = lower.strip_suffix("em") {
        return Some(CssLength::Em(parse_f32_finite(num)?));
    }
    if let Some(num) = lower.strip_suffix("pt") {
        return Some(CssLength::Px(parse_f32_finite(num)? * (96.0 / 72.0)));
    }
    if let Some(num) = lower.strip_suffix('%') {
        return Some(CssLength::Percent(parse_f32_finite(num)?));
    }
    let val = parse_f32_finite(&lower)?;
    if val == 0.0 {
        Some(CssLength::Px(0.0))
    } else {
        None
    }
}

fn is_css_math_expr(lower: &str) -> bool {
    ["calc", "min", "max", "clamp"].iter().any(|kw| {
        lower
            .strip_prefix(kw)
            .is_some_and(|rest| rest.trim_start().starts_with('('))
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum MathUnitKind {
    Number(f32),
    Percent(f32),
    /// A length, and the percentage added to it.
    Length {
        px: f32,
        em: f32,
        rem: f32,
        percent: f32,
    },
}

impl MathUnitKind {
    fn from_unit(val: f32, unit: &str) -> Option<Self> {
        if !val.is_finite() {
            return None;
        }
        match unit {
            "" => Some(Self::Number(val)),
            "%" => Some(Self::Percent(val)),
            "px" => Some(Self::Length {
                px: val,
                em: 0.0,
                rem: 0.0,
                percent: 0.0,
            }),
            "em" => Some(Self::Length {
                px: 0.0,
                em: val,
                rem: 0.0,
                percent: 0.0,
            }),
            "rem" => Some(Self::Length {
                px: 0.0,
                em: 0.0,
                rem: val,
                percent: 0.0,
            }),
            "pt" => Some(Self::Length {
                px: val * (96.0 / 72.0),
                em: 0.0,
                rem: 0.0,
                percent: 0.0,
            }),
            _ => None,
        }
    }

    fn is_finite(self) -> bool {
        match self {
            Self::Number(v) | Self::Percent(v) => v.is_finite(),
            Self::Length {
                px,
                em,
                rem,
                percent,
            } => [px, em, rem, percent].iter().all(|v| v.is_finite()),
        }
    }

    fn negate(self) -> Self {
        match self {
            Self::Number(v) => Self::Number(-v),
            Self::Percent(p) => Self::Percent(-p),
            Self::Length {
                px,
                em,
                rem,
                percent,
            } => Self::Length {
                px: -px,
                em: -em,
                rem: -rem,
                percent: -percent,
            },
        }
    }

    fn add(self, rhs: Self, sign: f32) -> Option<Self> {
        // A percentage and a length add up to a length that depends on its container.
        let mixed = |value: Self| match value {
            Self::Percent(percent) => Self::Length {
                px: 0.0,
                em: 0.0,
                rem: 0.0,
                percent,
            },
            other => other,
        };
        let (lhs, rhs) = match (self, rhs) {
            (Self::Percent(_), Self::Length { .. }) | (Self::Length { .. }, Self::Percent(_)) => {
                (mixed(self), mixed(rhs))
            }
            same => same,
        };
        let out = match (lhs, rhs) {
            (Self::Number(a), Self::Number(b)) => Self::Number(a + sign * b),
            (Self::Percent(a), Self::Percent(b)) => Self::Percent(a + sign * b),
            (
                Self::Length {
                    px: p1,
                    em: e1,
                    rem: r1,
                    percent: c1,
                },
                Self::Length {
                    px: p2,
                    em: e2,
                    rem: r2,
                    percent: c2,
                },
            ) => Self::Length {
                px: p1 + sign * p2,
                em: e1 + sign * e2,
                rem: r1 + sign * r2,
                percent: c1 + sign * c2,
            },
            _ => return None,
        };
        if out.is_finite() {
            Some(out)
        } else {
            None
        }
    }

    fn mul(self, rhs: Self) -> Option<Self> {
        let (k, target) = match (self, rhs) {
            (Self::Number(a), b) => (a, b),
            (a, Self::Number(b)) => (b, a),
            _ => return None,
        };
        let out = match target {
            Self::Number(v) => Self::Number(v * k),
            Self::Percent(p) => Self::Percent(p * k),
            Self::Length {
                px,
                em,
                rem,
                percent,
            } => Self::Length {
                px: px * k,
                em: em * k,
                rem: rem * k,
                percent: percent * k,
            },
        };
        if out.is_finite() {
            Some(out)
        } else {
            None
        }
    }

    fn div(self, rhs: Self) -> Option<Self> {
        let Self::Number(d) = rhs else {
            return None;
        };
        if d == 0.0 || !d.is_finite() {
            return None;
        }
        let out = match self {
            Self::Number(v) => Self::Number(v / d),
            Self::Percent(p) => Self::Percent(p / d),
            Self::Length {
                px,
                em,
                rem,
                percent,
            } => Self::Length {
                px: px / d,
                em: em / d,
                rem: rem / d,
                percent: percent / d,
            },
        };
        if out.is_finite() {
            Some(out)
        } else {
            None
        }
    }

    /// How `self` compares with `other` for every size a percentage, an em or a rem may
    /// refer to, when that is known now: their difference must be zero or have one sign.
    fn cmp_key(self, other: Self) -> Option<std::cmp::Ordering> {
        let diff = self.add(other, -1.0)?;
        let terms = match diff {
            Self::Number(n) => [n, 0.0, 0.0, 0.0],
            Self::Percent(p) => [p, 0.0, 0.0, 0.0],
            Self::Length {
                px,
                em,
                rem,
                percent,
            } => [px, em, rem, percent],
        };
        if terms.iter().all(|t| *t >= 0.0) {
            Some(if terms.iter().all(|t| *t == 0.0) {
                std::cmp::Ordering::Equal
            } else {
                std::cmp::Ordering::Greater
            })
        } else if terms.iter().all(|t| *t <= 0.0) {
            Some(std::cmp::Ordering::Less)
        } else {
            None
        }
    }

    /// The pixels, ems, rems and percent of a length (or of zero).
    fn terms(self) -> Option<crate::bounded::Terms> {
        match self {
            Self::Number(0.0) => Some([0.0; 4]),
            Self::Number(_) => None,
            Self::Percent(p) => Some([0.0, 0.0, 0.0, p]),
            Self::Length {
                px,
                em,
                rem,
                percent,
            } => Some([px, em, rem, percent]),
        }
    }

    fn into_css_length(self) -> Option<CssLength> {
        if !self.is_finite() {
            return None;
        }
        match self {
            Self::Percent(p) => Some(CssLength::Percent(p)),
            Self::Number(0.0) => Some(CssLength::Px(0.0)),
            Self::Number(_) => None,
            Self::Length {
                px,
                em,
                rem,
                percent,
            } => {
                if percent != 0.0 {
                    Some(CssLength::Calc {
                        px,
                        em,
                        rem,
                        percent,
                    })
                } else if em == 0.0 && rem == 0.0 {
                    Some(CssLength::Px(px))
                } else if px == 0.0 && rem == 0.0 {
                    Some(CssLength::Em(em))
                } else if px == 0.0 && em == 0.0 {
                    Some(CssLength::Rem(rem))
                } else {
                    Some(CssLength::Calc {
                        px,
                        em,
                        rem,
                        percent,
                    })
                }
            }
        }
    }
}

struct MathParser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> MathParser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn consume_char(&mut self, expected: u8) -> bool {
        self.skip_ws();
        if self.peek() == Some(expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn parse_func_call(&mut self, depth: usize) -> Option<MathUnitKind> {
        if depth > 64 {
            return None;
        }
        self.skip_ws();
        let name_start = self.pos;
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_alphabetic() {
            self.pos += 1;
        }
        let name = &self.src[name_start..self.pos];
        if !self.consume_char(b'(') {
            return None;
        }

        match name {
            "calc" => {
                let val = self.parse_sum(depth + 1)?;
                if !self.consume_char(b')') {
                    return None;
                }
                Some(val)
            }
            "min" | "max" => {
                let args = self.parse_comma_args(depth + 1)?;
                let is_min = name == "min";
                let mut best = *args.first()?;
                for &arg in &args[1..] {
                    let ord = arg.cmp_key(best)?;
                    let take = if is_min {
                        ord == std::cmp::Ordering::Less
                    } else {
                        ord == std::cmp::Ordering::Greater
                    };
                    if take {
                        best = arg;
                    }
                }
                Some(best)
            }
            "clamp" => {
                let args = self.parse_comma_args(depth + 1)?;
                if args.len() != 3 {
                    return None;
                }
                let low = args[0];
                let val = args[1];
                let high = args[2];
                let clamped_high = if val.cmp_key(high)? == std::cmp::Ordering::Greater {
                    high
                } else {
                    val
                };
                if clamped_high.cmp_key(low)? == std::cmp::Ordering::Less {
                    Some(low)
                } else {
                    Some(clamped_high)
                }
            }
            _ => None,
        }
    }

    fn parse_comma_args(&mut self, depth: usize) -> Option<Vec<MathUnitKind>> {
        if depth > 64 {
            return None;
        }
        let mut args = Vec::new();
        loop {
            if args.len() >= 64 {
                return None;
            }
            args.push(self.parse_sum(depth)?);
            self.skip_ws();
            if self.peek() == Some(b',') {
                self.pos += 1;
                continue;
            }
            if self.peek() == Some(b')') {
                self.pos += 1;
                break;
            }
            return None;
        }
        Some(args)
    }

    fn parse_sum(&mut self, depth: usize) -> Option<MathUnitKind> {
        if depth > 64 {
            return None;
        }
        let mut acc = self.parse_product(depth)?;
        loop {
            self.skip_ws();
            let op = match self.peek() {
                Some(b'+') => 1.0_f32,
                Some(b'-') => -1.0_f32,
                _ => break,
            };
            self.pos += 1;
            let rhs = self.parse_product(depth)?;
            acc = acc.add(rhs, op)?;
        }
        Some(acc)
    }

    fn parse_product(&mut self, depth: usize) -> Option<MathUnitKind> {
        let mut acc = self.parse_unary(depth)?;
        loop {
            self.skip_ws();
            let Some(op) = self.peek().filter(|b| *b == b'*' || *b == b'/') else {
                break;
            };
            self.pos += 1;
            let rhs = self.parse_unary(depth)?;
            acc = if op == b'*' {
                acc.mul(rhs)?
            } else {
                acc.div(rhs)?
            };
        }
        Some(acc)
    }

    fn parse_unary(&mut self, depth: usize) -> Option<MathUnitKind> {
        self.skip_ws();
        match self.peek() {
            Some(b'+') => {
                self.pos += 1;
                self.parse_unary(depth)
            }
            Some(b'-') => {
                self.pos += 1;
                Some(self.parse_unary(depth)?.negate())
            }
            _ => self.parse_primary(depth),
        }
    }

    fn parse_primary(&mut self, depth: usize) -> Option<MathUnitKind> {
        if depth > 64 {
            return None;
        }
        self.skip_ws();
        match self.peek()? {
            b'(' => {
                self.pos += 1;
                let inner = self.parse_sum(depth + 1)?;
                if !self.consume_char(b')') {
                    return None;
                }
                Some(inner)
            }
            b'a'..=b'z' => self.parse_func_call(depth),
            b'0'..=b'9' | b'.' => self.parse_number_or_dimension(),
            _ => None,
        }
    }

    fn parse_number_or_dimension(&mut self) -> Option<MathUnitKind> {
        let num_start = self.pos;
        let mut saw_digit = false;
        let mut saw_dot = false;
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b'0'..=b'9' => {
                    saw_digit = true;
                    self.pos += 1;
                }
                b'.' if !saw_dot => {
                    saw_dot = true;
                    self.pos += 1;
                }
                _ => break,
            }
        }
        if !saw_digit {
            return None;
        }
        let val = parse_f32_finite(&self.src[num_start..self.pos])?;
        let unit_start = self.pos;
        if self.peek() == Some(b'%') {
            self.pos += 1;
        } else {
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_alphabetic() {
                self.pos += 1;
            }
        }
        MathUnitKind::from_unit(val, &self.src[unit_start..self.pos])
    }
}

fn parse_css_math_length(lower: &str) -> Option<CssLength> {
    let mut parser = MathParser::new(lower);
    if let Some(evaluated) = parser.parse_func_call(0) {
        parser.skip_ws();
        return if parser.pos == lower.len() {
            evaluated.into_css_length()
        } else {
            None
        };
    }
    parse_bounded_length(lower)
}

/// A top-level `min()`, `max()` or `clamp()` whose arguments are lengths that cannot all be
/// compared yet, kept to be resolved against the size its percentages refer to.
fn parse_bounded_length(lower: &str) -> Option<CssLength> {
    use crate::bounded::{BoundedTerms, Bounds};
    let mut parser = MathParser::new(lower);
    parser.skip_ws();
    let name_start = parser.pos;
    while parser.peek().is_some_and(|b| b.is_ascii_alphabetic()) {
        parser.pos += 1;
    }
    let name = &lower[name_start..parser.pos];
    if !matches!(name, "min" | "max" | "clamp") || !parser.consume_char(b'(') {
        return None;
    }
    let args = parser.parse_comma_args(1)?;
    parser.skip_ws();
    if parser.pos != lower.len() {
        return None;
    }
    // Arguments that can be compared now are folded together; at most two groups remain.
    let fold =
        |args: &[MathUnitKind], keep_less: bool| -> Option<(MathUnitKind, Option<MathUnitKind>)> {
            let wanted = if keep_less {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            };
            let (&first, rest) = args.split_first()?;
            let (mut value, mut other): (MathUnitKind, Option<MathUnitKind>) = (first, None);
            for &arg in rest {
                match value.cmp_key(arg) {
                    Some(order) => {
                        if order != wanted && order != std::cmp::Ordering::Equal {
                            value = arg;
                        }
                    }
                    None => match other {
                        None => other = Some(arg),
                        Some(current) => match current.cmp_key(arg)? {
                            order if order != wanted && order != std::cmp::Ordering::Equal => {
                                other = Some(arg);
                            }
                            _ => {}
                        },
                    },
                }
            }
            Some((value, other))
        };
    let bounds = match name {
        "min" => {
            let (value, high) = fold(&args, true)?;
            Bounds {
                low: None,
                value: value.terms()?,
                high: match high {
                    Some(h) => Some(h.terms()?),
                    None => None,
                },
            }
        }
        "max" => {
            let (value, low) = fold(&args, false)?;
            Bounds {
                low: match low {
                    Some(l) => Some(l.terms()?),
                    None => None,
                },
                value: value.terms()?,
                high: None,
            }
        }
        _ => {
            let [low, value, high] = args.as_slice() else {
                return None;
            };
            Bounds {
                low: Some(low.terms()?),
                value: value.terms()?,
                high: Some(high.terms()?),
            }
        }
    };
    BoundedTerms::intern(bounds).map(CssLength::Bounded)
}

/// Evaluates a math function (`calc()`, `min()`, `max()`, `clamp()`) whose result is a
/// plain number or a percentage, as used by color components. Returns the value and
/// whether it is a percentage.
pub(crate) fn parse_css_math_scalar(lower: &str) -> Option<(f32, bool)> {
    let mut parser = MathParser::new(lower);
    let evaluated = parser.parse_func_call(0)?;
    parser.skip_ws();
    if parser.pos != lower.len() {
        return None;
    }
    match evaluated {
        MathUnitKind::Number(n) if n.is_finite() => Some((n, false)),
        MathUnitKind::Percent(p) if p.is_finite() => Some((p, true)),
        _ => None,
    }
}

/// Parses a standalone CSS color string (any CSS Color 4 or 5 notation), as
/// rendered in the light color scheme with a black `currentcolor`.
#[must_use]
pub fn parse_css_color(input: &str) -> Option<ColorRgba> {
    parse_color(input).map(|c| c.resolve(ColorRgba::BLACK, false))
}

fn extract_gradient_inner<'a>(input: &'a str, fn_name: &str) -> Option<&'a str> {
    let trimmed = input.trim();
    let head = trimmed.get(..fn_name.len())?;
    if !head.eq_ignore_ascii_case(fn_name) {
        return None;
    }
    let after_name = trimmed[fn_name.len()..].trim_start();
    if !after_name.starts_with('(') {
        return None;
    }
    let close_idx = find_matching_paren(after_name, 0)?;
    if close_idx != after_name.len() - 1 {
        return None;
    }
    Some(&after_name[1..close_idx])
}

fn parse_gradient_stops(raw_stops: &[&str], context: ColorContext) -> Option<Vec<GradientStop>> {
    if !(2..=32).contains(&raw_stops.len()) {
        return None;
    }

    let mut colors = Vec::with_capacity(raw_stops.len());
    let mut positions: Vec<Option<f32>> = Vec::with_capacity(raw_stops.len());

    for stop_raw in raw_stops {
        let tokens = split_top_level_whitespace(stop_raw.trim());
        if tokens.is_empty() || tokens.len() > 2 {
            return None;
        }
        let color = context.resolve(parse_color(tokens[0])?);
        let pos = if tokens.len() == 2 {
            Some(parse_gradient_stop_position(tokens[1])?)
        } else {
            None
        };
        colors.push(color);
        positions.push(pos);
    }

    if positions[0].is_none() {
        positions[0] = Some(0.0);
    }
    let last_idx = positions.len() - 1;
    if positions[last_idx].is_none() {
        positions[last_idx] = Some(1.0);
    }

    let mut max_seen = 0.0_f32;
    for pos in positions.iter_mut().flatten() {
        if *pos < max_seen {
            *pos = max_seen;
        } else {
            max_seen = *pos;
        }
    }

    let mut idx = 0usize;
    while idx < positions.len() {
        if let Some(start_pos) = positions[idx] {
            let mut next = idx + 1;
            while next < positions.len() && positions[next].is_none() {
                next += 1;
            }
            if next > idx + 1 && next < positions.len() {
                let end_pos = positions[next].unwrap_or(1.0);
                let span = (next - idx) as f32;
                for (offset, slot) in positions[(idx + 1)..next].iter_mut().enumerate() {
                    let t = (offset + 1) as f32 / span;
                    *slot = Some(start_pos + (end_pos - start_pos) * t);
                }
            }
            idx = next;
        } else {
            idx += 1;
        }
    }

    Some(
        colors
            .into_iter()
            .zip(positions)
            .map(|(color, pos)| GradientStop {
                color,
                position: pos.unwrap_or(1.0).clamp(0.0, 1.0),
            })
            .collect(),
    )
}

fn is_gradient_length_or_pct(tok: &str, non_negative: bool) -> bool {
    let lower = tok.trim().to_ascii_lowercase();
    if let Some(num) = lower.strip_suffix('%') {
        return parse_f32_finite(num).is_some_and(|v| !non_negative || v >= 0.0);
    }
    let Some(len) = parse_length(&lower, false) else {
        return false;
    };
    match len {
        CssLength::Auto => false,
        CssLength::Px(v) | CssLength::Em(v) | CssLength::Rem(v) | CssLength::Percent(v) => {
            !non_negative || v >= 0.0
        }
        CssLength::Calc { .. } | CssLength::Bounded(_) => true,
    }
}

fn is_radial_gradient_prelude(raw: &str) -> bool {
    let tokens = split_top_level_whitespace(raw.trim());
    if tokens.is_empty() {
        return false;
    }

    let at_pos = tokens.iter().position(|tok| tok.eq_ignore_ascii_case("at"));
    let (before_at, after_at) = match at_pos {
        Some(idx) => (&tokens[..idx], Some(&tokens[idx + 1..])),
        None => (&tokens[..], None),
    };

    if let Some(pos_tokens) = after_at {
        if pos_tokens.is_empty() || pos_tokens.len() > 4 {
            return false;
        }
        for tok in pos_tokens {
            let lower = tok.to_ascii_lowercase();
            if !matches!(
                lower.as_str(),
                "left" | "right" | "top" | "bottom" | "center"
            ) && !is_gradient_length_or_pct(&lower, false)
            {
                return false;
            }
        }
    }

    let mut has_shape = false;
    let mut is_circle = false;
    let mut has_extent = false;
    let mut size_lengths = 0usize;

    for tok in before_at {
        let lower = tok.to_ascii_lowercase();
        match lower.as_str() {
            "circle" => {
                if has_shape {
                    return false;
                }
                has_shape = true;
                is_circle = true;
            }
            "ellipse" => {
                if has_shape {
                    return false;
                }
                has_shape = true;
            }
            "closest-side" | "closest-corner" | "farthest-side" | "farthest-corner" => {
                if has_extent || size_lengths > 0 {
                    return false;
                }
                has_extent = true;
            }
            _ if is_gradient_length_or_pct(&lower, true) => {
                if has_extent {
                    return false;
                }
                size_lengths += 1;
            }
            _ => return false,
        }
    }

    size_lengths <= 2 && (!is_circle || size_lengths <= 1)
}

/// Parses a CSS `linear-gradient(...)` value resolving colors against `colors`.
#[must_use]
pub(crate) fn parse_linear_gradient(input: &str, colors: ColorContext) -> Option<LinearGradient> {
    let inner = extract_gradient_inner(input, "linear-gradient")?;
    let parts = split_top_level_commas(inner);
    if parts.len() < 2 {
        return None;
    }

    let (angle_deg, raw_stops) = if let Some(angle) = parse_gradient_direction(parts[0]) {
        (angle, &parts[1..])
    } else {
        (180.0, &parts[..])
    };

    let stops = parse_gradient_stops(raw_stops, colors)?;
    Some(LinearGradient { angle_deg, stops })
}

/// Parses a CSS `radial-gradient(...)` value resolving `currentcolor` to black.
#[must_use]
pub fn parse_radial_gradient(src: &str) -> Option<RadialGradient> {
    parse_radial_gradient_with_color(src, ColorContext::light(ColorRgba::BLACK))
}

/// Parses a CSS `radial-gradient(...)` value resolving colors against `colors`.
#[must_use]
pub(crate) fn parse_radial_gradient_with_color(
    input: &str,
    colors: ColorContext,
) -> Option<RadialGradient> {
    let inner = extract_gradient_inner(input, "radial-gradient")?;
    let parts = split_top_level_commas(inner);
    if parts.len() < 2 {
        return None;
    }

    let raw_stops = if is_radial_gradient_prelude(parts[0]) {
        &parts[1..]
    } else {
        &parts[..]
    };

    let stops = parse_gradient_stops(raw_stops, colors)?;
    Some(RadialGradient { stops })
}

/// Parses a CSS `object-fit` keyword (`fill`, `contain`, `cover`).
#[must_use]
pub(crate) fn parse_object_fit(input: &str) -> Option<ObjectFit> {
    match input.trim().to_ascii_lowercase().as_str() {
        "fill" => Some(ObjectFit::Fill),
        "contain" => Some(ObjectFit::Contain),
        "cover" => Some(ObjectFit::Cover),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum TransformOp {
    Translate(CssLength, CssLength),
    Scale(f32, f32),
}

/// Finds the byte index of the matching `)` for the `(` at `open_idx`, ignoring quoted strings.
pub(crate) fn find_matching_paren(s: &str, open_idx: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut escaped = false;

    for (idx, &b) in bytes.iter().enumerate().skip(open_idx) {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == q {
                quote = None;
            }
            continue;
        }
        match b {
            b'\'' | b'"' => quote = Some(b),
            b'(' => depth += 1,
            b')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_translate_length(raw: &str) -> Option<CssLength> {
    let len = parse_length(raw, false)?;
    len.resolve_parts(16.0, 16.0)?;
    Some(len)
}

/// Whether `angle` is a turn of nothing.
fn is_zero_angle(angle: &str) -> bool {
    let lower = angle.trim().to_ascii_lowercase();
    let number = ["deg", "grad", "rad", "turn"]
        .iter()
        .find_map(|unit| lower.strip_suffix(unit))
        .unwrap_or(&lower);
    parse_f32_finite(number) == Some(0.0)
}

/// The operations of a `matrix()` that neither turns nor skews.
fn parse_flat_matrix(args: &[&str]) -> Option<[TransformOp; 2]> {
    let mut numbers = [0.0; 6];
    if args.len() != numbers.len() {
        return None;
    }
    for (number, arg) in numbers.iter_mut().zip(args) {
        *number = parse_f32_finite(arg)?;
    }
    let [a, b, c, d, x, y] = numbers;
    (b == 0.0 && c == 0.0).then_some([
        TransformOp::Translate(CssLength::Px(x), CssLength::Px(y)),
        TransformOp::Scale(a, d),
    ])
}

/// Parses a CSS `transform` value: `none`, or ordered functions that move and scale. Those of
/// depth, which pages add to have a box drawn by the GPU, leave a flat page as it is. A list
/// with a function that turns or skews is refused.
pub(crate) fn parse_transform(input: &str) -> Option<Vec<TransformOp>> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.eq_ignore_ascii_case("none") {
        return Some(Vec::new());
    }

    let bytes = trimmed.as_bytes();
    let mut pos = 0usize;
    let mut ops = Vec::new();

    while pos < bytes.len() {
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }

        let name_start = pos;
        while pos < bytes.len() && bytes[pos].is_ascii_alphanumeric() {
            pos += 1;
        }
        if pos == name_start || bytes.get(pos) != Some(&b'(') {
            return None;
        }
        let fn_name = trimmed[name_start..pos].to_ascii_lowercase();
        let close_idx = find_matching_paren(trimmed, pos)?;
        let inner = &trimmed[pos + 1..close_idx];
        let args = split_top_level_commas(inner);

        let op = match fn_name.as_str() {
            "translate" => match args.as_slice() {
                [tx] => TransformOp::Translate(parse_translate_length(tx)?, CssLength::Px(0.0)),
                [tx, ty] => {
                    TransformOp::Translate(parse_translate_length(tx)?, parse_translate_length(ty)?)
                }
                _ => return None,
            },
            "translate3d" => match args.as_slice() {
                [tx, ty, tz] => {
                    parse_translate_length(tz)?;
                    TransformOp::Translate(parse_translate_length(tx)?, parse_translate_length(ty)?)
                }
                _ => return None,
            },
            "translatez" => match args.as_slice() {
                [tz] => {
                    parse_translate_length(tz)?;
                    TransformOp::Scale(1.0, 1.0)
                }
                _ => return None,
            },
            "perspective" => match args.as_slice() {
                [distance]
                    if distance.trim().eq_ignore_ascii_case("none")
                        || parse_translate_length(distance).is_some() =>
                {
                    TransformOp::Scale(1.0, 1.0)
                }
                _ => return None,
            },
            "rotate" | "rotatex" | "rotatey" | "rotatez" | "skewx" | "skewy" => {
                match args.as_slice() {
                    [angle] if is_zero_angle(angle) => TransformOp::Scale(1.0, 1.0),
                    _ => return None,
                }
            }
            "matrix" => {
                let [movement, scale] = parse_flat_matrix(&args)?;
                ops.push(movement);
                scale
            }
            "scale3d" => match args.as_slice() {
                [sx, sy, sz] => {
                    parse_f32_finite(sz)?;
                    TransformOp::Scale(parse_f32_finite(sx)?, parse_f32_finite(sy)?)
                }
                _ => return None,
            },
            "scalez" => match args.as_slice() {
                [sz] => {
                    parse_f32_finite(sz)?;
                    TransformOp::Scale(1.0, 1.0)
                }
                _ => return None,
            },
            "translatex" => match args.as_slice() {
                [tx] => TransformOp::Translate(parse_translate_length(tx)?, CssLength::Px(0.0)),
                _ => return None,
            },
            "translatey" => match args.as_slice() {
                [ty] => TransformOp::Translate(CssLength::Px(0.0), parse_translate_length(ty)?),
                _ => return None,
            },
            "scale" => match args.as_slice() {
                [sx] => {
                    let s = parse_f32_finite(sx)?;
                    TransformOp::Scale(s, s)
                }
                [sx, sy] => TransformOp::Scale(parse_f32_finite(sx)?, parse_f32_finite(sy)?),
                _ => return None,
            },
            "scalex" => match args.as_slice() {
                [sx] => TransformOp::Scale(parse_f32_finite(sx)?, 1.0),
                _ => return None,
            },
            "scaley" => match args.as_slice() {
                [sy] => TransformOp::Scale(1.0, parse_f32_finite(sy)?),
                _ => return None,
            },
            _ => return None,
        };
        ops.push(op);
        pos = close_idx + 1;
    }

    if ops.is_empty() {
        None
    } else {
        Some(ops)
    }
}

/// Parses a CSS time literal (`ms` or `s`) into non-negative whole milliseconds.
pub(crate) fn parse_duration_ms(input: &str) -> Option<u64> {
    let lower = input.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    let ms = if let Some(num) = lower.strip_suffix("ms") {
        let val = num.parse::<f64>().ok()?;
        if !val.is_finite() || val < 0.0 {
            return None;
        }
        val
    } else {
        let num = lower.strip_suffix('s')?;
        let val = num.parse::<f64>().ok()?;
        if !val.is_finite() || val < 0.0 {
            return None;
        }
        val * 1000.0
    };
    if !ms.is_finite() || ms < 0.0 {
        return None;
    }
    Some(ms.round() as u64)
}

fn is_transition_easing_token(tok: &str) -> bool {
    let lower = tok.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "linear" | "ease" | "ease-in" | "ease-out" | "ease-in-out" | "step-start" | "step-end"
    ) || (lower.starts_with("cubic-bezier(") && lower.ends_with(')'))
        || (lower.starts_with("steps(") && lower.ends_with(')'))
}

fn parse_transition_property_ident(tok: &str) -> Option<String> {
    let trimmed = tok.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("--") {
        if !rest.is_empty()
            && rest
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Some(trimmed.to_string());
        }
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "none" | "initial" | "inherit" | "unset" | "default"
    ) {
        return None;
    }
    let bytes = lower.as_bytes();
    let valid_start = match bytes.first().copied()? {
        b'a'..=b'z' | b'_' => true,
        b'-' => bytes
            .get(1)
            .is_some_and(|b| matches!(b, b'a'..=b'z' | b'_')),
        _ => false,
    };
    if !valid_start {
        return None;
    }
    if !bytes
        .iter()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_'))
    {
        return None;
    }
    Some(lower)
}

/// Parses a CSS `transition` shorthand value into ordered [`CssTransitionSpec`] entries.
pub(crate) fn parse_transition_shorthand(input: &str) -> Option<Vec<CssTransitionSpec>> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.eq_ignore_ascii_case("none") {
        return Some(Vec::new());
    }

    let items = split_top_level_commas(trimmed);
    let mut specs = Vec::with_capacity(items.len());
    for raw_item in items {
        let item = raw_item.trim();
        if item.is_empty() {
            return None;
        }
        let tokens = split_top_level_whitespace(item);
        if tokens.is_empty() {
            return None;
        }

        let mut property: Option<String> = None;
        let mut duration_ms: Option<u64> = None;
        let mut delay_seen = false;
        let mut timing_seen = false;

        for tok in tokens {
            if let Some(ms) = parse_duration_ms(tok) {
                if duration_ms.is_none() {
                    duration_ms = Some(ms);
                } else if !delay_seen {
                    delay_seen = true;
                } else {
                    return None;
                }
            } else if is_transition_easing_token(tok) {
                if timing_seen {
                    return None;
                }
                timing_seen = true;
            } else {
                let ident = parse_transition_property_ident(tok)?;
                if property.is_some() {
                    return None;
                }
                property = Some(ident);
            }
        }

        specs.push(CssTransitionSpec {
            property: property.unwrap_or_else(|| "all".to_string()),
            duration_ms: duration_ms.unwrap_or(0),
        });
    }

    Some(specs)
}

/// Parses `transition-property` (`none` -> `Some(None)`, property list -> `Some(Some(vec))`).
pub(crate) fn parse_transition_property_list(input: &str) -> Option<Option<Vec<String>>> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.eq_ignore_ascii_case("none") {
        return Some(None);
    }

    let items = split_top_level_commas(trimmed);
    let mut props = Vec::with_capacity(items.len());
    for raw_item in items {
        let ident = parse_transition_property_ident(raw_item)?;
        props.push(ident);
    }
    Some(Some(props))
}

/// Parses `transition-duration` comma-separated time values into millisecond durations.
pub(crate) fn parse_transition_duration_list(input: &str) -> Option<Vec<u64>> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let items = split_top_level_commas(trimmed);
    let mut durations = Vec::with_capacity(items.len());
    for raw_item in items {
        durations.push(parse_duration_ms(raw_item)?);
    }
    Some(durations)
}

/// Parsed `box-shadow` value before resolving font-relative units and `currentcolor`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ParsedBoxShadow {
    pub offset_x: CssLength,
    pub offset_y: CssLength,
    pub blur_radius: Option<CssLength>,
    pub spread_radius: Option<CssLength>,
    pub color: Option<ColorValue>,
    pub inset: bool,
}

/// Parsed `text-shadow` value before resolving font-relative units and `currentcolor`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ParsedTextShadow {
    pub offset_x: CssLength,
    pub offset_y: CssLength,
    pub blur_radius: Option<CssLength>,
    pub color: Option<ColorValue>,
}

fn parse_font_face_rule(
    block: &str,
    limits: &ResourceLimits,
    font_face_budget: &mut BudgetCounter,
) -> Result<Option<FontFaceRule>, LumenError> {
    if let Err(v) = font_face_budget.step() {
        return Err(limit_error(v));
    }

    let items = split_top_level_semicolons(block);
    let mut decl_budget = BudgetCounter::new(
        LimitKind::DeclarationsPerRule,
        limits.max_declarations_per_rule,
    );
    let mut font_family: Option<String> = None;
    let mut src_url: Option<String> = None;
    let mut weights = (400, 400);
    let mut italic = false;
    let mut unicode_ranges = Vec::new();

    for raw_item in items {
        let trimmed = raw_item.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Err(v) = decl_budget.step() {
            return Err(limit_error(v));
        }
        let Some((raw_prop, raw_val)) = split_first_top_level_colon(trimmed) else {
            continue;
        };
        let prop = raw_prop.trim().to_ascii_lowercase();
        let (val_slice, _) = strip_important(raw_val);
        if val_slice.is_empty() {
            continue;
        }
        if let Err(v) = check_limit(
            LimitKind::StringBytes,
            val_slice.len(),
            limits.max_string_bytes,
        ) {
            return Err(limit_error(v));
        }
        match prop.as_str() {
            "font-family" => {
                let family = strip_css_quotes(val_slice.trim()).trim().to_string();
                if !family.is_empty() {
                    font_family = Some(family);
                }
            }
            "src" => {
                if let Some(url) = select_font_face_src(val_slice) {
                    // A `data:` URL holds the font itself: the length of the value, checked
                    // above, bounds it.
                    let embedded = url
                        .get(..5)
                        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"));
                    if !embedded {
                        check_limit(LimitKind::UrlBytes, url.len(), limits.max_url_bytes)
                            .map_err(limit_error)?;
                    }
                    src_url = Some(url);
                }
            }
            "font-weight" => weights = parse_face_weights(val_slice).unwrap_or(weights),
            "font-style" => {
                let lower = val_slice.trim().to_ascii_lowercase();
                italic = crate::cascade::parse_font_style(&lower).unwrap_or(false);
            }
            // One invalid range makes the descriptor invalid, so it is left out.
            "unicode-range" => {
                unicode_ranges = split_top_level_commas(val_slice)
                    .into_iter()
                    .map(parse_unicode_range)
                    .collect::<Option<Vec<_>>>()
                    .unwrap_or_default();
            }
            _ => {}
        }
    }

    Ok(match (font_family, src_url) {
        (Some(ff), Some(url)) => Some(FontFaceRule {
            font_family: ff,
            src_url: url,
            weights,
            italic,
            unicode_ranges,
        }),
        _ => None,
    })
}

/// The `font-weight` descriptor: one weight, or the two ends of a variable font's range.
fn parse_face_weights(value: &str) -> Option<(u16, u16)> {
    let mut ends =
        value
            .split_ascii_whitespace()
            .map(|word| match word.to_ascii_lowercase().as_str() {
                "normal" | "auto" => Some(400),
                "bold" => Some(700),
                number => number
                    .parse::<f32>()
                    .ok()
                    .filter(|weight| (1.0..=1000.0).contains(weight))
                    .map(|weight| weight.round() as u16),
            });
    let first = ends.next()??;
    let second = match ends.next() {
        Some(end) => end?,
        None => first,
    };
    ends.next()
        .is_none()
        .then_some((first.min(second), first.max(second)))
}

/// One `unicode-range` entry: `U+26`, `U+0-7F` or `U+4??`.
fn parse_unicode_range(value: &str) -> Option<(u32, u32)> {
    const LAST: u32 = 0x10_FFFF;
    let value = value.trim();
    let range = value
        .strip_prefix("U+")
        .or_else(|| value.strip_prefix("u+"))?;
    let hex = |digits: &str| {
        (!digits.is_empty() && digits.len() <= 6)
            .then(|| u32::from_str_radix(digits, 16).ok())
            .flatten()
    };
    let (first, last) = match range.split_once('-') {
        Some((first, last)) => (hex(first)?, hex(last)?),
        None => {
            let digits = range.trim_end_matches('?');
            if digits.len() == range.len() {
                (hex(range)?, hex(range)?)
            } else {
                (
                    hex(&range.replace('?', "0"))?,
                    hex(&range.replace('?', "F"))?,
                )
            }
        }
    };
    (first <= last && first <= LAST).then_some((first, last.min(LAST)))
}

fn strip_css_quotes(raw: &str) -> &str {
    let t = raw.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        &t[1..t.len() - 1]
    } else {
        t
    }
}

/// Picks the `src` entry of an `@font-face` rule to load, as CSS Fonts 4 §4.3 does: the first
/// `url()` whose `format()` (or, without one, file extension) is a font format Lumen decodes
/// (TrueType/OpenType, bare or packed as WOFF/WOFF2). `local()` entries are skipped. When no
/// entry qualifies the first `url()` is returned, so that loading it reports why it failed.
fn select_font_face_src(value: &str) -> Option<String> {
    const SUPPORTED: [&str; 8] = [
        "truetype",
        "opentype",
        "woff",
        "woff2",
        "truetype-variations",
        "opentype-variations",
        "woff-variations",
        "woff2-variations",
    ];
    let mut first = None;
    for entry in split_top_level_commas(value) {
        let Some(url) = extract_first_css_url(entry) else {
            continue;
        };
        let lower = entry.to_ascii_lowercase();
        let supported = match lower.find("format(") {
            Some(start) => {
                let rest = &lower[start + "format(".len()..];
                let inner = rest.split(')').next().unwrap_or("");
                inner
                    .split(',')
                    .map(|f| strip_css_quotes(f.trim()).trim())
                    .any(|f| SUPPORTED.contains(&f))
            }
            None => {
                let path = url
                    .split(['?', '#'])
                    .next()
                    .unwrap_or(&url)
                    .to_ascii_lowercase();
                !(path.ends_with(".eot") || path.ends_with(".svg") || path.contains(".svg#"))
            }
        };
        if supported {
            return Some(url);
        }
        first.get_or_insert(url);
    }
    first
}

pub(crate) fn extract_first_css_url(input: &str) -> Option<String> {
    let lower = input.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0usize;
    while i + 4 <= bytes.len() {
        if &bytes[i..i + 3] == b"url" {
            let after_url = input[i + 3..].trim_start();
            if let Some(rest) = after_url.strip_prefix('(') {
                let open_offset = input.len() - rest.len() - 1;
                if let Some(close_idx) = find_matching_paren(input, open_offset) {
                    let raw = input[open_offset + 1..close_idx].trim();
                    // Escapes stand for the characters they encode, in strings
                    // (`'data:image/svg+xml,\00003csvg'`) and unquoted URLs alike.
                    let url = if !raw.contains('\\') {
                        strip_css_quotes(raw).trim().to_owned()
                    } else if raw.starts_with(['"', '\'']) {
                        crate::css_string::decode_strings(raw)
                            .unwrap_or_else(|| strip_css_quotes(raw).to_owned())
                            .trim()
                            .to_owned()
                    } else {
                        crate::css_string::decode_unquoted(raw)
                    };
                    if !url.is_empty() {
                        return Some(url);
                    }
                }
            }
        }
        i += 1;
    }
    None
}

fn parse_keyframes_rule(
    prelude: &str,
    block: &str,
    limits: &ResourceLimits,
    keyframes_budget: &mut BudgetCounter,
    unknown_seen: &mut HashSet<String>,
) -> Result<Option<KeyframesRule>, LumenError> {
    let Some(name) = parse_keyframes_name(prelude, false) else {
        return Ok(None);
    };
    if let Err(v) = check_limit(LimitKind::StringBytes, name.len(), limits.max_string_bytes) {
        return Err(limit_error(v));
    }
    if let Err(v) = keyframes_budget.step() {
        return Err(limit_error(v));
    }

    let mut stop_budget = BudgetCounter::new(LimitKind::KeyframesStops, limits.max_keyframes_stops);
    let mut stops = Vec::new();
    let mut pos = 0usize;
    let len = block.len();

    while pos < len {
        pos = skip_ws_and_semicolons(block, pos);
        if pos >= len {
            break;
        }
        if block[pos..].starts_with('}') {
            pos += 1;
            continue;
        }

        let (selector_text, sep, after_sel) = read_until_brace_or_semicolon_or_close(block, pos);
        pos = after_sel;

        match sep {
            Some('{') => {
                let (decl_block, after_block) = read_balanced_block(block, pos);
                pos = after_block;

                let Some(offsets) = parse_keyframe_selector_list(selector_text) else {
                    continue;
                };
                for _ in &offsets {
                    if let Err(v) = stop_budget.step() {
                        return Err(limit_error(v));
                    }
                }
                let declarations = parse_declarations_block(decl_block, limits, unknown_seen)?;
                for offset in offsets {
                    stops.push(KeyframeStop {
                        offset,
                        declarations: declarations.clone(),
                    });
                }
            }
            Some(';') | Some('}') => {}
            _ => break,
        }
    }

    stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
    Ok(Some(KeyframesRule { name, stops }))
}

fn parse_keyframes_name(raw: &str, allow_none_keyword: bool) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if (trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2)
        || (trimmed.starts_with('\'') && trimmed.ends_with('\'') && trimmed.len() >= 2)
    {
        let quote = trimmed.as_bytes()[0] as char;
        let inner = &trimmed[1..trimmed.len() - 1];
        if inner.is_empty() || inner.contains(quote) {
            return None;
        }
        return Some(inner.to_string());
    }
    if trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(lower.as_str(), "initial" | "inherit" | "unset" | "default") {
        return None;
    }
    if lower == "none" {
        return if allow_none_keyword {
            Some("none".to_string())
        } else {
            None
        };
    }

    let mut chars = trimmed.chars();
    let first = chars.next()?;
    let valid_start = match first {
        'a'..='z' | 'A'..='Z' | '_' => true,
        c if !c.is_ascii() => true,
        '-' => chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '-' || !c.is_ascii()),
        _ => false,
    };
    if !valid_start {
        return None;
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || !c.is_ascii())
    {
        return None;
    }
    Some(trimmed.to_string())
}

fn parse_keyframe_offset(raw: &str) -> Option<f32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.eq_ignore_ascii_case("from") {
        return Some(0.0);
    }
    if trimmed.eq_ignore_ascii_case("to") {
        return Some(1.0);
    }
    let num_str = trimmed.strip_suffix('%')?;
    if num_str.is_empty() || num_str.chars().any(char::is_whitespace) {
        return None;
    }
    let pct = parse_f32_finite(num_str)?;
    Some((pct / 100.0).clamp(0.0, 1.0))
}

fn parse_keyframe_selector_list(raw: &str) -> Option<Vec<f32>> {
    let mut offsets = Vec::new();
    for part in raw.split(',') {
        offsets.push(parse_keyframe_offset(part)?);
    }
    if offsets.is_empty() {
        None
    } else {
        Some(offsets)
    }
}

fn parse_shadow_length(raw: &str) -> Option<CssLength> {
    let len = parse_length(raw, false)?;
    len.resolve_px(16.0, 16.0)?;
    Some(len)
}

fn is_non_negative_shadow_length(len: CssLength) -> bool {
    match len {
        CssLength::Auto | CssLength::Percent(_) => false,
        CssLength::Px(v) | CssLength::Em(v) | CssLength::Rem(v) => v >= 0.0,
        CssLength::Calc { .. } | CssLength::Bounded(_) => {
            len.resolve_px(16.0, 16.0).is_some_and(|v| v >= 0.0)
        }
    }
}

fn parse_shadow_item(
    item: &str,
    allow_inset: bool,
    max_lengths: usize,
) -> Option<(Vec<CssLength>, Option<ColorValue>, bool)> {
    let trimmed = item.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return None;
    }
    let tokens = split_top_level_whitespace(trimmed);
    if tokens.is_empty() {
        return None;
    }

    let mut lengths = Vec::with_capacity(max_lengths);
    let mut color: Option<ColorValue> = None;
    let mut inset = false;
    let mut seen_lengths = false;
    let mut lengths_done = false;

    for tok in tokens {
        if allow_inset && tok.eq_ignore_ascii_case("inset") {
            if inset {
                return None;
            }
            inset = true;
            if seen_lengths {
                lengths_done = true;
            }
        } else if let Some(c) = parse_color(tok) {
            if color.is_some() {
                return None;
            }
            color = Some(c);
            if seen_lengths {
                lengths_done = true;
            }
        } else {
            let len = parse_shadow_length(tok)?;
            if lengths_done || lengths.len() >= max_lengths {
                return None;
            }
            // The 3rd length (blur_radius) must be non-negative.
            if lengths.len() == 2 && !is_non_negative_shadow_length(len) {
                return None;
            }
            seen_lengths = true;
            lengths.push(len);
        }
    }

    if lengths.len() < 2 {
        return None;
    }
    Some((lengths, color, inset))
}

fn parse_shadow_list<T>(input: &str, parse_one: impl Fn(&str) -> Option<T>) -> Option<Option<T>> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.eq_ignore_ascii_case("none") {
        return Some(None);
    }
    split_top_level_commas(trimmed)
        .into_iter()
        .find_map(parse_one)
        .map(Some)
}

/// Parses a CSS `box-shadow` declaration (`none` -> `Some(None)`, valid shadow -> `Some(Some(_))`).
pub(crate) fn parse_box_shadow(input: &str) -> Option<Option<ParsedBoxShadow>> {
    parse_shadow_list(input, |item| {
        let (lengths, color, inset) = parse_shadow_item(item, true, 4)?;
        Some(ParsedBoxShadow {
            offset_x: lengths[0],
            offset_y: lengths[1],
            blur_radius: lengths.get(2).copied(),
            spread_radius: lengths.get(3).copied(),
            color,
            inset,
        })
    })
}

/// Parses a CSS `text-shadow` declaration (`none` -> `Some(None)`, valid shadow -> `Some(Some(_))`).
pub(crate) fn parse_text_shadow(input: &str) -> Option<Option<ParsedTextShadow>> {
    parse_shadow_list(input, |item| {
        let (lengths, color, _) = parse_shadow_item(item, false, 3)?;
        Some(ParsedTextShadow {
            offset_x: lengths[0],
            offset_y: lengths[1],
            blur_radius: lengths.get(2).copied(),
            color,
        })
    })
}

fn parse_animation_iteration_count_token(tok: &str) -> Option<AnimationIterationCount> {
    let trimmed = tok.trim();
    if trimmed.eq_ignore_ascii_case("infinite") {
        return Some(AnimationIterationCount::Infinite);
    }
    let count = parse_f32_finite(trimmed)?;
    if count < 0.0 {
        return None;
    }
    if (count - 1.0).abs() == 0.0 {
        Some(AnimationIterationCount::One)
    } else {
        Some(AnimationIterationCount::Count(count))
    }
}

fn parse_animation_direction_token(tok: &str) -> Option<AnimationDirection> {
    match tok.trim().to_ascii_lowercase().as_str() {
        "normal" => Some(AnimationDirection::Normal),
        "reverse" => Some(AnimationDirection::Reverse),
        "alternate" => Some(AnimationDirection::Alternate),
        "alternate-reverse" => Some(AnimationDirection::AlternateReverse),
        _ => None,
    }
}

fn is_animation_fill_mode_keyword(tok: &str) -> bool {
    matches!(
        tok.trim().to_ascii_lowercase().as_str(),
        "forwards" | "backwards" | "both"
    )
}

fn is_animation_play_state_keyword(tok: &str) -> bool {
    matches!(
        tok.trim().to_ascii_lowercase().as_str(),
        "running" | "paused"
    )
}

/// Parses a CSS `animation` shorthand value into ordered [`CssAnimationSpec`] entries.
pub(crate) fn parse_animation_shorthand(input: &str) -> Option<Vec<CssAnimationSpec>> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.eq_ignore_ascii_case("none") {
        return Some(Vec::new());
    }

    let items = split_top_level_commas(trimmed);
    let mut specs = Vec::with_capacity(items.len());
    for raw_item in items {
        let item = raw_item.trim();
        if item.is_empty() {
            return None;
        }
        let tokens = split_top_level_whitespace(item);
        if tokens.is_empty() {
            return None;
        }

        let mut name: Option<String> = None;
        let mut duration_ms: Option<u64> = None;
        let mut delay_seen = false;
        let mut timing_seen = false;
        let mut iteration_count: Option<AnimationIterationCount> = None;
        let mut direction: Option<AnimationDirection> = None;
        let mut fill_mode_seen = false;
        let mut play_state_seen = false;

        for tok in tokens {
            if let Some(ms) = parse_duration_ms(tok) {
                if duration_ms.is_none() {
                    duration_ms = Some(ms);
                } else if !delay_seen {
                    delay_seen = true;
                } else {
                    return None;
                }
            } else if is_transition_easing_token(tok) {
                if timing_seen {
                    return None;
                }
                timing_seen = true;
            } else if let Some(cnt) = parse_animation_iteration_count_token(tok) {
                if iteration_count.is_some() {
                    return None;
                }
                iteration_count = Some(cnt);
            } else if let Some(dir) = parse_animation_direction_token(tok) {
                if direction.is_some() {
                    return None;
                }
                direction = Some(dir);
            } else if is_animation_fill_mode_keyword(tok) {
                if fill_mode_seen {
                    return None;
                }
                fill_mode_seen = true;
            } else if is_animation_play_state_keyword(tok) {
                if play_state_seen {
                    return None;
                }
                play_state_seen = true;
            } else if tok.eq_ignore_ascii_case("none") {
                if name.is_none() {
                    name = Some("none".to_string());
                } else if !fill_mode_seen {
                    fill_mode_seen = true;
                } else {
                    return None;
                }
            } else {
                let ident = parse_keyframes_name(tok, false)?;
                if name.is_some() {
                    return None;
                }
                name = Some(ident);
            }
        }

        specs.push(CssAnimationSpec {
            name: name.unwrap_or_else(|| "none".to_string()),
            duration_ms: duration_ms.unwrap_or(0),
            iteration_count: iteration_count.unwrap_or(AnimationIterationCount::One),
            direction: direction.unwrap_or(AnimationDirection::Normal),
        });
    }

    Some(specs)
}

/// Parses `animation-name` comma-separated values (`none` allowed as layer name).
pub(crate) fn parse_animation_name_list(input: &str) -> Option<Vec<String>> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let items = split_top_level_commas(trimmed);
    let mut names = Vec::with_capacity(items.len());
    for raw_item in items {
        names.push(parse_keyframes_name(raw_item, true)?);
    }
    Some(names)
}

/// Parses `animation-duration` comma-separated time values into millisecond durations.
pub(crate) fn parse_animation_duration_list(input: &str) -> Option<Vec<u64>> {
    parse_transition_duration_list(input)
}

/// Parses `animation-iteration-count` comma-separated iteration counts (`infinite` or `>= 0`).
pub(crate) fn parse_animation_iteration_count_list(
    input: &str,
) -> Option<Vec<AnimationIterationCount>> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let items = split_top_level_commas(trimmed);
    let mut counts = Vec::with_capacity(items.len());
    for raw_item in items {
        counts.push(parse_animation_iteration_count_token(raw_item)?);
    }
    Some(counts)
}

/// Parses `animation-direction` comma-separated direction keywords.
pub(crate) fn parse_animation_direction_list(input: &str) -> Option<Vec<AnimationDirection>> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let items = split_top_level_commas(trimmed);
    let mut dirs = Vec::with_capacity(items.len());
    for raw_item in items {
        dirs.push(parse_animation_direction_token(raw_item)?);
    }
    Some(dirs)
}

pub(crate) fn split_top_level_commas(input: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut paren_depth = 0usize;
    for (idx, ch) in input.char_indices() {
        match ch {
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            ',' if paren_depth == 0 => {
                parts.push(&input[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(&input[start..]);
    parts
}

fn parse_gradient_direction(raw: &str) -> Option<f32> {
    let lower = raw.trim().to_ascii_lowercase();
    if let Some(num) = lower.strip_suffix("deg") {
        return parse_f32_finite(num);
    }
    if let Some(num) = lower.strip_suffix("rad") {
        return Some(parse_f32_finite(num)? * (180.0 / std::f32::consts::PI));
    }
    if let Some(num) = lower.strip_suffix("turn") {
        return Some(parse_f32_finite(num)? * 360.0);
    }
    if let Some(num) = lower.strip_suffix("grad") {
        return Some(parse_f32_finite(num)? * 0.9);
    }
    let words: Vec<&str> = lower.split_whitespace().collect();
    if words.first().copied() != Some("to") {
        return None;
    }
    match words.get(1..) {
        Some(["top"]) => Some(0.0),
        Some(["right"]) => Some(90.0),
        Some(["bottom"]) => Some(180.0),
        Some(["left"]) => Some(270.0),
        Some(["top", "right"]) | Some(["right", "top"]) => Some(45.0),
        Some(["bottom", "right"]) | Some(["right", "bottom"]) => Some(135.0),
        Some(["bottom", "left"]) | Some(["left", "bottom"]) => Some(225.0),
        Some(["top", "left"]) | Some(["left", "top"]) => Some(315.0),
        _ => None,
    }
}

fn parse_gradient_stop_position(token: &str) -> Option<f32> {
    let lower = token.trim().to_ascii_lowercase();
    if let Some(num) = lower.strip_suffix('%') {
        let pct = parse_f32_finite(num)?;
        Some((pct / 100.0).clamp(0.0, 1.0))
    } else if let Some(num) = lower.strip_suffix("px") {
        let px = parse_f32_finite(num)?;
        Some((px / 100.0).clamp(0.0, 1.0))
    } else if parse_f32_finite(&lower) == Some(0.0) {
        Some(0.0)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_error::ScopedThreadLogDir;
    use std::fs;

    #[test]
    fn urls_decode_css_escapes() {
        assert_eq!(
            extract_first_css_url(
                r#"url('data:image/svg+xml;utf8,\00003csvg viewBox="0 0 1 1">\00003c/svg>')"#
            )
            .as_deref(),
            Some(r#"data:image/svg+xml;utf8,<svg viewBox="0 0 1 1"></svg>"#)
        );
        assert_eq!(
            extract_first_css_url(r"url(icon\(2\).png)").as_deref(),
            Some("icon(2).png")
        );
        assert_eq!(
            extract_first_css_url(r#"url("a\"b.png")"#).as_deref(),
            Some(r#"a"b.png"#)
        );
        assert_eq!(
            extract_first_css_url("url( 'plain.png' )").as_deref(),
            Some("plain.png")
        );
    }

    #[test]
    fn font_faces_may_embed_fonts_longer_than_a_url() {
        let _log_scope = ScopedThreadLogDir::new_temp("css_embedded_font");
        let limits = ResourceLimits::strict_for_tests();
        let long = "A".repeat(limits.max_url_bytes + 1);
        let embedded = format!(
            "@font-face {{ font-family: Icons; src: url(data:font/woff2;base64,{long}) format('woff2'); }}"
        );
        let sheet = parse_stylesheet(&embedded, &limits).unwrap();
        assert_eq!(sheet.font_faces.len(), 1);

        let remote = format!(
            "@font-face {{ font-family: Icons; src: url(https://example.com/{long}) format('woff2'); }}"
        );
        assert!(parse_stylesheet(&remote, &limits).is_err());
    }

    #[test]
    fn parses_stylesheet_with_comments_media_and_recovery() {
        let _log_scope = ScopedThreadLogDir::new_temp("css_parse_basic");
        let css = r#"
            /* Leading comment */
            body { margin: 10px/*sep*/20px; color: #333; }
            @charset "utf-8";
            @media screen {
                .card { background-color: rgb(255, 128, 0); }
            }
            @media print {
                .card { display: none; }
            }
            @keyframes spin { from { opacity: 0; } to { opacity: 1; } }
            } /* stray closing brace */
            p { color: red !important;
        "#;

        let sheet = parse_stylesheet(css, &ResourceLimits::strict_for_tests()).unwrap();
        assert_eq!(sheet.rules.len(), 3);
        assert_eq!(sheet.keyframes.len(), 1);
        assert_eq!(sheet.keyframes[0].name, "spin");
        assert_eq!(sheet.keyframes[0].stops.len(), 2);
        assert_eq!(sheet.rules[0].declarations[0].property, "margin");
        assert_eq!(sheet.rules[0].declarations[0].value, "10px 20px");
        assert_eq!(sheet.rules[1].declarations[0].property, "background-color");
        assert_eq!(sheet.rules[2].declarations[0].property, "color");
        assert!(sheet.rules[2].declarations[0].important);
    }

    #[test]
    fn handles_malformed_and_abrupt_eof_inputs_without_panicking() {
        let _log_scope = ScopedThreadLogDir::new_temp("css_parse_malformed");
        let limits = ResourceLimits::strict_for_tests();

        let weird_inputs = [
            "",
            "/* unclosed comment",
            "div { color: \"unclosed string",
            "div {{{ color: red; }}}",
            "}}}} div { padding: 4px; }",
            "div { :",
            "{ color: red; }",
            "@media screen { div { color: blue",
            "/* emoji 🚀 */ .café { color: rebeccapurple; }",
        ];

        for input in weird_inputs {
            let _ = parse_stylesheet(input, &limits);
            let _ = parse_inline_declarations(input, &limits);
        }
    }

    #[test]
    fn logs_unknown_css_properties_at_low_tier() {
        let scope = ScopedThreadLogDir::new_temp("css_unknown_prop");
        let limits = ResourceLimits::strict_for_tests();

        let decls =
            parse_inline_declarations("color: navy; bogus-prop: 123px; opacity: 0.5;", &limits)
                .unwrap();
        assert_eq!(decls.len(), 2);
        assert_eq!(decls[0].property, "color");
        assert_eq!(decls[1].property, "opacity");

        let low_log = fs::read_to_string(scope.path().join("low.jsonl")).expect("low.jsonl");
        assert!(low_log.contains("UNKNOWN_CSS_PROPERTY"));
        assert!(low_log.contains("bogus-prop"));
    }

    #[test]
    fn enforces_css_bytes_rules_and_declarations_limits() {
        let scope = ScopedThreadLogDir::new_temp("css_limits");

        let byte_limits = ResourceLimits {
            max_css_bytes: 10,
            ..ResourceLimits::strict_for_tests()
        };
        let err = parse_stylesheet("body { color: red; }", &byte_limits).unwrap_err();
        assert_eq!(err.tier, ErrorTier::Medium);
        assert_eq!(err.subsystem, Subsystem::Css);
        assert_eq!(err.code, "CSS_BYTES");

        let rule_limits = ResourceLimits {
            max_css_rules: 1,
            ..ResourceLimits::strict_for_tests()
        };
        let err =
            parse_stylesheet("a { color: red; } b { color: blue; }", &rule_limits).unwrap_err();
        assert_eq!(err.code, "CSS_RULES");

        let decl_limits = ResourceLimits {
            max_declarations_per_rule: 2,
            ..ResourceLimits::strict_for_tests()
        };
        let err = parse_inline_declarations("color: red; margin: 1px; padding: 2px;", &decl_limits)
            .unwrap_err();
        assert_eq!(err.code, "DECLARATIONS_PER_RULE");

        let medium_log =
            fs::read_to_string(scope.path().join("medium.jsonl")).expect("medium.jsonl");
        assert!(medium_log.contains("CSS_BYTES"));
        assert!(medium_log.contains("CSS_RULES"));
        assert!(medium_log.contains("DECLARATIONS_PER_RULE"));
    }

    #[test]
    fn parses_all_color_formats() {
        assert_eq!(
            parse_color("#f80"),
            Some(ColorValue::Rgba(ColorRgba::rgb(255, 136, 0)))
        );
        assert_eq!(
            parse_color("#f80c"),
            Some(ColorValue::Rgba(ColorRgba::rgba(255, 136, 0, 204)))
        );
        assert_eq!(
            parse_color("#1a2b3c"),
            Some(ColorValue::Rgba(ColorRgba::rgb(0x1a, 0x2b, 0x3c)))
        );
        assert_eq!(
            parse_color("#1a2b3c80"),
            Some(ColorValue::Rgba(ColorRgba::rgba(0x1a, 0x2b, 0x3c, 0x80)))
        );
        assert_eq!(
            parse_color("rgb(10, 20, 30)"),
            Some(ColorValue::Rgba(ColorRgba::rgb(10, 20, 30)))
        );
        assert_eq!(
            parse_color("rgba(255, 0, 0, 0.5)"),
            Some(ColorValue::Rgba(ColorRgba::rgba(255, 0, 0, 128)))
        );
        assert_eq!(
            parse_color("rgba(100%, 0%, 50%, 50%)"),
            Some(ColorValue::Rgba(ColorRgba::rgba(255, 0, 128, 128)))
        );
        assert_eq!(
            parse_color("rgb(10 20 30 / 100%)"),
            Some(ColorValue::Rgba(ColorRgba::rgba(10, 20, 30, 255)))
        );
        assert_eq!(
            parse_color("transparent"),
            Some(ColorValue::Rgba(ColorRgba::TRANSPARENT))
        );
        assert_eq!(
            parse_color("RebeccaPurple"),
            Some(ColorValue::Rgba(ColorRgba::rgb(102, 51, 153)))
        );
        assert_eq!(
            parse_color("aliceblue"),
            Some(ColorValue::Rgba(ColorRgba::rgb(240, 248, 255)))
        );
        assert_eq!(parse_color("#12345"), None);
        assert_eq!(parse_color("rgb(1, 2)"), None);
    }

    #[test]
    fn parses_lengths_and_rejects_non_finite_numbers() {
        assert_eq!(parse_length("16px", false), Some(CssLength::Px(16.0)));
        assert_eq!(parse_length("1.5em", false), Some(CssLength::Em(1.5)));
        assert_eq!(parse_length("2rem", false), Some(CssLength::Rem(2.0)));
        assert_eq!(parse_length("50%", false), Some(CssLength::Percent(50.0)));
        assert_eq!(parse_length("0", false), Some(CssLength::Px(0.0)));
        assert_eq!(parse_length("auto", true), Some(CssLength::Auto));
        assert_eq!(parse_length("auto", false), None);
        assert_eq!(parse_length("10", false), None);
        assert_eq!(parse_length("NaNpx", false), None);
        assert_eq!(parse_length("infpx", false), None);
    }

    #[test]
    fn recognizes_v04_positioning_grid_overflow_and_table_properties_without_warnings() {
        let scope = ScopedThreadLogDir::new_temp("css_v04_known_props");
        let limits = ResourceLimits::strict_for_tests();

        let css = r#"
            .box {
                position: absolute;
                top: -12px;
                right: 10px;
                bottom: auto;
                left: 5%;
                inset: 1px 2px 3px 4px;
                z-index: 42;
                grid-template-columns: repeat(3, 1fr) 100px;
                grid-template-rows: auto 50px;
                grid-column: 1 / span 2;
                grid-row: 1 / 3;
                grid-column-start: 1;
                grid-column-end: span 2;
                grid-row-start: 1;
                grid-row-end: 2;
                overflow-x: scroll;
                overflow-y: auto;
                border-collapse: collapse;
            }
        "#;

        let sheet = parse_stylesheet(css, &limits).expect("parse v0.4 properties");
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.rules[0].declarations.len(), 18);
        assert!(!scope.path().join("low.jsonl").exists());
    }

    #[test]
    fn evaluates_responsive_media_queries_and_custom_property_names() {
        let _scope = ScopedThreadLogDir::new_temp("css_media_queries");
        let limits = ResourceLimits::strict_for_tests();
        let css = r#"
            :root { --AccentColor: #16a34a; --card-w: 120px; }
            .box { width: var(--card-w); background-color: var(--AccentColor); }
            @media (min-width: 700px) { .wide { width: 300px; } }
            @media screen and (max-width: 600px) { .narrow { width: 140px; } }
            @media (orientation: portrait) { .tall { height: 200px; } }
            @media not screen and (max-width: 600px) { .desktop-only { opacity: 0.9; } }
            @media (prefers-color-scheme: dark) { .dark { color: #ffffff; } }
        "#;

        let desktop =
            parse_stylesheet_with_media(css, &MediaContext::new(800, 600), &limits).unwrap();
        assert_eq!(desktop.rules.len(), 4);
        assert_eq!(desktop.rules[0].declarations[0].property, "--AccentColor");

        let mobile_dark = parse_stylesheet_with_media(
            css,
            &MediaContext {
                viewport_width: 480,
                viewport_height: 700,
                dark_mode: true,
            },
            &limits,
        )
        .unwrap();
        assert_eq!(mobile_dark.rules.len(), 5);
    }

    #[test]
    fn recognizes_and_parses_transform_and_transition_properties_without_warnings() {
        let scope = ScopedThreadLogDir::new_temp("css_transform_transition_parse");
        let limits = ResourceLimits::strict_for_tests();
        let css = r#"
            .anim {
                transform: translate(10px, 2em) scale(1.5);
                transition: opacity 120ms, width 0.2s;
            }
            .longhand {
                transition-property: opacity, transform;
                transition-duration: 50ms, 1.5s;
            }
        "#;

        let sheet = parse_stylesheet(css, &limits).expect("parse transform and transition");
        assert_eq!(sheet.rules.len(), 2);
        assert_eq!(sheet.rules[0].declarations.len(), 2);
        assert_eq!(sheet.rules[1].declarations.len(), 2);
        assert!(!scope.path().join("low.jsonl").exists());

        assert_eq!(parse_transform("none"), Some(Vec::new()));
        assert_eq!(
            parse_transform("translateX(12px) scaleY(2)"),
            Some(vec![
                TransformOp::Translate(CssLength::Px(12.0), CssLength::Px(0.0)),
                TransformOp::Scale(1.0, 2.0),
            ])
        );
        assert_eq!(
            parse_transform("translateX(50%)"),
            Some(vec![TransformOp::Translate(
                CssLength::Percent(50.0),
                CssLength::Px(0.0)
            )])
        );
        assert_eq!(parse_transform("rotate(45deg)"), None);
        assert_eq!(parse_transform("scale(NaN)"), None);

        assert_eq!(
            parse_transition_shorthand("opacity 120ms, width 0.2s, all 100ms"),
            Some(vec![
                CssTransitionSpec {
                    property: "opacity".to_string(),
                    duration_ms: 120,
                },
                CssTransitionSpec {
                    property: "width".to_string(),
                    duration_ms: 200,
                },
                CssTransitionSpec {
                    property: "all".to_string(),
                    duration_ms: 100,
                },
            ])
        );
        assert_eq!(parse_transition_shorthand("none"), Some(Vec::new()));
        assert_eq!(parse_transition_shorthand("opacity -10ms"), None);
        assert_eq!(parse_duration_ms("100 ms"), None);
    }

    #[test]
    fn a_rule_over_a_per_rule_limit_is_dropped_and_the_sheet_still_applies() {
        let limits = ResourceLimits {
            max_selectors_per_rule: 2,
            max_declarations_per_rule: 2,
            ..ResourceLimits::strict_for_tests()
        };
        let css = "
            a, b, c { color: red; }
            p { color: blue; margin: 0; padding: 0; }
            @media (min-width: 1px) { i, u, s { color: green; } }
            em, strong { color: black; }
        ";
        let sheet = parse_stylesheet(css, &limits).expect("sheet keeps its valid rules");
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.rules[0].selectors.len(), 2);
        let codes: Vec<&str> = sheet.dropped_rules.iter().map(|e| e.code).collect();
        assert_eq!(
            codes,
            [
                "SELECTORS_PER_RULE",
                "DECLARATIONS_PER_RULE",
                "SELECTORS_PER_RULE"
            ]
        );
        assert!(sheet
            .dropped_rules
            .iter()
            .all(|e| e.subsystem == Subsystem::Css && e.tier == ErrorTier::Medium));

        let too_many_rules = ResourceLimits {
            max_css_rules: 1,
            ..ResourceLimits::strict_for_tests()
        };
        let err = parse_stylesheet("p { color: red; } i { color: blue; }", &too_many_rules)
            .expect_err("the whole-sheet rule budget still stops parsing");
        assert_eq!(err.code, "CSS_RULES");
    }

    #[test]
    fn parses_keyframes_webkit_and_enforces_keyframes_limits() {
        let scope = ScopedThreadLogDir::new_temp("css_keyframes_limits");
        let limits = ResourceLimits {
            max_keyframes_rules: 2,
            max_keyframes_stops: 3,
            ..ResourceLimits::strict_for_tests()
        };

        let css = r#"
            @keyframes fadePulse {
                to { opacity: 1; }
                0%, 50% { opacity: 0.25; }
            }
            @-webkit-keyframes slideIn {
                from { transform: translateX(-20px); }
                to { transform: translateX(0px); }
            }
        "#;
        let sheet = parse_stylesheet(css, &limits).expect("parse valid keyframes");
        assert_eq!(sheet.keyframes.len(), 2);

        assert_eq!(sheet.keyframes[0].name, "fadePulse");
        assert_eq!(sheet.keyframes[0].stops.len(), 3);
        assert!((sheet.keyframes[0].stops[0].offset - 0.0).abs() < 1e-6);
        assert!((sheet.keyframes[0].stops[1].offset - 0.5).abs() < 1e-6);
        assert!((sheet.keyframes[0].stops[2].offset - 1.0).abs() < 1e-6);
        assert_eq!(sheet.keyframes[0].stops[0].declarations[0].value, "0.25");

        assert_eq!(sheet.keyframes[1].name, "slideIn");
        assert_eq!(sheet.keyframes[1].stops.len(), 2);
        assert!(!scope.path().join("low.jsonl").exists());

        // Exceed max_keyframes_rules (2)
        let too_many_rules = "
            @keyframes a { from { opacity: 0; } }
            @keyframes b { from { opacity: 0; } }
            @keyframes c { from { opacity: 0; } }
        ";
        let sheet_rules = parse_stylesheet(too_many_rules, &limits).unwrap();
        assert_eq!(sheet_rules.keyframes.len(), 2);
        assert_eq!(sheet_rules.dropped_rules.len(), 1);
        let err_rules = &sheet_rules.dropped_rules[0];
        assert_eq!(err_rules.tier, ErrorTier::Medium);
        assert_eq!(err_rules.subsystem, Subsystem::Css);
        assert_eq!(err_rules.code, "KEYFRAMES_RULES");

        // Exceed max_keyframes_stops (3) via comma-separated selector list: only that
        // `@keyframes` rule is dropped, and the rest of the sheet still applies.
        let too_many_stops = "
            @keyframes many {
                0%, 25%, 75%, 100% { opacity: 1; }
            }
            @keyframes few { from { opacity: 0; } }
            p { color: red; }
        ";
        let sheet = parse_stylesheet(too_many_stops, &limits).unwrap();
        assert_eq!(sheet.keyframes.len(), 1);
        assert_eq!(sheet.keyframes[0].name, "few");
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.dropped_rules.len(), 1);
        let err_stops = &sheet.dropped_rules[0];
        assert_eq!(err_stops.tier, ErrorTier::Medium);
        assert_eq!(err_stops.subsystem, Subsystem::Css);
        assert_eq!(err_stops.code, "KEYFRAMES_STOPS");

        let medium_log =
            fs::read_to_string(scope.path().join("medium.jsonl")).expect("medium.jsonl");
        assert!(medium_log.contains("KEYFRAMES_RULES"));
        assert!(medium_log.contains("KEYFRAMES_STOPS"));
    }

    #[test]
    fn parses_shadows_and_animation_properties_without_unknown_warnings() {
        let scope = ScopedThreadLogDir::new_temp("css_shadow_anim_parse");
        let limits = ResourceLimits::strict_for_tests();

        let css = r#"
            .card {
                box-shadow: 0 4px 12px -2px rgba(10, 20, 30, 0.5), 0 1px 2px #000;
                text-shadow: 1px 2px 3px #112233;
                animation: fadeIn 250ms ease-in-out infinite alternate;
            }
            .longhand {
                animation-name: slideUp, none, bounce;
                animation-duration: 300ms, 0.5s;
                animation-iteration-count: 1, 2.5, infinite;
                animation-direction: normal, reverse, alternate-reverse;
            }
        "#;
        let sheet = parse_stylesheet(css, &limits).expect("parse shadow & animation");
        assert_eq!(sheet.rules.len(), 2);
        assert_eq!(sheet.rules[0].declarations.len(), 3);
        assert_eq!(sheet.rules[1].declarations.len(), 4);
        assert!(!scope.path().join("low.jsonl").exists());

        assert_eq!(parse_box_shadow("none"), Some(None));
        assert_eq!(
            parse_box_shadow("inset #ff0000 2px 4px 6px 1px"),
            Some(Some(ParsedBoxShadow {
                offset_x: CssLength::Px(2.0),
                offset_y: CssLength::Px(4.0),
                blur_radius: Some(CssLength::Px(6.0)),
                spread_radius: Some(CssLength::Px(1.0)),
                color: Some(ColorValue::Rgba(ColorRgba::rgb(255, 0, 0))),
                inset: true,
            }))
        );
        assert_eq!(
            parse_box_shadow("bad, 1px 2px currentcolor inset"),
            Some(Some(ParsedBoxShadow {
                offset_x: CssLength::Px(1.0),
                offset_y: CssLength::Px(2.0),
                blur_radius: None,
                spread_radius: None,
                color: Some(ColorValue::CurrentColor),
                inset: true,
            }))
        );
        assert_eq!(parse_box_shadow("1px 2px -3px #000"), None);
        assert_eq!(parse_box_shadow("1px"), None);
        assert_eq!(parse_box_shadow("1px 2px 3px 4px 5px"), None);

        assert_eq!(parse_text_shadow("none"), Some(None));
        assert_eq!(
            parse_text_shadow("2px -1px 4px"),
            Some(Some(ParsedTextShadow {
                offset_x: CssLength::Px(2.0),
                offset_y: CssLength::Px(-1.0),
                blur_radius: Some(CssLength::Px(4.0)),
                color: None,
            }))
        );
        assert_eq!(parse_text_shadow("inset 1px 2px #000"), None);
        assert_eq!(parse_text_shadow("1px 2px -1px #000"), None);
        assert_eq!(parse_text_shadow("1px 2px 3px 4px #000"), None);

        assert_eq!(parse_animation_shorthand("none"), Some(Vec::new()));
        assert_eq!(
            parse_animation_shorthand(
                "fadeIn 200ms 3 alternate-reverse, spin 1.5s linear infinite"
            ),
            Some(vec![
                CssAnimationSpec {
                    name: "fadeIn".to_string(),
                    duration_ms: 200,
                    iteration_count: AnimationIterationCount::Count(3.0),
                    direction: AnimationDirection::AlternateReverse,
                },
                CssAnimationSpec {
                    name: "spin".to_string(),
                    duration_ms: 1500,
                    iteration_count: AnimationIterationCount::Infinite,
                    direction: AnimationDirection::Normal,
                },
            ])
        );
        assert_eq!(parse_animation_shorthand("a b 1s"), None);
        assert_eq!(parse_animation_iteration_count_list("-1"), None);
    }

    #[test]
    fn parses_radial_gradient_object_fit_and_selector_nesting_limit() {
        let _log_scope = ScopedThreadLogDir::new_temp("css_radial_objfit_parse");

        let g1 = parse_radial_gradient("radial-gradient(#ef4444, #3b82f6)").expect("basic radial");
        assert_eq!(g1.stops.len(), 2);
        assert_eq!(g1.stops[0].color, ColorRgba::rgb(0xef, 0x44, 0x44));
        assert!((g1.stops[0].position - 0.0).abs() < 1e-4);
        assert_eq!(g1.stops[1].color, ColorRgba::rgb(0x3b, 0x82, 0xf6));
        assert!((g1.stops[1].position - 1.0).abs() < 1e-4);

        let g2 = parse_radial_gradient(
            "radial-gradient(circle closest-side at 25% 75%, #000000, #888888, #ffffff)",
        )
        .expect("circle closest-side at pos");
        assert_eq!(g2.stops.len(), 3);
        assert!((g2.stops[1].position - 0.5).abs() < 1e-4);

        let g3 = parse_radial_gradient(
            "radial-gradient(ellipse farthest-corner at top left, #ff0000 10%, #0000ff 90%)",
        )
        .expect("ellipse farthest-corner");
        assert_eq!(g3.stops.len(), 2);
        assert!((g3.stops[0].position - 0.1).abs() < 1e-4);
        assert!((g3.stops[1].position - 0.9).abs() < 1e-4);

        assert!(parse_radial_gradient("radial-gradient(at center, #112233, #445566)").is_some());
        assert!(parse_radial_gradient("radial-gradient(circle, #ff0000)").is_none());
        assert!(parse_radial_gradient("radial-gradient(to bottom, #ff0000, #0000ff)").is_none());
        assert!(parse_radial_gradient("radial-gradient(, #ff0000, #0000ff)").is_none());
        assert!(parse_radial_gradient("radial-gradient(#ff0000, #0000ff) extra()").is_none());

        assert_eq!(parse_object_fit("fill"), Some(ObjectFit::Fill));
        assert_eq!(parse_object_fit("CONTAIN"), Some(ObjectFit::Contain));
        assert_eq!(parse_object_fit(" cover "), Some(ObjectFit::Cover));
        assert_eq!(parse_object_fit("scale-down"), None);
        assert!(is_known_property("object-fit"));

        let limits = ResourceLimits {
            max_selector_nesting_depth: 2,
            ..ResourceLimits::strict_for_tests()
        };
        let sheet = parse_stylesheet(
            "div:not(:is(:not(.a))) { color: red; } p { color: blue; }",
            &limits,
        )
        .expect("a rule over SELECTOR_NESTING_DEPTH is dropped, not the sheet");
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.dropped_rules.len(), 1);
        let err = &sheet.dropped_rules[0];
        assert_eq!(err.tier, ErrorTier::Medium);
        assert_eq!(err.subsystem, Subsystem::Css);
        assert_eq!(err.code, "SELECTOR_NESTING_DEPTH");
    }

    #[test]
    fn parses_layer_and_supports_blocks() {
        let _logs = ScopedThreadLogDir::new_temp("css_layer_supports");
        let limits = ResourceLimits::strict_for_tests();
        let sheet = parse_stylesheet(
            "@layer reset; \
             @layer base { body { margin: 0; } } \
             @supports (display: grid) and (not (unknown-prop: 1)) { main { display: grid; } } \
             @supports (unknown-prop: 1) { .skip { color: red; } }",
            &limits,
        )
        .expect("layer and supports must parse");
        assert_eq!(sheet.rules.len(), 2);
    }

    #[test]
    fn font_face_src_picks_the_first_supported_format() {
        assert_eq!(
            select_font_face_src(
                "local('X'), url(a.eot?#iefix) format('embedded-opentype'), \
                 url(a.woff2) format('woff2'), url(a.ttf) format('truetype')"
            )
            .as_deref(),
            Some("a.woff2")
        );
        assert_eq!(
            select_font_face_src("url(a.svg#f), url(\"a.woff\")").as_deref(),
            Some("a.woff")
        );
        assert_eq!(
            select_font_face_src("url(a.eot) format('embedded-opentype')").as_deref(),
            Some("a.eot")
        );
        assert_eq!(select_font_face_src("local(Arial)"), None);
    }
}

#[cfg(test)]
mod transform_tests {
    use super::{parse_transform, CssLength, TransformOp};

    #[test]
    fn functions_of_depth_leave_the_rest_of_the_list_alone() {
        let moved = |x, y| TransformOp::Translate(x, y);
        let (zero, half) = (CssLength::Px(0.0), CssLength::Percent(-50.0));
        assert_eq!(
            parse_transform("translateY(-50%) scale(1) translateZ(0)"),
            parse_transform("translateY(-50%) scale(1) scale(1)")
        );
        assert_eq!(
            parse_transform("translate3d(-20px, -50%, 0px)"),
            Some(vec![moved(CssLength::Px(-20.0), half)])
        );
        assert_eq!(
            parse_transform("matrix(2, 0, 0, 3, 10, 0)"),
            Some(vec![
                moved(CssLength::Px(10.0), zero),
                TransformOp::Scale(2.0, 3.0)
            ])
        );
        for flat in [
            "perspective(500px) rotateX(0deg)",
            "scale3d(1, 1, 1) rotate(0)",
        ] {
            assert!(parse_transform(flat).is_some(), "{flat}");
        }
        for refused in [
            "rotate(5deg)",
            "matrix(1, 1, 0, 1, 0, 0)",
            "matrix(1, 0, 0, 1)",
            "translate3d(1px, 2px)",
            "translateZ(x)",
        ] {
            assert_eq!(parse_transform(refused), None, "{refused}");
        }
    }
}
