#![forbid(unsafe_code)]

//! Fuel-bounded, zero-dependency JavaScript regular expression engine for `lumen-script`.
//!
//! Supports common ECMAScript regex syntax (`^`, `$`, `.`, `\d`/`\D`, `\w`/`\W`, `\s`/`\S`,
//! `\b`/`\B`, character classes `[...]`, `[^...]`, quantifiers `*`, `+`, `?`, `{n,m}` with
//! greedy and lazy modes, grouping `(...)` / `(?:...)`, alternation `|`, and flags `i`, `m`,
//! `s`, `g`) while enforcing a strict step budget to prevent catastrophic backtracking (ReDoS).

/// Default backtracking step budget per match operation.
pub const DEFAULT_REGEX_STEPS: usize = 25_000;

#[derive(Debug, Clone)]
struct Flags {
    ignore_case: bool,
    multiline: bool,
    dot_all: bool,
    global: bool,
}

impl Flags {
    fn parse(raw: &str) -> Self {
        Self {
            ignore_case: raw.contains('i'),
            multiline: raw.contains('m'),
            dot_all: raw.contains('s'),
            global: raw.contains('g'),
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
}

#[derive(Debug, Clone)]
enum Atom {
    Char(CharMatcher),
    StartAnchor,
    EndAnchor,
    WordBoundary(bool),
    Group(Vec<Vec<Node>>, Option<usize>),
}

#[derive(Debug, Clone)]
struct Node {
    atom: Atom,
    min: usize,
    max: Option<usize>,
    lazy: bool,
}

struct Parser<'a> {
    chars: Vec<char>,
    pos: usize,
    groups: usize,
    _marker: std::marker::PhantomData<&'a str>,
}

impl<'a> Parser<'a> {
    fn new(pattern: &'a str) -> Self {
        Self {
            chars: pattern.chars().collect(),
            pos: 0,
            groups: 0,
            _marker: std::marker::PhantomData,
        }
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
        if depth > 32 {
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
                    if self.peek() == Some('?') {
                        self.next();
                        if matches!(self.peek(), Some(':' | '=' | '!')) {
                            self.next();
                        } else if self.peek() == Some('<') {
                            self.next();
                            if matches!(self.peek(), Some('=' | '!')) {
                                self.next();
                            } else {
                                capture = true;
                                while let Some(nc) = self.next() {
                                    if nc == '>' {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    let slot = capture.then(|| {
                        self.groups += 1;
                        self.groups
                    });
                    let inner = self.parse_alternation(depth + 1)?;
                    if self.peek() == Some(')') {
                        self.next();
                    }
                    Atom::Group(inner, slot)
                }
                '[' => Atom::Char(self.parse_char_class()?),
                '\\' => self.parse_escape_atom()?,
                '*' | '+' | '?' => {
                    // Stray quantifier without atom — treat as literal to avoid panicking.
                    self.next();
                    Atom::Char(CharMatcher::Literal(ch))
                }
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
            '0' => Atom::Char(CharMatcher::Literal('\0')),
            'x' => {
                if let Some(c) = self.parse_hex_char(2) {
                    Atom::Char(CharMatcher::Literal(c))
                } else {
                    Atom::Char(CharMatcher::Literal('x'))
                }
            }
            'u' => {
                if let Some(c) = self.parse_hex_char(4) {
                    Atom::Char(CharMatcher::Literal(c))
                } else {
                    Atom::Char(CharMatcher::Literal('u'))
                }
            }
            other => Atom::Char(CharMatcher::Literal(other)),
        })
    }

    fn parse_hex_char(&mut self, count: usize) -> Option<char> {
        if self.pos + count > self.chars.len() {
            return None;
        }
        let hex: String = self.chars[self.pos..self.pos + count].iter().collect();
        let code = u32::from_str_radix(&hex, 16).ok()?;
        let ch = char::from_u32(code)?;
        self.pos += count;
        Some(ch)
    }

    fn parse_char_class(&mut self) -> Result<CharMatcher, ()> {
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
            let first = self.parse_class_atom();
            if self.peek() == Some('-') && self.chars.get(self.pos + 1).copied() != Some(']') {
                if let ClassItem::Single(start_ch) = first {
                    self.next(); // consume '-'
                    let second = self.parse_class_atom();
                    if let ClassItem::Single(end_ch) = second {
                        items.push(ClassItem::Range(start_ch, end_ch));
                    } else {
                        items.push(ClassItem::Single(start_ch));
                        items.push(ClassItem::Single('-'));
                        items.push(second);
                    }
                    continue;
                }
            }
            items.push(first);
        }
        Ok(CharMatcher::Class { negated, items })
    }

    fn parse_class_atom(&mut self) -> ClassItem {
        let Some(ch) = self.next() else {
            return ClassItem::Single('\0');
        };
        if ch != '\\' {
            return ClassItem::Single(ch);
        }
        let Some(esc) = self.next() else {
            return ClassItem::Single('\\');
        };
        match esc {
            'd' => ClassItem::Digit(false),
            'D' => ClassItem::Digit(true),
            'w' => ClassItem::Word(false),
            'W' => ClassItem::Word(true),
            's' => ClassItem::Space(false),
            'S' => ClassItem::Space(true),
            'n' => ClassItem::Single('\n'),
            'r' => ClassItem::Single('\r'),
            't' => ClassItem::Single('\t'),
            '0' => ClassItem::Single('\0'),
            other => ClassItem::Single(other),
        }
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

fn char_eq(a: char, b: char, ignore_case: bool) -> bool {
    if ignore_case {
        a.eq_ignore_ascii_case(&b)
    } else {
        a == b
    }
}

fn matches_char_matcher(matcher: &CharMatcher, ch: char, flags: &Flags) -> bool {
    match matcher {
        CharMatcher::Any => flags.dot_all || (ch != '\n' && ch != '\r'),
        CharMatcher::Literal(lit) => char_eq(ch, *lit, flags.ignore_case),
        CharMatcher::Digit(neg) => ch.is_ascii_digit() ^ neg,
        CharMatcher::Word(neg) => is_word_char(ch) ^ neg,
        CharMatcher::Space(neg) => ch.is_whitespace() ^ neg,
        CharMatcher::Class { negated, items } => {
            let hit = items.iter().any(|item| match item {
                ClassItem::Single(c) => char_eq(ch, *c, flags.ignore_case),
                ClassItem::Range(lo, hi) => {
                    if flags.ignore_case {
                        let c = ch.to_ascii_lowercase();
                        let l = lo.to_ascii_lowercase();
                        let h = hi.to_ascii_lowercase();
                        c >= l && c <= h
                    } else {
                        ch >= *lo && ch <= *hi
                    }
                }
                ClassItem::Digit(neg) => ch.is_ascii_digit() ^ neg,
                ClassItem::Word(neg) => is_word_char(ch) ^ neg,
                ClassItem::Space(neg) => ch.is_whitespace() ^ neg,
            });
            hit ^ negated
        }
    }
}

struct Matcher<'a> {
    text: &'a [char],
    flags: Flags,
    steps_left: usize,
    // Each successful group appends one entry. Backtracking needs only a checkpoint.
    captures: Vec<(usize, usize, usize)>,
}

impl<'a> Matcher<'a> {
    fn step(&mut self) -> Result<(), ()> {
        if self.steps_left == 0 {
            return Err(());
        }
        self.steps_left -= 1;
        Ok(())
    }

    fn match_branches(&mut self, branches: &[Vec<Node>], pos: usize) -> Result<Option<usize>, ()> {
        for branch in branches {
            self.step()?;
            let checkpoint = self.captures.len();
            if let Some(end) = self.match_seq(branch, 0, pos)? {
                return Ok(Some(end));
            }
            self.captures.truncate(checkpoint);
        }
        Ok(None)
    }

    fn match_seq(&mut self, nodes: &[Node], idx: usize, pos: usize) -> Result<Option<usize>, ()> {
        self.step()?;
        if idx >= nodes.len() {
            return Ok(Some(pos));
        }
        let node = &nodes[idx];
        if node.min == 1 && node.max == Some(1) {
            if let Some(next_pos) = self.match_atom(&node.atom, pos)? {
                return self.match_seq(nodes, idx + 1, next_pos);
            }
            return Ok(None);
        }

        // Collect all reachable end positions for this repeated atom (bounded by text.len() + 1).
        let mut positions = Vec::new();
        let mut cur = pos;
        let max_reps = node.max.unwrap_or(self.text.len() - pos + 1);
        for rep in 0..=max_reps {
            if rep >= node.min {
                let checkpoint = self.captures.len();
                if node.lazy {
                    if let Some(end) = self.match_seq(nodes, idx + 1, cur)? {
                        return Ok(Some(end));
                    }
                    self.captures.truncate(checkpoint);
                } else {
                    positions.push((cur, checkpoint));
                }
            }
            if rep == max_reps {
                break;
            }
            let Some(next_cur) = self.match_atom(&node.atom, cur)? else {
                break;
            };
            // Guard against zero-width infinite repetition.
            if next_cur == cur && rep >= node.min {
                break;
            }
            cur = next_cur;
        }

        for (candidate, checkpoint) in positions.into_iter().rev() {
            self.captures.truncate(checkpoint);
            if let Some(end) = self.match_seq(nodes, idx + 1, candidate)? {
                return Ok(Some(end));
            }
        }
        Ok(None)
    }

    fn match_atom(&mut self, atom: &Atom, pos: usize) -> Result<Option<usize>, ()> {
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
                    pos == 0 || (self.flags.multiline && pos > 0 && self.text[pos - 1] == '\n');
                Ok(ok.then_some(pos))
            }
            Atom::EndAnchor => {
                let ok = pos == self.text.len()
                    || (self.flags.multiline && self.text.get(pos) == Some(&'\n'));
                Ok(ok.then_some(pos))
            }
            Atom::WordBoundary(negated) => {
                let left_word = pos > 0 && is_word_char(self.text[pos - 1]);
                let right_word = pos < self.text.len() && is_word_char(self.text[pos]);
                let is_boundary = left_word != right_word;
                Ok((is_boundary ^ negated).then_some(pos))
            }
            Atom::Group(branches, slot) => {
                let result = self.match_branches(branches, pos)?;
                if let (Some(slot), Some(end)) = (slot, result) {
                    self.captures.push((*slot, pos, end));
                }
                Ok(result)
            }
        }
    }
}

/// Finds the first match `(char_start, char_end)` in `haystack` starting at `start_char`.
pub fn regex_find_chars(
    pattern: &str,
    flags_str: &str,
    haystack: &str,
    start_char: usize,
    max_steps: usize,
) -> Result<Option<(usize, usize)>, ()> {
    find_match(pattern, flags_str, haystack, start_char, max_steps, None)
}

pub(crate) fn regex_captures(
    pattern: &str,
    flags: &str,
    input: &str,
    max_steps: usize,
) -> Result<Vec<Option<(usize, usize)>>, ()> {
    let mut groups = Vec::new();
    find_match(pattern, flags, input, 0, max_steps, Some(&mut groups))?;
    Ok(groups)
}

fn find_match(
    pattern: &str,
    flags_str: &str,
    haystack: &str,
    start_char: usize,
    max_steps: usize,
    mut groups: Option<&mut Vec<Option<(usize, usize)>>>,
) -> Result<Option<(usize, usize)>, ()> {
    let flags = Flags::parse(flags_str);
    let mut parser = Parser::new(pattern);
    let branches = parser.parse_alternation(0)?;
    let text: Vec<char> = haystack.chars().collect();
    if start_char > text.len() {
        return Ok(None);
    }
    let mut matcher = Matcher {
        text: &text,
        flags,
        steps_left: max_steps,
        captures: Vec::new(),
    };
    for start in start_char..=text.len() {
        if let Some(end) = matcher.match_branches(&branches, start)? {
            if let Some(groups) = groups.take() {
                if parser.groups > max_steps {
                    return Err(());
                }
                groups.resize(parser.groups + 1, None);
                groups[0] = Some((start, end));
                for (slot, left, right) in matcher.captures {
                    groups[slot] = Some((left, right));
                }
            }
            return Ok(Some((start, end)));
        }
    }
    Ok(None)
}

/// Returns `true` if `pattern` matches anywhere in `haystack`.
pub fn regex_test(
    pattern: &str,
    flags_str: &str,
    haystack: &str,
    max_steps: usize,
) -> Result<bool, ()> {
    Ok(regex_find_chars(pattern, flags_str, haystack, 0, max_steps)?.is_some())
}

/// Returns the first matched substring (or all matches when `g` flag is set).
pub fn regex_match_all(
    pattern: &str,
    flags_str: &str,
    haystack: &str,
    max_steps: usize,
) -> Result<Vec<String>, ()> {
    let flags = Flags::parse(flags_str);
    let text: Vec<char> = haystack.chars().collect();
    let mut out = Vec::new();
    let mut cursor = 0usize;
    let mut budget = max_steps;
    while cursor <= text.len() {
        let Some((s, e)) = regex_find_chars(pattern, flags_str, haystack, cursor, budget)? else {
            break;
        };
        out.push(text[s..e].iter().collect());
        if !flags.global {
            break;
        }
        cursor = if e > s { e } else { s + 1 };
        budget = budget.saturating_sub(16);
        if budget == 0 {
            break;
        }
    }
    Ok(out)
}

/// Replaces the first match (or all matches when `g` flag is set) with `replacement`.
pub fn regex_replace(
    pattern: &str,
    flags_str: &str,
    haystack: &str,
    replacement: &str,
    max_steps: usize,
) -> Result<String, ()> {
    let flags = Flags::parse(flags_str);
    let text: Vec<char> = haystack.chars().collect();
    let mut out = String::with_capacity(haystack.len());
    let mut cursor = 0usize;
    let mut budget = max_steps;
    while cursor <= text.len() {
        let Some((s, e)) = regex_find_chars(pattern, flags_str, haystack, cursor, budget)? else {
            out.extend(&text[cursor..]);
            break;
        };
        out.extend(&text[cursor..s]);
        out.push_str(replacement);
        if !flags.global {
            out.extend(&text[e..]);
            break;
        }
        if e == s {
            if let Some(&ch) = text.get(s) {
                out.push(ch);
            }
            cursor = s + 1;
        } else {
            cursor = e;
        }
        budget = budget.saturating_sub(16);
        if budget == 0 {
            out.extend(&text[cursor.min(text.len())..]);
            break;
        }
    }
    Ok(out)
}

/// Splits `haystack` by `pattern`.
pub fn regex_split(
    pattern: &str,
    flags_str: &str,
    haystack: &str,
    max_steps: usize,
) -> Result<Vec<String>, ()> {
    let text: Vec<char> = haystack.chars().collect();
    let mut out = Vec::new();
    let mut cursor = 0usize;
    let mut budget = max_steps;
    while cursor <= text.len() {
        let Some((s, e)) = regex_find_chars(pattern, flags_str, haystack, cursor, budget)? else {
            out.push(text[cursor..].iter().collect());
            break;
        };
        out.push(text[cursor..s].iter().collect());
        cursor = if e > s { e } else { s + 1 };
        budget = budget.saturating_sub(16);
        if budget == 0 {
            out.push(text[cursor.min(text.len())..].iter().collect());
            break;
        }
    }
    Ok(out)
}
