#![forbid(unsafe_code)]

//! Fuel-bounded, zero-dependency JavaScript regular expression engine for `lumen-script`.
//!
//! Supports common ECMAScript regex syntax (`^`, `$`, `.`, `\d`/`\D`, `\w`/`\W`, `\s`/`\S`,
//! `\b`/`\B`, character classes `[...]`, `[^...]`, quantifiers `*`, `+`, `?`, `{n,m}` with
//! greedy and lazy modes, grouping `(...)` / `(?:...)`, alternation `|`, and flags `i`, `m`,
//! `s`, `g`) while enforcing a strict step budget to prevent catastrophic backtracking (ReDoS).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::regex_unicode::UnicodeProperty;

#[cfg(test)]
mod tests;

/// Groups nested deeper than this are refused.
const MAX_GROUP_NESTING: usize = 64;
/// Compiled patterns kept for reuse; the cache is emptied when it is full.
const MAX_CACHED_PATTERNS: usize = 512;
/// At most sixteen independently reusable line scans per match operation.
const MAX_LOOK_SCANS: u8 = 16;
/// Subjects at least this long (in bytes) are kept decoded between calls on the same text.
const MIN_CACHED_SUBJECT: usize = 64;

/// Default backtracking step budget per match operation.
pub const DEFAULT_REGEX_STEPS: usize = 25_000;
/// Matching work allowed per input character on top of the fixed budget, so long inputs can
/// be scanned while a pattern that backtracks catastrophically still stops.
const REGEX_STEPS_PER_CHAR: usize = 64;
/// Matching work allowed per squared input character. Ordinary patterns such as
/// `/([^\s]+?)\(([\s\S]*)\)/` retry from every start position and need work that grows with
/// the square of the input; exponential backtracking still runs out.
const REGEX_STEPS_PER_SQUARED_CHAR: usize = 8;
/// Upper bound of the budget of one regular expression call, whatever the input length.
const MAX_REGEX_STEPS: usize = 64_000_000;

fn scaled_budget(max_steps: usize, pattern_len: usize, text_len: usize) -> usize {
    let quadratic = text_len
        .saturating_mul(text_len)
        .saturating_mul(REGEX_STEPS_PER_SQUARED_CHAR);
    max_steps
        .max(text_len.saturating_mul(REGEX_STEPS_PER_CHAR))
        .max(quadratic)
        // A list of hundreds of alternatives is tried at every position.
        .max(
            text_len
                .saturating_add(1)
                .saturating_mul(pattern_len)
                .saturating_mul(4),
        )
        .min(MAX_REGEX_STEPS.max(max_steps))
}

#[derive(Debug, Clone)]
struct Flags {
    ignore_case: bool,
    multiline: bool,
    dot_all: bool,
    global: bool,
    /// `y`: a match must start exactly at the search position.
    sticky: bool,
    /// `u` or `v`: enables `\p{...}` and `\u{...}`.
    unicode: bool,
    /// `v`: character classes may nest.
    unicode_sets: bool,
}

impl Flags {
    fn parse(raw: &str) -> Self {
        Self {
            ignore_case: raw.contains('i'),
            multiline: raw.contains('m'),
            dot_all: raw.contains('s'),
            global: raw.contains('g'),
            sticky: raw.contains('y'),
            unicode: raw.contains(['u', 'v']),
            unicode_sets: raw.contains('v'),
        }
    }
}

#[derive(Debug, Clone)]
enum CharMatcher {
    Any,
    Literal(char),
    Digit(bool),
    Word(bool),
    Space(bool),
    /// `\p{...}`, or `\P{...}` when `true`.
    Property(UnicodeProperty, bool),
    Class {
        negated: bool,
        items: Vec<ClassItem>,
    },
}

#[derive(Debug, Clone)]
enum ClassItem {
    Single(char),
    Range(char, char),
    Digit(bool),
    Word(bool),
    Space(bool),
    Property(UnicodeProperty, bool),
    /// UTF-16 surrogate code units (first, last). Lumen strings hold whole characters, so
    /// these match the characters outside the basic plane whose pair has such a unit.
    Surrogates(u32, u32),
    /// A nested class of the `v` flag.
    Nested(Box<CharMatcher>),
}

#[derive(Debug, Clone)]
enum Atom {
    Char(CharMatcher),
    StartAnchor,
    EndAnchor,
    WordBoundary(bool),
    Group(Vec<Vec<Node>>, Option<usize>),
    /// `(?=...)`, `(?!...)`, `(?<=...)` and `(?<!...)`.
    Look {
        branches: Vec<Vec<Node>>,
        ahead: bool,
        negated: bool,
        scan: Option<u8>,
    },
    /// `\1`, `\k<name>`: the text the group with this slot last matched.
    Backref(usize),
}

impl Atom {
    /// Matches one character or none, with no captures inside.
    fn is_simple(&self) -> bool {
        matches!(
            self,
            Atom::Char(_) | Atom::StartAnchor | Atom::EndAnchor | Atom::WordBoundary(_)
        )
    }
}

#[derive(Debug, Clone)]
struct Node {
    atom: Atom,
    min: usize,
    max: Option<usize>,
    lazy: bool,
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
    groups: usize,
    total_groups: usize,
    scans: u8,
    /// Names of `(?<name>...)` groups with the capture slot each one fills.
    group_names: Vec<(String, usize)>,
    flags: Flags,
    /// Why the pattern was rejected, for the `SyntaxError` a script sees.
    error: Option<&'static str>,
}

impl Parser {
    fn new(pattern: &str, flags: Flags) -> Self {
        let chars: Vec<char> = pattern.chars().collect();
        let (group_names, total_groups) = scan_groups(&chars, flags.unicode_sets);
        Self {
            chars,
            pos: 0,
            groups: 0,
            total_groups,
            scans: 0,
            group_names,
            flags,
            error: None,
        }
    }

    fn fail<T>(&mut self, why: &'static str) -> Result<T, ()> {
        self.error.get_or_insert(why);
        Err(())
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let ch = self.chars.get(self.pos).copied()?;
        self.pos += 1;
        Some(ch)
    }

