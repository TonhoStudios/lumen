#![forbid(unsafe_code)]

//! Fuel-bounded, zero-dependency JavaScript regular expression engine for `lumen-script`.
//!
//! Supports common ECMAScript regex syntax (`^`, `$`, `.`, `\d`/`\D`, `\w`/`\W`, `\s`/`\S`,
//! `\b`/`\B`, character classes `[...]`, `[^...]`, quantifiers `*`, `+`, `?`, `{n,m}` with
//! greedy and lazy modes, grouping `(...)` / `(?:...)`, alternation `|`, and flags `i`, `m`,
//! `s`, `g`) while enforcing a strict step budget to prevent catastrophic backtracking (ReDoS).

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

fn scaled_budget(max_steps: usize, text_len: usize) -> usize {
    let quadratic = text_len
        .saturating_mul(text_len)
        .saturating_mul(REGEX_STEPS_PER_SQUARED_CHAR);
    max_steps
        .max(text_len.saturating_mul(REGEX_STEPS_PER_CHAR))
        .max(quadratic)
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
}

impl Flags {
    fn parse(raw: &str) -> Self {
        Self {
            ignore_case: raw.contains('i'),
            multiline: raw.contains('m'),
            dot_all: raw.contains('s'),
            global: raw.contains('g'),
            sticky: raw.contains('y'),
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
    /// `(?=...)`, `(?!...)`, `(?<=...)` and `(?<!...)`.
    Look {
        branches: Vec<Vec<Node>>,
        ahead: bool,
        negated: bool,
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

struct Parser<'a> {
    chars: Vec<char>,
    pos: usize,
    groups: usize,
    /// Names of `(?<name>...)` groups with the capture slot each one fills.
    group_names: Vec<(String, usize)>,
    _marker: std::marker::PhantomData<&'a str>,
}

impl<'a> Parser<'a> {
    fn new(pattern: &'a str) -> Self {
        Self {
            chars: pattern.chars().collect(),
            pos: 0,
            groups: 0,
            group_names: Vec::new(),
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
                                    let mut name = String::new();
                                    while let Some(nc) = self.next() {
                                        if nc == '>' {
                                            break;
                                        }
                                        name.push(nc);
                                    }
                                    self.group_names.push((name, self.groups + 1));
                                }
                            }
                            _ => {}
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
                    match look {
                        Some((ahead, negated)) => Atom::Look {
                            branches: inner,
                            ahead,
                            negated,
                        },
                        None => Atom::Group(inner, slot),
                    }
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
            '1'..='9' => {
                let mut slot = ch.to_digit(10).unwrap_or(0) as usize;
                while let Some(d) = self.peek().and_then(|c| c.to_digit(10)) {
                    self.next();
                    slot = slot.saturating_mul(10).saturating_add(d as usize);
                }
                Atom::Backref(slot)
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
            self.step()?;
            let checkpoint = self.captures.len();
            if let Some(end) = self.match_seq_k(branch, 0, pos, &mut *k)? {
                return Ok(Some(end));
            }
            self.captures.truncate(checkpoint);
        }
        Ok(None)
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
        // A single-character or zero-width atom: its repetitions never need backtracking
        // inside, so the reachable ends are collected without recursion.
        let max_reps = node
            .max
            .unwrap_or(self.text.len() - pos.min(self.text.len()) + 1);
        let mut ends = Vec::new();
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
                    ends.push(cur);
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
                if rep + 1 >= node.min && !node.lazy && !ends.contains(&cur) {
                    ends.push(cur);
                }
                break;
            }
            cur = next;
        }
        for end in ends.into_iter().rev() {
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
            } => {
                let checkpoint = self.captures.len();
                let matched = if *ahead {
                    self.match_branches(branches, pos)?.is_some()
                } else {
                    let mut found = false;
                    for start in (0..=pos).rev() {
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
            Atom::Group(..) | Atom::Look { .. } | Atom::Backref(_) => Ok(None),
        }
    }
}

/// What to do with the end position of a successful match of the pattern so far.
type Cont<'c, 'a> = &'c mut dyn FnMut(&mut Matcher<'a>, usize) -> Result<Option<usize>, ()>;

/// Nested repetitions of one group that may still be backtracked into.
const MAX_REPEAT_DEPTH: usize = 256;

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

/// Returns the capture spans of the first match at or after character `start_char` (a regex's
/// `lastIndex`); empty when nothing matches.
pub(crate) fn regex_captures_at(
    pattern: &str,
    flags: &str,
    input: &str,
    start_char: usize,
    max_steps: usize,
) -> Result<Vec<Option<(usize, usize)>>, ()> {
    let mut groups = Vec::new();
    find_match(
        pattern,
        flags,
        input,
        start_char,
        max_steps,
        Some(&mut groups),
    )?;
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
    let last_start = if flags.sticky { start_char } else { text.len() };
    let mut matcher = Matcher {
        text: &text,
        flags,
        steps_left: scaled_budget(max_steps, text.len()),
        captures: Vec::new(),
    };
    for start in start_char..=last_start {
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

/// Capture spans of one regex match: slot 0 is the whole match, then each group in order.
pub(crate) type CaptureSpans = Vec<Option<(usize, usize)>>;

/// The names of a pattern's named groups, with their group numbers.
pub(crate) type GroupNames = Vec<(String, usize)>;

/// Every match a `replace` visits (all of them with the `g` flag, otherwise the first),
/// as character spans, plus the names of the pattern's named groups.
pub(crate) fn regex_replace_matches(
    pattern: &str,
    flags_str: &str,
    haystack: &str,
    max_steps: usize,
) -> Result<(Vec<CaptureSpans>, GroupNames), ()> {
    let flags = Flags::parse(flags_str);
    let global = flags.global;
    let sticky = flags.sticky;
    let mut parser = Parser::new(pattern);
    let branches = parser.parse_alternation(0)?;
    let text: Vec<char> = haystack.chars().collect();
    let mut matcher = Matcher {
        text: &text,
        flags,
        steps_left: scaled_budget(max_steps, text.len()),
        captures: Vec::new(),
    };
    let mut matches = Vec::new();
    let mut cursor = 0usize;
    while cursor <= text.len() {
        let last_start = if sticky { cursor } else { text.len() };
        let mut found = None;
        for start in cursor..=last_start {
            matcher.captures.clear();
            if let Some(end) = matcher.match_branches(&branches, start)? {
                found = Some((start, end));
                break;
            }
        }
        let Some((start, end)) = found else {
            break;
        };
        let mut groups = vec![None; parser.groups + 1];
        groups[0] = Some((start, end));
        for &(slot, left, right) in &matcher.captures {
            if let Some(entry) = groups.get_mut(slot) {
                *entry = Some((left, right));
            }
        }
        matches.push(groups);
        if !global {
            break;
        }
        cursor = if end > start { end } else { start + 1 };
    }
    Ok((matches, parser.group_names))
}

/// Splits `haystack` by `pattern`.
pub fn regex_split(
    pattern: &str,
    flags_str: &str,
    haystack: &str,
    max_steps: usize,
) -> Result<Vec<Option<String>>, ()> {
    let text: Vec<char> = haystack.chars().collect();
    let mut out = Vec::new();
    let mut cursor = 0usize;
    let mut budget = max_steps;
    while cursor <= text.len() {
        let groups = regex_captures_at(pattern, flags_str, haystack, cursor, budget)?;
        let Some(Some((s, e))) = groups.first().copied() else {
            out.push(Some(text[cursor..].iter().collect()));
            break;
        };
        out.push(Some(text[cursor..s].iter().collect()));
        for cap in groups.iter().skip(1) {
            out.push(cap.map(|(cs, ce)| text[cs..ce].iter().collect()));
        }
        cursor = if e > s { e } else { s + 1 };
        budget = budget.saturating_sub(16);
        if budget == 0 {
            out.push(Some(text[cursor.min(text.len())..].iter().collect()));
            break;
        }
    }
    Ok(out)
}
