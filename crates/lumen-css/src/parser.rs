#![forbid(unsafe_code)]

//! Safe CSS3 tokenizer, stylesheet parser, inline declaration parser, and value parsers.

use std::collections::HashSet;

use lumen_error::{ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, BudgetCounter, LimitKind, LimitViolation, ResourceLimits};

use crate::selectors::parse_selector_list;
use crate::types::{ColorRgba, Declaration, MediaContext, Rule, Stylesheet};

const MAX_MEDIA_NESTING_DEPTH: usize = 16;
const MAX_UNKNOWN_LOG_DEDUP: usize = 64;

/// Parsed CSS color value, supporting explicit RGBA and `currentcolor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ColorValue {
    Rgba(ColorRgba),
    CurrentColor,
}

/// Parsed CSS length or dimension token before resolving `em` / `rem`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum CssLength {
    Auto,
    Px(f32),
    Em(f32),
    Rem(f32),
    Percent(f32),
}

fn limit_error(violation: LimitViolation) -> LumenError {
    lumen_error::record(
        ErrorTier::Medium,
        Subsystem::Css,
        violation.kind.as_str(),
        violation.to_string(),
    )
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
    let mut rules = Vec::new();
    let mut rule_budget = BudgetCounter::new(LimitKind::CssRules, limits.max_css_rules);
    let mut unknown_seen = HashSet::new();

    parse_stylesheet_into(
        &cleaned,
        media,
        limits,
        &mut rules,
        &mut rule_budget,
        &mut unknown_seen,
        0,
    )?;

    Ok(Stylesheet { rules })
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

fn parse_stylesheet_into(
    src: &str,
    media: &MediaContext,
    limits: &ResourceLimits,
    rules: &mut Vec<Rule>,
    rule_budget: &mut BudgetCounter,
    unknown_seen: &mut HashSet<String>,
    media_depth: usize,
) -> Result<(), LumenError> {
    let mut pos = 0usize;
    let len = src.len();

    while pos < len {
        pos = skip_ws_and_semicolons(src, pos);
        if pos >= len {
            break;
        }

        let Some(ch) = src[pos..].chars().next() else {
            break;
        };

        // Recover gracefully from stray closing braces at top level.
        if ch == '}' {
            pos += 1;
            continue;
        }

        if ch == '@' {
            pos += 1;
            let (name, after_name) = read_at_rule_name(src, pos);
            let (prelude, sep, after_prelude) = read_until_brace_or_semicolon(src, after_name);
            pos = after_prelude;

            if sep == Some('{') {
                let (block, after_block) = read_balanced_block(src, pos);
                pos = after_block;

                if name.eq_ignore_ascii_case("media")
                    && media_depth < MAX_MEDIA_NESTING_DEPTH
                    && is_active_media_query(prelude, media)
                {
                    parse_stylesheet_into(
                        block,
                        media,
                        limits,
                        rules,
                        rule_budget,
                        unknown_seen,
                        media_depth + 1,
                    )?;
                }
            }
            continue;
        }

        let (selector_text, sep, after_sel) = read_until_brace_or_semicolon_or_close(src, pos);
        pos = after_sel;

        match sep {
            Some('{') => {
                let (decl_block, after_block) = read_balanced_block(src, pos);
                pos = after_block;

                let selectors = parse_selector_list(selector_text, limits)?;
                if selectors.is_empty() {
                    continue;
                }

                if let Err(v) = rule_budget.step() {
                    return Err(limit_error(v));
                }

                let declarations = parse_declarations_block(decl_block, limits, unknown_seen)?;
                rules.push(Rule {
                    selectors,
                    declarations,
                });
            }
            Some(';') | Some('}') => {
                // Malformed top-level statement without a rule block; skip safely.
            }
            _ => {
                // Reached EOF without opening `{`.
                break;
            }
        }
    }

    Ok(())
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
    let trimmed = prelude.trim();
    if trimmed.is_empty() {
        return true;
    }
    trimmed
        .split(',')
        .any(|branch| eval_media_branch(branch.trim(), media))
}

fn eval_media_branch(branch: &str, media: &MediaContext) -> bool {
    if branch.is_empty() {
        return true;
    }
    let lower = branch.to_ascii_lowercase();
    let mut rest = lower.trim();
    let mut negated = false;
    if let Some(after_not) = strip_leading_keyword(rest, "not") {
        negated = true;
        rest = after_not;
    } else if let Some(after_only) = strip_leading_keyword(rest, "only") {
        rest = after_only;
    }

    let mut matched = true;
    for term in split_top_level_media_and(rest) {
        let t = term.trim();
        if t.is_empty() {
            matched = false;
            break;
        }
        if t.starts_with('(') && t.ends_with(')') && t.len() >= 2 {
            if !eval_media_feature(&t[1..t.len() - 1], media) {
                matched = false;
                break;
            }
        } else {
            match t {
                "all" | "screen" => {}
                _ => {
                    matched = false;
                    break;
                }
            }
        }
    }

    if negated {
        !matched
    } else {
        matched
    }
}

fn strip_leading_keyword<'a>(input: &'a str, kw: &str) -> Option<&'a str> {
    let after = input.strip_prefix(kw)?;
    if after.starts_with(char::is_whitespace) {
        Some(after.trim_start())
    } else {
        None
    }
}