    fn parse_alternation(&mut self, depth: usize) -> Result<Vec<Vec<Node>>, ()> {
        if depth > MAX_GROUP_NESTING {
            return Err(());
        }
        let mut branches = Vec::new();
        branches.push(self.parse_sequence(depth)?);
        while self.peek() == Some('|') {
            self.next();
            branches.push(self.parse_sequence(depth)?);
        }
        Ok(branches)
    }

    /// A greedy dot-star followed by fixed, capture-independent tests can reuse
    /// its last successful suffix position as the unanchored search advances.
    fn look_scan(&mut self, branches: &[Vec<Node>]) -> Option<u8> {
        let [branch] = branches else { return None };
        let [Node {
            atom: Atom::Char(CharMatcher::Any),
            min: 0,
            max: None,
            lazy: false,
        }, tail @ ..] = branch.as_slice()
        else {
            return None;
        };
        if self.scans >= MAX_LOOK_SCANS
            || tail.is_empty()
            || !tail
                .iter()
                .all(|n| n.min == 1 && n.max == Some(1) && n.atom.is_simple())
        {
            return None;
        }
        let slot = self.scans;
        self.scans += 1;
        Some(slot)
    }

    fn parse_sequence(&mut self, depth: usize) -> Result<Vec<Node>, ()> {
        let mut nodes = Vec::new();
        while let Some(ch) = self.peek() {
            if ch == ')' || ch == '|' {
                break;
            }
            let atom = match ch {
                '^' => {
                    self.next();
                    Atom::StartAnchor
                }
                '$' => {
                    self.next();
                    Atom::EndAnchor
                }
                '.' => {
                    self.next();
                    Atom::Char(CharMatcher::Any)
                }
                '(' => {
                    self.next();
                    let mut capture = self.peek() != Some('?');
                    // (ahead, negated) of a lookaround.
                    let mut look = None;
                    if self.peek() == Some('?') {
                        self.next();
                        match self.peek() {
                            Some(':') => {
                                self.next();
                            }
                            Some(c @ ('=' | '!')) => {
                                self.next();
                                look = Some((true, c == '!'));
                            }
                            Some('<') => {
                                self.next();
                                if let Some(c @ ('=' | '!')) = self.peek() {
                                    self.next();
                                    look = Some((false, c == '!'));
                                } else {
                                    capture = true;
                                    // The names were collected before parsing.
                                    while self.next().is_some_and(|c| c != '>') {}
                                }
                            }
                            // Inline modifiers: `(?i:...)`, `(?-s:...)`.
                            Some('i' | 'm' | 's' | '-') => {
                                while self.next().is_some_and(|c| c != ':') {}
                            }
                            _ => return self.fail("Invalid group"),
                        }
                    }
                    let slot = capture.then(|| {
                        self.groups += 1;
                        self.groups
                    });
                    let inner = self.parse_alternation(depth + 1)?;
                    if self.next() != Some(')') {
                        return self.fail("Unterminated group");
                    }
                    match look {
                        Some((ahead, negated)) => Atom::Look {
                            scan: if ahead { self.look_scan(&inner) } else { None },
                            branches: inner,
                            ahead,
                            negated,
                        },
                        None => Atom::Group(inner, slot),
                    }
                }
                '[' => Atom::Char(self.parse_char_class(0)?),
                '\\' => self.parse_escape_atom()?,
                '*' | '+' | '?' => return self.fail("Nothing to repeat"),
                _ => {
                    self.next();
                    Atom::Char(CharMatcher::Literal(ch))
                }
            };
            let (min, max, lazy) = self.parse_quantifier();
            nodes.push(Node {
                atom,
                min,
                max,
                lazy,
            });
        }
        merge_surrogate_pairs(&mut nodes);
        Ok(nodes)
    }

    fn parse_escape_atom(&mut self) -> Result<Atom, ()> {
        self.next(); // consume '\'
        let Some(ch) = self.next() else {
            return Ok(Atom::Char(CharMatcher::Literal('\\')));
        };
        Ok(match ch {
            'd' => Atom::Char(CharMatcher::Digit(false)),
            'D' => Atom::Char(CharMatcher::Digit(true)),
            'w' => Atom::Char(CharMatcher::Word(false)),
            'W' => Atom::Char(CharMatcher::Word(true)),
            's' => Atom::Char(CharMatcher::Space(false)),
            'S' => Atom::Char(CharMatcher::Space(true)),
            'b' => Atom::WordBoundary(false),
            'B' => Atom::WordBoundary(true),
            'n' => Atom::Char(CharMatcher::Literal('\n')),
            'r' => Atom::Char(CharMatcher::Literal('\r')),
            't' => Atom::Char(CharMatcher::Literal('\t')),
            'f' => Atom::Char(CharMatcher::Literal('\x0C')),
            'v' => Atom::Char(CharMatcher::Literal('\x0B')),
            '0' => Atom::Char(CharMatcher::Literal(self.numeric_escape(ch)?)),
            '1'..='9' => {
                let after_first = self.pos;
                let mut slot = ch.to_digit(10).unwrap_or(0) as usize;
                while let Some(d) = self.peek().and_then(|c| c.to_digit(10)) {
                    self.next();
                    slot = slot.saturating_mul(10).saturating_add(d as usize);
                }
                if slot <= self.total_groups {
                    Atom::Backref(slot)
                } else {
                    self.pos = after_first;
                    Atom::Char(CharMatcher::Literal(self.numeric_escape(ch)?))
                }
            }
            'k' if self.peek() == Some('<') => {
                self.next();
                let mut name = String::new();
                while let Some(nc) = self.next() {
                    if nc == '>' {
                        break;
                    }
                    name.push(nc);
                }
                match self.group_names.iter().find(|(n, _)| *n == name) {
                    Some((_, slot)) => Atom::Backref(*slot),
                    None => Atom::Char(CharMatcher::Literal('k')),
                }
            }
            'p' | 'P' if self.flags.unicode => match self.parse_property() {
                Some(property) => Atom::Char(CharMatcher::Property(property, ch == 'P')),
                None => return self.fail("Invalid property name"),
            },
            'x' | 'u' | 'c' => match self.parse_code_escape(ch) {
                Some(code) => Atom::Char(match char::from_u32(code) {
                    Some(c) => CharMatcher::Literal(c),
                    None => CharMatcher::Class {
                        negated: false,
                        items: vec![ClassItem::Surrogates(code, code)],
                    },
                }),
                None => Atom::Char(CharMatcher::Literal(ch)),
            },
            other => Atom::Char(CharMatcher::Literal(other)),
        })
    }

