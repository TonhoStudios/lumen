//! Parses selector lists within the selector limits.

use super::functions::{Functions, ONE_COLON_ELEMENTS};
use super::*;

pub(super) fn limit_error(violation: LimitViolation) -> LumenError {
    lumen_error::record(
        ErrorTier::Medium,
        Subsystem::Css,
        violation.kind.as_str(),
        violation.to_string(),
    )
}

/// Pseudo-classes about an element's place in the tree, which cannot follow `::part()`.
const STRUCTURAL_PSEUDO_CLASSES: &[&str] = &[
    "first-child",
    "last-child",
    "only-child",
    "nth-child",
    "nth-last-child",
    "first-of-type",
    "last-of-type",
    "only-of-type",
    "nth-of-type",
    "nth-last-of-type",
    "empty",
    "root",
    "has",
];
/// Parses a comma-separated CSS selector list while enforcing selector limits. The list is
/// empty when any of its selectors is invalid, as CSS drops the whole rule then.
pub fn parse_selector_list(
    input: &str,
    limits: &ResourceLimits,
) -> Result<Vec<Selector>, LumenError> {
    let raw_parts = split_top_level_commas(input);
    let mut budget = BudgetCounter::new(LimitKind::SelectorsPerRule, limits.max_selectors_per_rule);
    let mut selectors = Vec::new();

    for raw in raw_parts {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        if let Err(v) = budget.step() {
            return Err(limit_error(v));
        }
        if let Err(v) = check_limit(
            LimitKind::StringBytes,
            trimmed.len(),
            limits.max_string_bytes,
        ) {
            return Err(limit_error(v));
        }
        match parse_complex(trimmed, limits, 0, false)? {
            Some(selector) => selectors.push(selector),
            None => return Ok(Vec::new()),
        }
    }

    Ok(selectors)
}

/// Parses a single complex CSS selector. Returns `None` for syntactically invalid selectors.
#[must_use]
pub fn parse_selector(input: &str) -> Option<Selector> {
    parse_complex(input, &ResourceLimits::default(), 0, false)
        .ok()
        .flatten()
}

/// Parses one complex selector. A `relative` one is joined to a [`PseudoClass::Anchor`] part,
/// by its leading combinator or as a descendant.
pub(super) fn parse_complex(
    input: &str,
    limits: &ResourceLimits,
    nesting_depth: usize,
    relative: bool,
) -> Result<Option<Selector>, LumenError> {
    let s = input.trim();
    if s.is_empty() {
        return Ok(None);
    }

    let mut cursor = SelectorCursor::new(s);
    let mut parts: Vec<SelectorPart> = Vec::new();
    let mut pending_combinator: Option<Combinator> = None;
    if relative {
        parts = Selector::from_pseudo_class(PseudoClass::Anchor).parts;
    }

    loop {
        let had_ws = cursor.skip_whitespace() || (relative && cursor.pos == 0);
        let Some(ch) = cursor.peek_char() else {
            if pending_combinator.is_some() {
                return Ok(None);
            }
            break;
        };

        match ch {
            '>' => {
                if parts.is_empty() || pending_combinator.is_some() {
                    return Ok(None);
                }
                cursor.advance_char();
                pending_combinator = Some(Combinator::Child);
            }
            '+' => {
                if parts.is_empty() || pending_combinator.is_some() {
                    return Ok(None);
                }
                cursor.advance_char();
                pending_combinator = Some(Combinator::NextSibling);
            }
            '~' => {
                if parts.is_empty() || pending_combinator.is_some() {
                    return Ok(None);
                }
                cursor.advance_char();
                pending_combinator = Some(Combinator::SubsequentSibling);
            }
            _ => {
                let combinator = if parts.is_empty() {
                    None
                } else if let Some(comb) = pending_combinator.take() {
                    Some(comb)
                } else if had_ws {
                    Some(Combinator::Descendant)
                } else {
                    return Ok(None);
                };

                let Some(compound) = cursor.parse_compound(limits, nesting_depth)? else {
                    return Ok(None);
                };
                if parts.len() >= MAX_SELECTOR_PARTS {
                    return Ok(None);
                }
                parts.push(SelectorPart {
                    combinator,
                    compound,
                });
            }
        }
    }

    if parts.is_empty() {
        return Ok(None);
    }

    if parts[..parts.len().saturating_sub(1)].iter().any(|p| {
        p.compound.pseudo_element.is_some()
            || p.compound.slotted.is_some()
            || p.compound.part.is_some()
    }) {
        return Ok(None);
    }

    let pseudo_element = parts.last().and_then(|p| p.compound.pseudo_element);
    let mut specificity = Specificity::ZERO;
    for part in &parts {
        specificity = specificity.saturating_add(part.compound.specificity());
    }

    Ok(Some(Selector {
        parts,
        specificity,
        pseudo_element,
    }))
}