fn split_top_level_media_and(input: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut paren_depth = 0usize;
    let bytes = input.as_bytes();
    let mut skip_until = 0usize;

    for (i, ch) in input.char_indices() {
        if i < skip_until {
            continue;
        }
        match ch {
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            'a' if paren_depth == 0
                && input[i..].starts_with("and")
                && (i == 0 || bytes[i - 1].is_ascii_whitespace() || bytes[i - 1] == b')')
                && input[i + 3..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_whitespace() || c == '(') =>
            {
                parts.push(&input[start..i]);
                skip_until = i + 3;
                start = skip_until;
            }
            _ => {}
        }
    }
    parts.push(&input[start..]);
    parts
}

fn eval_media_feature(feature: &str, media: &MediaContext) -> bool {
    let Some((raw_name, raw_val)) = feature.split_once(':') else {
        return false;
    };
    let name = raw_name.trim();
    let val = raw_val.trim();
    let vw = media.viewport_width as f32;
    let vh = media.viewport_height as f32;

    match name {
        "min-width" => parse_media_length_px(val).is_some_and(|px| vw >= px),
        "max-width" => parse_media_length_px(val).is_some_and(|px| vw <= px),
        "width" => parse_media_length_px(val).is_some_and(|px| (vw - px).abs() < 0.5),
        "min-height" => parse_media_length_px(val).is_some_and(|px| vh >= px),
        "max-height" => parse_media_length_px(val).is_some_and(|px| vh <= px),
        "height" => parse_media_length_px(val).is_some_and(|px| (vh - px).abs() < 0.5),
        "orientation" => match val {
            "landscape" => media.viewport_width >= media.viewport_height,
            "portrait" => media.viewport_height > media.viewport_width,
            _ => false,
        },
        "prefers-color-scheme" => match val {
            "dark" => media.dark_mode,
            "light" => !media.dark_mode,
            _ => false,
        },
        _ => false,
    }
}

fn parse_media_length_px(input: &str) -> Option<f32> {
    match parse_length(input, false)? {
        CssLength::Px(px) => Some(px),
        CssLength::Em(em) | CssLength::Rem(em) => Some(em * 16.0),
        _ => None,
    }
}