    /// Annex B numeric escapes in classes and outside them when no capture
    /// corresponds to the decimal number. Consume at most one byte of octal.
    fn numeric_escape(&mut self, first: char) -> Result<char, ()> {
        if self.flags.unicode {
            if first == '0' && !self.peek().is_some_and(|c| c.is_ascii_digit()) {
                return Ok('\0');
            }
            return self.fail("Invalid decimal escape");
        }
        let Some(mut code) = first.to_digit(8) else {
            return Ok(first);
        };
        let remaining = if code < 4 { 2 } else { 1 };
        for _ in 0..remaining {
            let Some(digit) = self.peek().and_then(|c| c.to_digit(8)) else {
                break;
            };
            self.next();
            code = code * 8 + digit;
        }
        Ok(char::from(code as u8))
    }

    /// Reads `count` hexadecimal digits at the cursor, or leaves it in place.
    fn parse_hex(&mut self, count: usize) -> Option<u32> {
        let digits = self.chars.get(self.pos..self.pos + count)?;
        let mut code = 0u32;
        for digit in digits {
            code = code * 16 + digit.to_digit(16)?;
        }
        self.pos += count;
        Some(code)
    }

    /// The code point of `\xHH`, `\uHHHH` (joining a surrogate pair), `\u{H...}` or `\cX`,
    /// with the cursor after the escape letter `kind`.
    fn parse_code_escape(&mut self, kind: char) -> Option<u32> {
        match kind {
            'x' => self.parse_hex(2),
            'c' => {
                let letter = self.peek().filter(char::is_ascii_alphabetic)?;
                self.next();
                Some(letter as u32 % 32)
            }
            _ => {
                if self.flags.unicode && self.peek() == Some('{') {
                    let close = self.chars[self.pos..].iter().position(|&c| c == '}')?;
                    let digits: String =
                        self.chars[self.pos + 1..self.pos + close].iter().collect();
                    let code = u32::from_str_radix(&digits, 16).ok()?;
                    self.pos += close + 1;
                    return Some(code);
                }
                let code = self.parse_hex(4)?;
                if (0xD800..0xDC00).contains(&code)
                    && self.chars.get(self.pos) == Some(&'\\')
                    && self.chars.get(self.pos + 1) == Some(&'u')
                {
                    let saved = self.pos;
                    self.pos += 2;
                    if let Some(low) = self
                        .parse_hex(4)
                        .filter(|low| (0xDC00..0xE000).contains(low))
                    {
                        return Some(0x1_0000 + ((code - 0xD800) << 10) + (low - 0xDC00));
                    }
                    self.pos = saved;
                }
                Some(code)
            }
        }
    }

    /// `{Name}` or `{Name=Value}` after `\p`.
    fn parse_property(&mut self) -> Option<UnicodeProperty> {
        if self.peek() != Some('{') {
            return None;
        }
        let close = self.chars[self.pos..].iter().position(|&c| c == '}')?;
        let name: String = self.chars[self.pos + 1..self.pos + close].iter().collect();
        self.pos += close + 1;
        UnicodeProperty::parse(&name)
    }

    fn parse_char_class(&mut self, depth: usize) -> Result<CharMatcher, ()> {
        if depth > MAX_GROUP_NESTING {
            return Err(());
        }
        self.next(); // consume '['
        let negated = if self.peek() == Some('^') {
            self.next();
            true
        } else {
            false
        };
        let mut items = Vec::new();
        while let Some(ch) = self.peek() {
            if ch == ']' {
                self.next();
                return Ok(CharMatcher::Class { negated, items });
            }
            let first = self.parse_class_atom(depth)?;
            if self.peek() == Some('-')
                && self.chars.get(self.pos + 1).is_some_and(|&c| c != ']')
                && class_item_bounds(&first).is_some()
            {
                self.next(); // consume '-'
                let second = self.parse_class_atom(depth)?;
                match (class_item_bounds(&first), class_item_bounds(&second)) {
                    (Some(low), Some(high)) if low <= high => push_range(&mut items, low, high),
                    (Some(_), Some(_)) => {
                        return self.fail("Range out of order in character class")
                    }
                    _ => items.extend([first, ClassItem::Single('-'), second]),
                }
                continue;
            }
            items.push(first);
        }
        self.fail("Unterminated character class")
    }

    fn parse_class_atom(&mut self, depth: usize) -> Result<ClassItem, ()> {
        let Some(ch) = self.next() else {
            return self.fail("Unterminated character class");
        };
        if ch == '[' && self.flags.unicode_sets {
            self.pos -= 1;
            return Ok(ClassItem::Nested(Box::new(
                self.parse_char_class(depth + 1)?,
            )));
        }
        if ch != '\\' {
            return Ok(ClassItem::Single(ch));
        }
        let Some(esc) = self.next() else {
            return self.fail("\\ at end of pattern");
        };
        Ok(match esc {
            'd' => ClassItem::Digit(false),
            'D' => ClassItem::Digit(true),
            'w' => ClassItem::Word(false),
            'W' => ClassItem::Word(true),
            's' => ClassItem::Space(false),
            'S' => ClassItem::Space(true),
            'n' => ClassItem::Single('\n'),
            'r' => ClassItem::Single('\r'),
            't' => ClassItem::Single('\t'),
            'f' => ClassItem::Single('\x0C'),
            'v' => ClassItem::Single('\x0B'),
            'b' => ClassItem::Single('\x08'),
            '0'..='9' => ClassItem::Single(self.numeric_escape(esc)?),
            'p' | 'P' if self.flags.unicode => match self.parse_property() {
                Some(property) => ClassItem::Property(property, esc == 'P'),
                None => return self.fail("Invalid property name in character class"),
            },
            'x' | 'u' | 'c' => match self.parse_code_escape(esc) {
                Some(code) => match char::from_u32(code) {
                    Some(c) => ClassItem::Single(c),
                    None => ClassItem::Surrogates(code, code),
                },
                None => ClassItem::Single(esc),
            },
            other => ClassItem::Single(other),
        })
    }