struct SelectorCursor<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> SelectorCursor<'a> {
    const fn new(src: &'a str) -> Self {
        Self { src, pos: 0 }
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn peek_char(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn advance_char(&mut self) -> Option<char> {
        let ch = self.peek_char()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn skip_whitespace(&mut self) -> bool {
        let start = self.pos;
        while let Some(ch) = self.peek_char() {
            if is_css_whitespace(ch) {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
        self.pos > start
    }

    fn read_ident(&mut self) -> Option<String> {
        let first = self.peek_char()?;
        if !is_ident_start(first) && first != '\\' {
            return None;
        }
        self.read_name()
    }

    /// Reads identifier characters and escapes (`md\:flex`, `\31 0`).
    fn read_name(&mut self) -> Option<String> {
        let mut name = String::new();
        while let Some(ch) = self.peek_char() {
            if is_ident_continue(ch) {
                self.pos += ch.len_utf8();
                name.push(ch);
            } else if ch == '\\' {
                self.pos += 1;
                name.push(self.read_escape()?);
            } else {
                break;
            }
        }
        (!name.is_empty()).then_some(name)
    }

    /// Reads what follows a backslash: up to six hexadecimal digits and one space, or any
    /// other character but a line break.
    fn read_escape(&mut self) -> Option<char> {
        let digits = self
            .rest()
            .bytes()
            .take(6)
            .take_while(u8::is_ascii_hexdigit)
            .count();
        if digits == 0 {
            return self
                .advance_char()
                .filter(|ch| !matches!(ch, '\n' | '\r' | '\x0c'));
        }
        let code = u32::from_str_radix(&self.rest()[..digits], 16).ok()?;
        self.pos += digits;
        if self.rest().starts_with("\r\n") {
            self.pos += 2;
        } else if self.peek_char().is_some_and(is_css_whitespace) {
            self.advance_char();
        }
        Some(
            char::from_u32(code)
                .filter(|ch| *ch != '\0')
                .unwrap_or(char::REPLACEMENT_CHARACTER),
        )
    }

    fn read_quoted_string(&mut self) -> Option<String> {
        let quote = self.advance_char()?;
        if quote != '"' && quote != '\'' {
            return None;
        }
        let mut out = String::new();
        while let Some(ch) = self.advance_char() {
            if ch == quote {
                return Some(out);
            }
            if ch == '\\' {
                if self.rest().starts_with("\r\n") {
                    self.pos += 2;
                } else if matches!(self.peek_char(), Some('\n' | '\r' | '\x0c')) {
                    // An escaped line break continues the string on the next line.
                    self.advance_char();
                } else {
                    out.push(self.read_escape()?);
                }
            } else {
                out.push(ch);
            }
        }
        None
    }

    fn parse_attribute_selector(&mut self, compound: &mut CompoundSelector) -> Option<()> {
        if self.advance_char() != Some('[') {
            return None;
        }
        self.skip_whitespace();
        let name = self.read_namespaced_name()?.to_ascii_lowercase();
        self.skip_whitespace();

        let op = match self.peek_char()? {
            ']' => {
                self.advance_char();
                compound.attributes.push(AttributeSelector {
                    name,
                    op: AttributeMatchOp::Presence,
                    value: String::new(),
                    case: AttributeCase::Default,
                });
                return Some(());
            }
            '=' => {
                self.advance_char();
                AttributeMatchOp::Exact
            }
            '~' => {
                self.advance_char();
                if self.advance_char() != Some('=') {
                    return None;
                }
                AttributeMatchOp::WhitespaceWord
            }
            '^' => {
                self.advance_char();
                if self.advance_char() != Some('=') {
                    return None;
                }
                AttributeMatchOp::Prefix
            }
            '$' => {
                self.advance_char();
                if self.advance_char() != Some('=') {
                    return None;
                }
                AttributeMatchOp::Suffix
            }
            '*' => {
                self.advance_char();
                if self.advance_char() != Some('=') {
                    return None;
                }
                AttributeMatchOp::Substring
            }
            '|' => {
                self.advance_char();
                if self.advance_char() != Some('=') {
                    return None;
                }
                AttributeMatchOp::DashMatch
            }
            _ => return None,
        };

        self.skip_whitespace();
        let value = match self.peek_char()? {
            '"' | '\'' => self.read_quoted_string()?,
            _ => self.read_name()?,
        };
        self.skip_whitespace();
        let case = match self.peek_char()? {
            'i' | 'I' => AttributeCase::Ignore,
            's' | 'S' => AttributeCase::Keep,
            _ => AttributeCase::Default,
        };
        if case != AttributeCase::Default {
            self.advance_char();
            self.skip_whitespace();
        }
        if self.advance_char() != Some(']') {
            return None;
        }

        compound.attributes.push(AttributeSelector {
            name,
            op,
            value,
            case,
        });
        Some(())
    }

    /// Reads `name`, `prefix|name`, `*|name` or `|name`. Lumen does not keep the namespace
    /// declarations of a sheet, so the prefix is dropped.
    fn read_namespaced_name(&mut self) -> Option<String> {
        self.skip_namespace();
        self.read_ident()
    }

    /// Skips a namespace prefix, if one follows.
    fn skip_namespace(&mut self) {
        let start = self.pos;
        if self.rest().starts_with('*') {
            self.pos += 1;
        } else {
            let _prefix = self.read_ident();
        }
        if self.rest().starts_with('|') && !self.rest().starts_with("|=") {
            self.pos += 1;
        } else {
            self.pos = start;
        }
    }

    fn consume_balanced(&mut self, open: char, close: char) -> bool {
        if self.peek_char() != Some(open) {
            return false;
        }
        self.advance_char();
        let mut depth = 1usize;
        let mut quote: Option<char> = None;
        while let Some(ch) = self.advance_char() {
            if let Some(q) = quote {
                if ch == '\\' {
                    let _ = self.advance_char();
                } else if ch == q {
                    quote = None;
                }
                continue;
            }
            if ch == '\\' {
                let _ = self.advance_char();
            } else if ch == '\'' || ch == '"' {
                quote = Some(ch);
            } else if ch == open {
                depth += 1;
            } else if ch == close {
                depth -= 1;
                if depth == 0 {
                    return true;
                }
            }
        }
        false
    }

    fn read_balanced_parens(&mut self) -> Option<&'a str> {
        if self.peek_char() != Some('(') {
            return None;
        }
        let inner_start = self.pos + 1;
        if !self.consume_balanced('(', ')') {
            return None;
        }
        Some(&self.src[inner_start..self.pos - 1])
    }

    fn parse_compound(
        &mut self,
        limits: &ResourceLimits,
        nesting_depth: usize,
    ) -> Result<Option<CompoundSelector>, LumenError> {
        let mut compound = CompoundSelector::default();
        let mut has_part = false;

        self.skip_namespace();
        if let Some(ch) = self.peek_char() {
            if ch == '*' {
                self.advance_char();
                compound.universal = true;
                has_part = true;
            } else if is_ident_start(ch) || ch == '\\' {
                let Some(tag) = self.read_ident() else {
                    return Ok(None);
                };
                compound.tag = Some(tag.to_ascii_lowercase());
                has_part = true;
            }
        }

        while let Some(ch) = self.peek_char() {
            if is_css_whitespace(ch) || matches!(ch, '>' | '+' | '~') {
                break;
            }
            match ch {
                '#' => {
                    self.advance_char();
                    let Some(id) = self.read_ident() else {
                        return Ok(None);
                    };
                    compound.ids.push(id);
                    has_part = true;
                }
                '.' => {
                    self.advance_char();
                    let Some(class) = self.read_ident() else {
                        return Ok(None);
                    };
                    compound.classes.push(class);
                    has_part = true;
                }
                ':' => {
                    self.advance_char();
                    let two_colons = self.peek_char() == Some(':');
                    if two_colons {
                        self.advance_char();
                    }
                    let Some(name) = self.read_ident() else {
                        return Ok(None);
                    };
                    let name = name.to_ascii_lowercase();
                    let argument = if self.peek_char() == Some('(') {
                        let Some(inner) = self.read_balanced_parens() else {
                            return Ok(None);
                        };
                        Some(inner)
                    } else {
                        None
                    };
                    let functions = Functions {
                        limits,
                        nesting_depth,
                    };
                    let known = if two_colons || ONE_COLON_ELEMENTS.contains(&name.as_str()) {
                        functions.pseudo_element(&mut compound, &name, argument)?
                    } else if compound.part.is_some() {
                        // `::part(x):hover`: the state belongs to the part. Tree-structural
                        // pseudo-classes cannot follow `::part()`.
                        if STRUCTURAL_PSEUDO_CLASSES.contains(&name.as_str()) {
                            compound.unmatchable = true;
                        }
                        let states = compound.part_states.get_or_insert_with(|| {
                            Box::new(CompoundSelector {
                                universal: true,
                                ..CompoundSelector::default()
                            })
                        });
                        functions.pseudo_class(states, &name, argument)?
                    } else {
                        functions.pseudo_class(&mut compound, &name, argument)?
                    };
                    if !known {
                        return Ok(None);
                    }
                    has_part = true;
                }
                '[' => {
                    if self.parse_attribute_selector(&mut compound).is_none() {
                        return Ok(None);
                    }
                    has_part = true;
                }
                _ => return Ok(None),
            }
        }

        if has_part {
            Ok(Some(compound))
        } else {
            Ok(None)
        }
    }
}

pub(super) fn parse_nth_child(input: &str) -> Option<(i32, i32)> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }
    if s.eq_ignore_ascii_case("odd") {
        return Some((2, 1));
    }
    if s.eq_ignore_ascii_case("even") {
        return Some((2, 0));
    }

    let n_pos = s.find(['n', 'N']);
    match n_pos {
        None => {
            let b = parse_signed_int_no_ws(s)?;
            Some((0, b))
        }
        Some(idx) => {
            let before_n = &s[..idx];
            let after_n = s[idx + 1..].trim();
            let a = match before_n {
                "" | "+" => 1,
                "-" => -1,
                _ => parse_signed_int_no_ws(before_n)?,
            };
            let b = if after_n.is_empty() {
                0
            } else {
                let mut chars = after_n.chars();
                let sign = match chars.next()? {
                    '+' => 1_i64,
                    '-' => -1_i64,
                    _ => return None,
                };
                let digits = chars.as_str().trim();
                if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                    return None;
                }
                let mag = digits.parse::<i64>().ok()?;
                i32::try_from(sign.checked_mul(mag)?).ok()?
            };
            Some((a, b))
        }
    }
}

fn parse_signed_int_no_ws(raw: &str) -> Option<i32> {
    if raw.is_empty() {
        return None;
    }
    let digits = raw.strip_prefix(['+', '-']).unwrap_or(raw);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    raw.parse::<i32>().ok()
}

pub(crate) fn split_top_level_commas(input: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;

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
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '\'' | '"' => quote = Some(ch),
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            ',' if paren_depth == 0 && bracket_depth == 0 => {
                parts.push(&input[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(&input[start..]);
    parts
}

pub(super) const fn is_css_whitespace(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

const fn is_ident_start(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_' || ch == '-' || !ch.is_ascii()
}

const fn is_ident_continue(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' || !ch.is_ascii()
}