/// Strips `/* ... */` comments outside quoted strings, inserting a space when needed to keep
/// adjacent identifier/numeric tokens separated.
fn strip_css_comments(input: &str) -> String {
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

fn read_until_brace_or_semicolon(src: &str, start: usize) -> (&str, Option<char>, usize) {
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

        match ch {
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

        match ch {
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

        match ch {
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

fn split_top_level_semicolons(input: &str) -> Vec<&str> {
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

fn split_first_top_level_colon(input: &str) -> Option<(&str, &str)> {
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

fn strip_important(raw: &str) -> (&str, bool) {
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
pub(crate) fn is_known_property(name: &str) -> bool {
    (name.starts_with("--") && name.len() > 2)
        || matches!(
            name,
            "display"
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
                | "color"
                | "opacity"
                | "overflow"
                | "overflow-x"
                | "overflow-y"
                | "font-size"
                | "line-height"
                | "font-weight"
                | "text-align"
                | "flex"
                | "flex-direction"
                | "flex-wrap"
                | "justify-content"
                | "align-items"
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
                | "grid-template-columns"
                | "grid-template-rows"
                | "grid-column"
                | "grid-row"
                | "grid-column-start"
                | "grid-column-end"
                | "grid-row-start"
                | "grid-row-end"
                | "border-collapse"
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

/// Parses a CSS length or percentage (`px`, `em`, `rem`, `%`, `pt`, unitless `0`, or `auto`).
pub(crate) fn parse_length(input: &str, allow_auto: bool) -> Option<CssLength> {
    let lower = input.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if allow_auto && lower == "auto" {
        return Some(CssLength::Auto);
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

/// Parses a CSS color (`#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`, `rgb()`, `rgba()`, `transparent`,
/// `currentcolor`, and all 148 standard CSS named colors).
pub(crate) fn parse_color(input: &str) -> Option<ColorValue> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();

    if lower == "transparent" {
        return Some(ColorValue::Rgba(ColorRgba::TRANSPARENT));
    }
    if lower == "currentcolor" {
        return Some(ColorValue::CurrentColor);
    }
    if let Some(hex) = lower.strip_prefix('#') {
        return parse_hex_color(hex).map(ColorValue::Rgba);
    }
    if let Some(inner) = strip_css_function(&lower, "rgba") {
        return parse_rgb_function(inner).map(ColorValue::Rgba);
    }
    if let Some(inner) = strip_css_function(&lower, "rgb") {
        return parse_rgb_function(inner).map(ColorValue::Rgba);
    }

    named_color(&lower).map(ColorValue::Rgba)
}

fn strip_css_function<'a>(input: &'a str, name: &str) -> Option<&'a str> {
    let rest = input.strip_prefix(name)?.trim_start();
    let rest = rest.strip_prefix('(')?;
    let inner = rest.strip_suffix(')')?;
    Some(inner)
}

fn parse_hex_color(hex: &str) -> Option<ColorRgba> {
    let bytes = hex.as_bytes();
    match bytes.len() {
        3 => {
            let r = hex_nibble(bytes[0])? * 17;
            let g = hex_nibble(bytes[1])? * 17;
            let b = hex_nibble(bytes[2])? * 17;
            Some(ColorRgba::rgb(r, g, b))
        }
        4 => {
            let r = hex_nibble(bytes[0])? * 17;
            let g = hex_nibble(bytes[1])? * 17;
            let b = hex_nibble(bytes[2])? * 17;
            let a = hex_nibble(bytes[3])? * 17;
            Some(ColorRgba::rgba(r, g, b, a))
        }
        6 => {
            let r = hex_byte(bytes[0], bytes[1])?;
            let g = hex_byte(bytes[2], bytes[3])?;
            let b = hex_byte(bytes[4], bytes[5])?;
            Some(ColorRgba::rgb(r, g, b))
        }
        8 => {
            let r = hex_byte(bytes[0], bytes[1])?;
            let g = hex_byte(bytes[2], bytes[3])?;
            let b = hex_byte(bytes[4], bytes[5])?;
            let a = hex_byte(bytes[6], bytes[7])?;
            Some(ColorRgba::rgba(r, g, b, a))
        }
        _ => None,
    }
}

const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

const fn hex_byte(hi: u8, lo: u8) -> Option<u8> {
    match (hex_nibble(hi), hex_nibble(lo)) {
        (Some(h), Some(l)) => Some((h << 4) | l),
        _ => None,
    }
}

fn parse_rgb_function(inner: &str) -> Option<ColorRgba> {
    if inner.contains(',') {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() != 3 && parts.len() != 4 {
            return None;
        }
        let r = parse_rgb_channel(parts[0])?;
        let g = parse_rgb_channel(parts[1])?;
        let b = parse_rgb_channel(parts[2])?;
        let a = if parts.len() == 4 {
            parse_alpha_channel(parts[3])?
        } else {
            255
        };
        Some(ColorRgba::rgba(r, g, b, a))
    } else {
        // CSS Color 4 space-separated syntax: `rgb(255 0 128 / 0.5)`
        let (rgb_part, alpha_part) = match inner.split_once('/') {
            Some((left, right)) => (left.trim(), Some(right.trim())),
            None => (inner.trim(), None),
        };
        let channels: Vec<&str> = rgb_part.split_whitespace().collect();
        if channels.len() != 3 {
            return None;
        }
        let r = parse_rgb_channel(channels[0])?;
        let g = parse_rgb_channel(channels[1])?;
        let b = parse_rgb_channel(channels[2])?;
        let a = match alpha_part {
            Some(alpha_str) => parse_alpha_channel(alpha_str)?,
            None => 255,
        };
        Some(ColorRgba::rgba(r, g, b, a))
    }
}

fn parse_rgb_channel(token: &str) -> Option<u8> {
    let t = token.trim();
    if let Some(pct_str) = t.strip_suffix('%') {
        let pct = parse_f32_finite(pct_str)?;
        Some(((pct / 100.0) * 255.0).round().clamp(0.0, 255.0) as u8)
    } else {
        let v = parse_f32_finite(t)?;
        Some(v.round().clamp(0.0, 255.0) as u8)
    }
}

fn parse_alpha_channel(token: &str) -> Option<u8> {
    let t = token.trim();
    if let Some(pct_str) = t.strip_suffix('%') {
        let pct = parse_f32_finite(pct_str)?;
        Some(((pct / 100.0) * 255.0).round().clamp(0.0, 255.0) as u8)
    } else {
        let v = parse_f32_finite(t)?;
        Some((v * 255.0).round().clamp(0.0, 255.0) as u8)
    }
}

fn named_color(lower: &str) -> Option<ColorRgba> {
    let (r, g, b) = match lower {
        "aliceblue" => (240, 248, 255),
        "antiquewhite" => (250, 235, 215),
        "aqua" => (0, 255, 255),
        "aquamarine" => (127, 255, 212),
        "azure" => (240, 255, 255),
        "beige" => (245, 245, 220),
        "bisque" => (255, 228, 196),
        "black" => (0, 0, 0),
        "blanchedalmond" => (255, 235, 205),
        "blue" => (0, 0, 255),
        "blueviolet" => (138, 43, 226),
        "brown" => (165, 42, 42),
        "burlywood" => (222, 184, 135),
        "cadetblue" => (95, 158, 160),
        "chartreuse" => (127, 255, 0),
        "chocolate" => (210, 105, 30),
        "coral" => (255, 127, 80),
        "cornflowerblue" => (100, 149, 237),
        "cornsilk" => (255, 248, 220),
        "crimson" => (220, 20, 60),
        "cyan" => (0, 255, 255),
        "darkblue" => (0, 0, 139),
        "darkcyan" => (0, 139, 139),
        "darkgoldenrod" => (184, 134, 11),
        "darkgray" | "darkgrey" => (169, 169, 169),
        "darkgreen" => (0, 100, 0),
        "darkkhaki" => (189, 183, 107),
        "darkmagenta" => (139, 0, 139),
        "darkolivegreen" => (85, 107, 47),
        "darkorange" => (255, 140, 0),
        "darkorchid" => (153, 50, 204),
        "darkred" => (139, 0, 0),
        "darksalmon" => (233, 150, 122),
        "darkseagreen" => (143, 188, 143),
        "darkslateblue" => (72, 61, 139),
        "darkslategray" | "darkslategrey" => (47, 79, 79),
        "darkturquoise" => (0, 206, 209),
        "darkviolet" => (148, 0, 211),
        "deeppink" => (255, 20, 147),
        "deepskyblue" => (0, 191, 255),
        "dimgray" | "dimgrey" => (105, 105, 105),
        "dodgerblue" => (30, 144, 255),
        "firebrick" => (178, 34, 34),
        "floralwhite" => (255, 250, 240),
        "forestgreen" => (34, 139, 34),
        "fuchsia" => (255, 0, 255),
        "gainsboro" => (220, 220, 220),
        "ghostwhite" => (248, 248, 255),
        "gold" => (255, 215, 0),
        "goldenrod" => (218, 165, 32),
        "gray" | "grey" => (128, 128, 128),
        "green" => (0, 128, 0),
        "greenyellow" => (173, 255, 47),
        "honeydew" => (240, 255, 240),
        "hotpink" => (255, 105, 180),
        "indianred" => (205, 92, 92),
        "indigo" => (75, 0, 130),
        "ivory" => (255, 255, 240),
        "khaki" => (240, 230, 140),
        "lavender" => (230, 230, 250),
        "lavenderblush" => (255, 240, 245),
        "lawngreen" => (124, 252, 0),
        "lemonchiffon" => (255, 250, 205),
        "lightblue" => (173, 216, 230),
        "lightcoral" => (240, 128, 128),
        "lightcyan" => (224, 255, 255),
        "lightgoldenrodyellow" => (250, 250, 210),
        "lightgray" | "lightgrey" => (211, 211, 211),
        "lightgreen" => (144, 238, 144),
        "lightpink" => (255, 182, 193),
        "lightsalmon" => (255, 160, 122),
        "lightseagreen" => (32, 178, 170),
        "lightskyblue" => (135, 206, 250),
        "lightslategray" | "lightslategrey" => (119, 136, 153),
        "lightsteelblue" => (176, 196, 222),
        "lightyellow" => (255, 255, 224),
        "lime" => (0, 255, 0),
        "limegreen" => (50, 205, 50),
        "linen" => (250, 240, 230),
        "magenta" => (255, 0, 255),
        "maroon" => (128, 0, 0),
        "mediumaquamarine" => (102, 205, 170),
        "mediumblue" => (0, 0, 205),
        "mediumorchid" => (186, 85, 211),
        "mediumpurple" => (147, 112, 219),
        "mediumseagreen" => (60, 179, 113),
        "mediumslateblue" => (123, 104, 238),
        "mediumspringgreen" => (0, 250, 154),
        "mediumturquoise" => (72, 209, 204),
        "mediumvioletred" => (199, 21, 133),
        "midnightblue" => (25, 25, 112),
        "mintcream" => (245, 255, 250),
        "mistyrose" => (255, 228, 225),
        "moccasin" => (255, 228, 181),
        "navajowhite" => (255, 222, 173),
        "navy" => (0, 0, 128),
        "oldlace" => (253, 245, 230),
        "olive" => (128, 128, 0),
        "olivedrab" => (107, 142, 35),
        "orange" => (255, 165, 0),
        "orangered" => (255, 69, 0),
        "orchid" => (218, 112, 214),
        "palegoldenrod" => (238, 232, 170),
        "palegreen" => (152, 251, 152),
        "paleturquoise" => (175, 238, 238),
        "palevioletred" => (219, 112, 147),
        "papayawhip" => (255, 239, 213),
        "peachpuff" => (255, 218, 185),
        "peru" => (205, 133, 63),
        "pink" => (255, 192, 203),
        "plum" => (221, 160, 221),
        "powderblue" => (176, 224, 230),
        "purple" => (128, 0, 128),
        "rebeccapurple" => (102, 51, 153),
        "red" => (255, 0, 0),
        "rosybrown" => (188, 143, 143),
        "royalblue" => (65, 105, 225),
        "saddlebrown" => (139, 69, 19),
        "salmon" => (250, 128, 114),
        "sandybrown" => (244, 164, 96),
        "seagreen" => (46, 139, 87),
        "seashell" => (255, 245, 238),
        "sienna" => (160, 82, 45),
        "silver" => (192, 192, 192),
        "skyblue" => (135, 206, 235),
        "slateblue" => (106, 90, 205),
        "slategray" | "slategrey" => (112, 128, 144),
        "snow" => (255, 250, 250),
        "springgreen" => (0, 255, 127),
        "steelblue" => (70, 130, 180),
        "tan" => (210, 180, 140),
        "teal" => (0, 128, 128),
        "thistle" => (216, 191, 216),
        "tomato" => (255, 99, 71),
        "turquoise" => (64, 224, 208),
        "violet" => (238, 130, 238),
        "wheat" => (245, 222, 179),
        "white" => (255, 255, 255),
        "whitesmoke" => (245, 245, 245),
        "yellow" => (255, 255, 0),
        "yellowgreen" => (154, 205, 50),
        _ => return None,
    };
    Some(ColorRgba::rgb(r, g, b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_error::ScopedThreadLogDir;
    use std::fs;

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
}