    fn parse_quantifier(&mut self) -> (usize, Option<usize>, bool) {
        let (min, max) = match self.peek() {
            Some('*') => {
                self.next();
                (0, None)
            }
            Some('+') => {
                self.next();
                (1, None)
            }
            Some('?') => {
                self.next();
                (0, Some(1))
            }
            Some('{') => {
                let saved = self.pos;
                if let Some((lo, hi)) = self.try_parse_brace_quantifier() {
                    (lo, hi)
                } else {
                    self.pos = saved;
                    return (1, Some(1), false);
                }
            }
            _ => return (1, Some(1), false),
        };
        let lazy = if self.peek() == Some('?') {
            self.next();
            true
        } else {
            false
        };
        (min, max, lazy)
    }

    fn try_parse_brace_quantifier(&mut self) -> Option<(usize, Option<usize>)> {
        self.next()?; // '{'
        let lo = self.parse_uint()?;
        match self.peek() {
            Some('}') => {
                self.next();
                Some((lo, Some(lo)))
            }
            Some(',') => {
                self.next();
                if self.peek() == Some('}') {
                    self.next();
                    Some((lo, None))
                } else {
                    let hi = self.parse_uint()?;
                    if self.peek() == Some('}') {
                        self.next();
                        Some((lo, Some(hi.max(lo))))
                    } else {
                        None
                    }
                }
            }
            _ => None,
        }
    }

    fn parse_uint(&mut self) -> Option<usize> {
        let start = self.pos;
        let mut val = 0usize;
        while let Some(ch) = self.peek() {
            if let Some(d) = ch.to_digit(10) {
                self.next();
                val = val.saturating_mul(10).saturating_add(d as usize);
            } else {
                break;
            }
        }
        if self.pos == start {
            None
        } else {
            Some(val)
        }
    }
}

fn is_word_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

/// `\s`: JavaScript white space and line terminators.
fn is_space_char(ch: char) -> bool {
    matches!(
        ch,
        '\t'..='\r'
            | ' '
            | '\u{A0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
            | '\u{FEFF}'
    )
}

fn is_line_terminator(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// The lowercase form used to compare without case, when it is a single character.
fn fold(ch: char) -> char {
    if ch.is_ascii() {
        return ch.to_ascii_lowercase();
    }
    let mut lower = ch.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(one), None) => one,
        _ => ch,
    }
}

fn unfold(ch: char) -> char {
    let mut upper = ch.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(one), None) => one,
        _ => ch,
    }
}

fn char_eq(a: char, b: char, ignore_case: bool) -> bool {
    a == b || (ignore_case && fold(a) == fold(b))
}

/// The UTF-16 surrogates of a character outside the basic plane.
fn surrogates_of(ch: char) -> Option<(u32, u32)> {
    let code = (ch as u32).checked_sub(0x1_0000)?;
    Some((0xD800 + (code >> 10), 0xDC00 + (code & 0x3FF)))
}

fn class_item_matches(item: &ClassItem, ch: char, flags: &Flags) -> bool {
    match item {
        ClassItem::Single(c) => char_eq(ch, *c, flags.ignore_case),
        ClassItem::Range(lo, hi) => {
            let within = |c: char| c >= *lo && c <= *hi;
            within(ch) || (flags.ignore_case && (within(fold(ch)) || within(unfold(ch))))
        }
        ClassItem::Digit(neg) => ch.is_ascii_digit() ^ neg,
        ClassItem::Word(neg) => is_word_char(ch) ^ neg,
        ClassItem::Space(neg) => is_space_char(ch) ^ neg,
        ClassItem::Property(property, neg) => property.contains(ch) ^ neg,
        ClassItem::Surrogates(lo, hi) => surrogates_of(ch)
            .is_some_and(|(high, low)| (*lo..=*hi).contains(&high) || (*lo..=*hi).contains(&low)),
        ClassItem::Nested(inner) => matches_char_matcher(inner, ch, flags),
    }
}

fn matches_char_matcher(matcher: &CharMatcher, ch: char, flags: &Flags) -> bool {
    match matcher {
        CharMatcher::Any => flags.dot_all || !is_line_terminator(ch),
        CharMatcher::Literal(lit) => char_eq(ch, *lit, flags.ignore_case),
        CharMatcher::Digit(neg) => ch.is_ascii_digit() ^ neg,
        CharMatcher::Word(neg) => is_word_char(ch) ^ neg,
        CharMatcher::Space(neg) => is_space_char(ch) ^ neg,
        CharMatcher::Property(property, neg) => property.contains(ch) ^ neg,
        CharMatcher::Class { negated, items } => {
            items.iter().any(|item| class_item_matches(item, ch, flags)) ^ negated
        }
    }
}

#[derive(Clone, Copy)]
struct LookScan {
    start: usize,
    end: usize,
    last_hit: Option<usize>,
}

struct Matcher<'a> {
    text: &'a [char],
    flags: Flags,
    steps_left: usize,
    // Each successful group appends one entry. Backtracking needs only a checkpoint.
    captures: Vec<(usize, usize, usize)>,
    scans: Vec<Option<LookScan>>,
}

impl<'a> Matcher<'a> {
    fn step(&mut self) -> Result<(), ()> {
        if self.steps_left == 0 {
            return Err(());
        }
        self.steps_left -= 1;
        Ok(())
    }

    /// The end of the first way `branches` match at `pos`, leaving that way's captures.
    fn match_branches(&mut self, branches: &[Vec<Node>], pos: usize) -> Result<Option<usize>, ()> {
        self.match_branches_k(branches, pos, &mut |_, end| Ok(Some(end)))
    }

    /// Tries each branch at `pos`, and each way it can match, until `k` accepts an end.
    fn match_branches_k(
        &mut self,
        branches: &[Vec<Node>],
        pos: usize,
        k: Cont<'_, 'a>,
    ) -> Result<Option<usize>, ()> {
        for branch in branches {
            if !self.may_start(branch, pos) {
                continue;
            }
            self.step()?;
            let checkpoint = self.captures.len();
            if let Some(end) = self.match_seq_k(branch, 0, pos, &mut *k)? {
                return Ok(Some(end));
            }
            self.captures.truncate(checkpoint);
        }
        Ok(None)
    }

    /// Whether the first thing `branch` needs is at `pos`: a quick look that spares the full
    /// attempt for most alternatives of a long list.
    fn may_start(&self, branch: &[Node], pos: usize) -> bool {
        match branch.first() {
            Some(Node { atom, min, .. }) if *min > 0 => match atom {
                Atom::Char(matcher) => self
                    .text
                    .get(pos)
                    .is_some_and(|&ch| matches_char_matcher(matcher, ch, &self.flags)),
                Atom::StartAnchor => pos == 0 || self.flags.multiline,
                _ => true,
            },
            _ => true,
        }
    }

    fn match_seq_k(
        &mut self,
        nodes: &[Node],
        idx: usize,
        pos: usize,
        k: Cont<'_, 'a>,
    ) -> Result<Option<usize>, ()> {
        self.step()?;
        let Some(node) = nodes.get(idx) else {
            return k(self, pos);
        };
        self.match_node(node, pos, &mut |m, next| {
            m.match_seq_k(nodes, idx + 1, next, &mut *k)
        })
    }

    /// Matches one node with its quantifier, then hands each possible end to `k`, greedy
    /// ends first (lazy: shortest first).
    fn match_node(
        &mut self,
        node: &Node,
        pos: usize,
        k: Cont<'_, 'a>,
    ) -> Result<Option<usize>, ()> {
        if node.min == 1 && node.max == Some(1) {
            return self.match_atom_k(&node.atom, pos, k);
        }
        if !node.atom.is_simple() {
            return self.repeat_k(node, pos, 0, 0, k);
        }
        // Every consuming simple atom advances exactly one character. All
        // reachable ends form a contiguous range, even on non-ASCII text.
        let max_reps = node
            .max
            .unwrap_or(self.text.len() - pos.min(self.text.len()) + 1);
        let mut first = None;
        let mut cur = pos;
        for rep in 0..=max_reps {
            if rep >= node.min {
                if node.lazy {
                    let checkpoint = self.captures.len();
                    if let Some(end) = k(self, cur)? {
                        return Ok(Some(end));
                    }
                    self.captures.truncate(checkpoint);
                } else {
                    first.get_or_insert(cur);
                }
            }
            if rep == max_reps {
                break;
            }
            let Some(next) = self.match_simple(&node.atom, cur)? else {
                break;
            };
            if next == cur {
                // Zero-width: more repetitions reach nothing new.
                if rep + 1 >= node.min && !node.lazy {
                    first.get_or_insert(cur);
                }
                break;
            }
            cur = next;
        }
        let Some(first) = first else { return Ok(None) };
        for end in (first..=cur).rev() {
            let checkpoint = self.captures.len();
            if let Some(found) = k(self, end)? {
                return Ok(Some(found));
            }
            self.captures.truncate(checkpoint);
        }
        Ok(None)
    }

    /// Repetitions of a group (or other compound atom), with backtracking into earlier
    /// repetitions. Past `MAX_REPEAT_DEPTH` nested repetitions the rest are matched
    /// atomically, as one greedy run, so long inputs cannot exhaust the stack.
    fn repeat_k(
        &mut self,
        node: &Node,
        pos: usize,
        count: usize,
        depth: usize,
        k: Cont<'_, 'a>,
    ) -> Result<Option<usize>, ()> {
        self.step()?;
        if depth >= MAX_REPEAT_DEPTH {
            return self.repeat_atomic(node, pos, count, k);
        }
        let can_repeat = node.max.is_none_or(|max| count < max);
        let checkpoint = self.captures.len();
        if node.lazy && count >= node.min {
            if let Some(end) = k(self, pos)? {
                return Ok(Some(end));
            }
            self.captures.truncate(checkpoint);
        }
        if can_repeat {
            let found = self.match_atom_k(&node.atom, pos, &mut |m, next| {
                if next == pos && count >= node.min {
                    // An empty repetition after the minimum cannot help.
                    return Ok(None);
                }
                m.repeat_k(node, next, count + 1, depth + 1, &mut *k)
            })?;
            if found.is_some() {
                return Ok(found);
            }
            self.captures.truncate(checkpoint);
        }
        if !node.lazy && count >= node.min {
            return k(self, pos);
        }
        Ok(None)
    }

    fn repeat_atomic(
        &mut self,
        node: &Node,
        pos: usize,
        mut count: usize,
        k: Cont<'_, 'a>,
    ) -> Result<Option<usize>, ()> {
        let mut ends = Vec::new();
        let mut cur = pos;
        loop {
            if count >= node.min {
                ends.push((cur, self.captures.len()));
            }
            if node.max.is_some_and(|max| count >= max) {
                break;
            }
            let Some(next) = self.match_atom_k(&node.atom, cur, &mut |_, end| Ok(Some(end)))?
            else {
                break;
            };
            if next == cur {
                break;
            }
            cur = next;
            count += 1;
        }
        if node.lazy {
            ends.reverse();
        }
        for (end, checkpoint) in ends.into_iter().rev() {
            self.captures.truncate(checkpoint.min(self.captures.len()));
            if let Some(found) = k(self, end)? {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    /// For (?=.*suffix), moving the starting position within the same line
    /// removes candidates only on the left. A suffix may itself cross a line
    /// break, so cache its start rather than the end of the match.
    fn scan_lookahead(&mut self, slot: u8, nodes: &[Node], pos: usize) -> Result<bool, ()> {
        let slot = usize::from(slot);
        if let Some(Some(scan)) = self.scans.get(slot) {
            if (scan.start..=scan.end).contains(&pos) {
                return Ok(scan.last_hit.is_some_and(|hit| hit >= pos));
            }
        }
        let mut end = pos;
        while let Some(next) = self.match_simple(&nodes[0].atom, end)? {
            end = next;
        }
        let mut last_hit = None;
        'candidate: for start in (pos..=end).rev() {
            let mut at = start;
            for node in &nodes[1..] {
                let Some(next) = self.match_simple(&node.atom, at)? else {
                    continue 'candidate;
                };
                at = next;
            }
            last_hit = Some(start);
            break;
        }
        if slot >= self.scans.len() {
            self.scans.resize(slot + 1, None);
        }
        self.scans[slot] = Some(LookScan {
            start: pos,
            end,
            last_hit,
        });
        Ok(last_hit.is_some())
    }

    fn match_atom_k(
        &mut self,
        atom: &Atom,
        pos: usize,
        k: Cont<'_, 'a>,
    ) -> Result<Option<usize>, ()> {
        self.step()?;
        match atom {
            Atom::Group(branches, slot) => {
                let slot = *slot;
                self.match_branches_k(branches, pos, &mut |m, end| {
                    if let Some(slot) = slot {
                        m.captures.push((slot, pos, end));
                    }
                    let found = k(m, end)?;
                    if found.is_none() && slot.is_some() {
                        m.captures.pop();
                    }
                    Ok(found)
                })
            }
            Atom::Look {
                branches,
                ahead,
                negated,
                scan,
            } => {
                let checkpoint = self.captures.len();
                let matched = if let Some(slot) = scan {
                    self.scan_lookahead(*slot, &branches[0], pos)?
                } else if *ahead {
                    self.match_branches(branches, pos)?.is_some()
                } else {
                    let mut found = false;
                    // Branches that all match one length can only start at one place.
                    let first = match fixed_width(branches) {
                        Some(width) if width > pos => pos + 1,
                        Some(width) => pos - width,
                        None => 0,
                    };
                    let last = fixed_width(branches).map_or(pos, |width| pos.saturating_sub(width));
                    for start in (first..=last).rev() {
                        let hit = self.match_branches_k(branches, start, &mut |_, end| {
                            Ok((end == pos).then_some(end))
                        })?;
                        if hit.is_some() {
                            found = true;
                            break;
                        }
                    }
                    found
                };
                if matched == *negated {
                    self.captures.truncate(checkpoint);
                    return Ok(None);
                }
                if *negated {
                    self.captures.truncate(checkpoint);
                }
                let found = k(self, pos)?;
                if found.is_none() {
                    self.captures.truncate(checkpoint);
                }
                Ok(found)
            }
            Atom::Backref(slot) => {
                let span = self
                    .captures
                    .iter()
                    .rev()
                    .find(|(s, _, _)| s == slot)
                    .map(|&(_, from, to)| (from, to));
                let Some((from, to)) = span else {
                    // A group that did not take part matches the empty string.
                    return k(self, pos);
                };
                let len = to - from;
                if pos + len > self.text.len() {
                    return Ok(None);
                }
                let same = (0..len).all(|i| {
                    let (a, b) = (self.text[from + i], self.text[pos + i]);
                    a == b || (self.flags.ignore_case && a.to_lowercase().eq(b.to_lowercase()))
                });
                if same {
                    k(self, pos + len)
                } else {
                    Ok(None)
                }
            }
            simple => match self.match_simple(simple, pos)? {
                Some(next) => k(self, next),
                None => Ok(None),
            },
        }
    }

    /// Single-character and zero-width atoms.
    fn match_simple(&mut self, atom: &Atom, pos: usize) -> Result<Option<usize>, ()> {
        self.step()?;
        match atom {
            Atom::Char(cm) => {
                let Some(&ch) = self.text.get(pos) else {
                    return Ok(None);
                };
                if matches_char_matcher(cm, ch, &self.flags) {
                    Ok(Some(pos + 1))
                } else {
                    Ok(None)
                }
            }
            Atom::StartAnchor => {
                let ok =
                    pos == 0 || (self.flags.multiline && is_line_terminator(self.text[pos - 1]));
                Ok(ok.then_some(pos))
            }
            Atom::EndAnchor => {
                let ok = pos == self.text.len()
                    || (self.flags.multiline
                        && self.text.get(pos).is_some_and(|&c| is_line_terminator(c)));
                Ok(ok.then_some(pos))
            }
            Atom::WordBoundary(negated) => {
                let left_word = pos > 0 && is_word_char(self.text[pos - 1]);
                let right_word = pos < self.text.len() && is_word_char(self.text[pos]);
                let is_boundary = left_word != right_word;
                Ok((is_boundary ^ negated).then_some(pos))
            }
            Atom::Group(..) | Atom::Look { .. } | Atom::Backref(_) => Ok(None),
        }
    }
}

/// What to do with the end position of a successful match of the pattern so far.
type Cont<'c, 'a> = &'c mut dyn FnMut(&mut Matcher<'a>, usize) -> Result<Option<usize>, ()>;

/// Nested repetitions of one group that may still be backtracked into.
const MAX_REPEAT_DEPTH: usize = 256;

/// The number of characters every way to match `branches` takes, when there is only one.
fn fixed_width(branches: &[Vec<Node>]) -> Option<usize> {
    let mut common = None;
    for branch in branches {
        let mut width = 0usize;
        for node in branch {
            let atom = match &node.atom {
                Atom::Char(_) => 1,
                Atom::StartAnchor | Atom::EndAnchor | Atom::WordBoundary(_) | Atom::Look { .. } => {
                    0
                }
                Atom::Group(inner, _) => fixed_width(inner)?,
                Atom::Backref(_) => return None,
            };
            if node.max != Some(node.min) {
                return None;
            }
            width = width.saturating_add(atom.saturating_mul(node.min));
        }
        if common.is_some_and(|known| known != width) {
            return None;
        }
        common = Some(width);
    }
    common
}

/// Capture spans of one regex match: slot 0 is the whole match, then each group in order.
pub(crate) type CaptureSpans = Vec<Option<(usize, usize)>>;

/// The names of a pattern's named groups, with their group numbers.
pub(crate) type GroupNames = Vec<(String, usize)>;

/// Why a regular expression call failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RegexError {
    /// The pattern or its flags are not valid: a `SyntaxError`.
    Syntax(&'static str),
    /// The match ran out of its step budget.
    Budget,
}

/// A parsed pattern.
#[derive(Debug)]
struct Compiled {
    branches: Vec<Vec<Node>>,
    groups: usize,
    group_names: GroupNames,
    flags: Flags,
}

type CompiledResult = Result<Rc<Compiled>, RegexError>;

thread_local! {
    static PATTERNS: RefCell<HashMap<(String, String), CompiledResult>> =
        RefCell::new(HashMap::new());
    /// The last long subject, decoded. Tokenizers run many searches over one text.
    static SUBJECT: RefCell<Option<(String, Rc<[char]>)>> = const { RefCell::new(None) };
}

fn compile(pattern: &str, flags: &str) -> CompiledResult {
    let key = (pattern.to_owned(), flags.to_owned());
    if let Some(found) = PATTERNS.with(|cache| cache.borrow().get(&key).cloned()) {
        return found;
    }
    let compiled = compile_uncached(pattern, flags);
    PATTERNS.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() >= MAX_CACHED_PATTERNS {
            cache.clear();
        }
        cache.insert(key, compiled.clone());
    });
    compiled
}

fn compile_uncached(pattern: &str, raw_flags: &str) -> CompiledResult {
    let known = |c: char| "dgimsuvy".contains(c);
    if raw_flags
        .chars()
        .enumerate()
        .any(|(at, c)| !known(c) || raw_flags.chars().take(at).any(|seen| seen == c))
    {
        return Err(RegexError::Syntax("Invalid flags"));
    }
    let flags = Flags::parse(raw_flags);
    let mut parser = Parser::new(pattern, flags.clone());
    let branches = parser.parse_alternation(0).and_then(|branches| {
        if parser.pos < parser.chars.len() {
            parser.fail("Unmatched ')'")
        } else {
            Ok(branches)
        }
    });
    match branches {
        Ok(branches) => Ok(Rc::new(Compiled {
            branches,
            groups: parser.groups,
            group_names: parser.group_names,
            flags,
        })),
        Err(()) => Err(RegexError::Syntax(
            parser.error.unwrap_or("Regular expression too large"),
        )),
    }
}

fn decode(text: &str) -> Rc<[char]> {
    if text.len() < MIN_CACHED_SUBJECT {
        return text.chars().collect();
    }
    SUBJECT.with(|slot| {
        let mut slot = slot.borrow_mut();
        if let Some((cached, chars)) = slot.as_ref() {
            if cached == text {
                return chars.clone();
            }
        }
        let chars: Rc<[char]> = text.chars().collect();
        *slot = Some((text.to_owned(), chars.clone()));
        chars
    })
}

/// Checks that `pattern` and `flags` make a valid regular expression.
pub(crate) fn regex_validate(pattern: &str, flags: &str) -> Result<(), RegexError> {
    compile(pattern, flags).map(|_| ())
}

/// The named groups of `pattern`, in the order they appear.
pub(crate) fn regex_group_names(pattern: &str, flags: &str) -> GroupNames {
    compile(pattern, flags)
        .map(|compiled| compiled.group_names.clone())
        .unwrap_or_default()
}

/// Count captures before parsing so even forward references take precedence over octal.
fn scan_groups(chars: &[char], unicode_sets: bool) -> (GroupNames, usize) {
    let mut names = Vec::new();
    let mut groups = 0usize;
    let mut depth = 0usize;
    let mut at = 0usize;
    while let Some(&ch) = chars.get(at) {
        match ch {
            '\\' => at += 1,
            '[' if depth == 0 || unicode_sets => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            '(' if depth == 0 => {
                if chars.get(at + 1) != Some(&'?') {
                    groups += 1;
                } else if chars.get(at + 2) == Some(&'<')
                    && !matches!(chars.get(at + 3), Some('=' | '!'))
                {
                    groups += 1;
                    let name = chars
                        .iter()
                        .skip(at + 3)
                        .take_while(|&&c| c != '>')
                        .collect();
                    names.push((name, groups));
                }
            }
            _ => {}
        }
        at += 1;
    }
    (names, groups)
}

/// The code point a class item stands for, when it can bound a range.
fn class_item_bounds(item: &ClassItem) -> Option<u32> {
    match item {
        ClassItem::Single(c) => Some(*c as u32),
        ClassItem::Surrogates(lo, hi) if lo == hi => Some(*lo),
        _ => None,
    }
}

/// Adds the code points `low..=high`. A range that starts or ends at a surrogate code unit
/// covers surrogates; one that only passes over them (`\0-￿`) does not need to.
fn push_range(items: &mut Vec<ClassItem>, low: u32, high: u32) {
    let is_surrogate = |code: u32| (0xD800..0xE000).contains(&code);
    if is_surrogate(low) || is_surrogate(high) {
        items.push(ClassItem::Surrogates(low.max(0xD800), high.min(0xDFFF)));
    }
    for (lo, hi) in [(low, high.min(0xD7FF)), (low.max(0xE000), high)] {
        if lo <= hi {
            if let (Some(lo), Some(hi)) = (char::from_u32(lo), char::from_u32(hi)) {
                items.push(ClassItem::Range(lo, hi));
            }
        }
    }
}

/// The surrogate ranges of a node that matches surrogate code units only.
fn surrogate_ranges(node: &Node) -> Option<Vec<(u32, u32)>> {
    let Atom::Char(CharMatcher::Class {
        negated: false,
        items,
    }) = &node.atom
    else {
        return None;
    };
    items
        .iter()
        .map(|item| match item {
            ClassItem::Surrogates(lo, hi) => Some((*lo, *hi)),
            _ => None,
        })
        .collect()
}

/// Joins `[high surrogates][low surrogates]` into the characters such pairs encode. Patterns
/// written for UTF-16 strings use that form for emoji and other characters outside the basic
/// plane.
fn merge_surrogate_pairs(nodes: &mut Vec<Node>) {
    let mut at = 0usize;
    while at + 1 < nodes.len() {
        let pair = match (
            surrogate_ranges(&nodes[at]),
            surrogate_ranges(&nodes[at + 1]),
        ) {
            (Some(high), Some(low))
                if (nodes[at].min, nodes[at].max) == (1, Some(1))
                    && high.iter().all(|&(_, hi)| hi < 0xDC00)
                    && low.iter().all(|&(lo, _)| lo >= 0xDC00) =>
            {
                Some((high, low))
            }
            _ => None,
        };
        let Some((high, low)) = pair else {
            at += 1;
            continue;
        };
        let start = |unit: u32| 0x1_0000 + ((unit - 0xD800) << 10);
        let mut items = Vec::new();
        for &(from, to) in &high {
            for &(lo, hi) in &low {
                if (lo, hi) == (0xDC00, 0xDFFF) {
                    push_range(&mut items, start(from), start(to) + 0x3FF);
                } else {
                    for unit in from..=to {
                        let base = start(unit);
                        push_range(&mut items, base + (lo - 0xDC00), base + (hi - 0xDC00));
                    }
                }
            }
        }
        let second = nodes.remove(at + 1);
        nodes[at] = Node {
            atom: Atom::Char(CharMatcher::Class {
                negated: false,
                items,
            }),
            ..second
        };
        at += 1;
    }
}

/// Runs `compiled` over the matcher's text, trying each start from `from`.
fn search(
    compiled: &Compiled,
    matcher: &mut Matcher<'_>,
    from: usize,
) -> Result<Option<CaptureSpans>, ()> {
    let text = matcher.text;
    if from > text.len() {
        return Ok(None);
    }
    let last = if compiled.flags.sticky {
        from
    } else {
        text.len()
    };
    // Most patterns start with one required character: skip the starts it rules out.
    let first = match compiled.branches.as_slice() {
        [branch] => branch.first().and_then(|node| match &node.atom {
            Atom::Char(first) if node.min >= 1 => Some(first),
            _ => None,
        }),
        _ => None,
    };
    for start in from..=last {
        if let Some(first) = first {
            let possible = text
                .get(start)
                .is_some_and(|&ch| matches_char_matcher(first, ch, &compiled.flags));
            if !possible {
                continue;
            }
        }
        matcher.captures.clear();
        if let Some(end) = matcher.match_branches(&compiled.branches, start)? {
            let mut groups = vec![None; compiled.groups + 1];
            groups[0] = Some((start, end));
            for &(slot, left, right) in &matcher.captures {
                if let Some(entry) = groups.get_mut(slot) {
                    *entry = Some((left, right));
                }
            }
            return Ok(Some(groups));
        }
    }
    Ok(None)
}

/// Returns the capture spans of the first match at or after character `start_char` (a regex's
/// `lastIndex`); empty when nothing matches.
pub(crate) fn regex_captures_at(
    pattern: &str,
    flags: &str,
    input: &str,
    start_char: usize,
    max_steps: usize,
) -> Result<CaptureSpans, RegexError> {
    let compiled = compile(pattern, flags)?;
    let text = decode(input);
    let mut matcher = Matcher {
        text: &text,
        flags: compiled.flags.clone(),
        steps_left: scaled_budget(max_steps, pattern.len(), text.len()),
        captures: Vec::new(),
        scans: Vec::new(),
    };
    Ok(search(&compiled, &mut matcher, start_char)
        .map_err(|()| RegexError::Budget)?
        .unwrap_or_default())
}

/// Every match a `replace`, `match` or `matchAll` visits from character `from` (all of them
/// with the `g` flag, otherwise the first), as character spans, plus the names of the
/// pattern's named groups. Every match starts with at least the fixed budget, so a long text
/// with many ordinary matches is processed whole.
pub(crate) fn regex_find_matches(
    pattern: &str,
    flags_str: &str,
    haystack: &str,
    from: usize,
    max_steps: usize,
) -> Result<(Vec<CaptureSpans>, GroupNames), RegexError> {
    let compiled = compile(pattern, flags_str)?;
    let text = decode(haystack);
    let mut matcher = Matcher {
        text: &text,
        flags: compiled.flags.clone(),
        steps_left: scaled_budget(max_steps, pattern.len(), text.len()),
        captures: Vec::new(),
        scans: Vec::new(),
    };
    let mut matches = Vec::new();
    let mut cursor = from;
    while cursor <= text.len() {
        let Some(groups) =
            search(&compiled, &mut matcher, cursor).map_err(|()| RegexError::Budget)?
        else {
            break;
        };
        let (start, end) = groups[0].unwrap_or((cursor, cursor));
        matches.push(groups);
        matcher.steps_left = matcher.steps_left.max(max_steps);
        if !compiled.flags.global {
            break;
        }
        cursor = if end > start { end } else { end + 1 };
    }
    Ok((matches, compiled.group_names.clone()))
}

/// Splits `haystack` by `pattern`, as `RegExp.prototype[Symbol.split]` does: an empty match
/// splits between characters, and captured groups are added to the result.
pub(crate) fn regex_split(
    pattern: &str,
    flags_str: &str,
    haystack: &str,
    max_steps: usize,
) -> Result<Vec<Option<String>>, RegexError> {
    let mut flags: String = flags_str.chars().filter(|&c| c != 'y').collect();
    if !flags.contains('g') {
        flags.push('g');
    }
    let (matches, _) = regex_find_matches(pattern, &flags, haystack, 0, max_steps)?;
    let text = decode(haystack);
    if text.is_empty() {
        return Ok(if matches.is_empty() {
            vec![Some(String::new())]
        } else {
            Vec::new()
        });
    }
    let piece = |from: usize, to: usize| Some(text[from..to].iter().collect::<String>());
    let mut out = Vec::new();
    let mut cursor = 0usize;
    for groups in &matches {
        let (start, end) = groups[0].unwrap_or_default();
        // An empty match at the end of the previous piece or of the text splits nothing.
        if start >= text.len() || (end == start && start == cursor) {
            continue;
        }
        out.push(piece(cursor, start));
        out.extend(
            groups
                .iter()
                .skip(1)
                .map(|group| group.and_then(|(from, to)| piece(from, to))),
        );
        cursor = end;
    }
    out.push(piece(cursor, text.len()));
    Ok(out)
}
