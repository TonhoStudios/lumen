#![forbid(unsafe_code)]

//! Bounded JavaScript-subset lexer for `lumen-script`.

use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};

use crate::bigint::BigInt;

/// Lexical token emitted by [`tokenize`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum TokenKind {
    Number(f64),
    BigInt(BigInt),
    Str(String),
    /// Pieces of a template literal: the text with escapes read, then as written.
    TemplateSimple(String, String),
    TemplateStart(String, String),
    TemplateMid(String, String),
    TemplateEnd(String, String),
    Regex(String, String),
    Ident(String),
    /// A private name such as `#count`, kept with its `#`.
    PrivateName(String),

    Let,
    Const,
    Var,
    Function,
    Return,
    If,
    Else,
    Do,
    While,
    For,
    Of,
    In,
    Instanceof,
    Break,
    Continue,
    True,
    False,
    Null,
    Undefined,
    Typeof,
    Void,
    Delete,
    New,
    Try,
    Catch,
    Finally,
    Throw,
    Async,
    Await,
    Yield,
    Switch,
    Case,
    Default,
    Class,
    Extends,
    Super,
    This,

    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Dot,
    DotDotDot,
    Comma,
    Semicolon,
    Colon,
    Question,
    QuestionDot,
    QuestionQuestion,
    Arrow,

    Assign,
    PlusAssign,
    MinusAssign,
    StarAssign,
    StarStar,
    StarStarAssign,
    SlashAssign,
    PercentAssign,
    AmpAssign,
    PipeAssign,
    CaretAssign,
    ShlAssign,
    ShrAssign,
    UShrAssign,
    AndAssign,
    OrAssign,
    NullishAssign,
    EqEq,
    EqEqEq,
    BangEq,
    BangEqEq,
    Lt,
    Le,
    Gt,
    Ge,
    Shl,
    Shr,
    UShr,
    Amp,
    Pipe,
    Caret,
    Tilde,
    AndAnd,
    OrOr,
    Bang,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    PlusPlus,
    MinusMinus,

    Eof,
}

#[derive(Debug, Clone)]
pub(crate) struct Token {
    pub(crate) kind: TokenKind,
    pub(crate) offset: usize,
    /// Whether a line break separates this token from the previous one, which ends
    /// statements such as `return` and keeps a following `++` from applying to this line.
    pub(crate) newline_before: bool,
}

/// Tokenizes `src` after checking `limits.max_script_bytes` and bounding template nesting by
/// `limits.max_script_call_depth`.
pub(crate) fn tokenize(src: &str, limits: &ResourceLimits) -> Result<Vec<Token>, LumenError> {
    if let Err(violation) = check_limit(LimitKind::ScriptBytes, src.len(), limits.max_script_bytes)
    {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            violation.kind.as_str(),
            violation.to_string(),
        ));
    }

    let mut lexer = Lexer {
        src,
        bytes: src.as_bytes(),
        pos: 0,
        limits,
        newline: true,
        groups: Vec::new(),
        closed: Group::default(),
    };
    let mut tokens = Vec::new();
    lexer.lex_into(&mut tokens, 0, false)?;
    tokens.push(Token {
        kind: TokenKind::Eof,
        offset: lexer.bytes.len(),
        newline_before: lexer.newline,
    });
    Ok(tokens)
}

/// What an open `(`, `[` or `{` started, which decides how a `/` after its closing
/// delimiter reads: a division after a value, a regular expression after a statement.
#[derive(Debug, Clone, Copy, Default)]
struct Group {
    /// `{` of an object literal, or any `(` and `[`: what follows it continues a value.
    is_value: bool,
}

struct Lexer<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    limits: &'a ResourceLimits,
    /// Whether a line break was skipped since the last token.
    newline: bool,
    /// Delimiters still open.
    groups: Vec<Group>,
    /// The group the last closing delimiter ended.
    closed: Group,
}

impl<'a> Lexer<'a> {
    /// Lexes tokens into `out`. Inside a template substitution (`in_substitution`), stops
    /// after the `}` that closes the `${`, so regexes, comments, strings and nested templates
    /// in the substitution are read by the same rules as anywhere else.
    fn lex_into(
        &mut self,
        out: &mut Vec<Token>,
        template_depth: usize,
        in_substitution: bool,
    ) -> Result<(), LumenError> {
        let mut brace_depth = 0usize;
        if let Err(violation) = check_limit(
            LimitKind::ScriptCallDepth,
            template_depth,
            self.limits.max_script_call_depth,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }

        while self.pos < self.bytes.len() {
            self.newline = out.is_empty();
            self.skip_whitespace_and_comments()?;
            if self.pos >= self.bytes.len() {
                break;
            }

            let offset = self.pos;
            let b = self.bytes[self.pos];

            if b == b'"' || b == b'\'' {
                let s = self.scan_quoted_string(b)?;
                out.push(Token {
                    kind: TokenKind::Str(s),
                    offset,
                    newline_before: self.newline,
                });
                continue;
            }

            if b == b'`' {
                self.scan_template_literal(out, template_depth)?;
                continue;
            }

            if b.is_ascii_digit()
                || (b == b'.' && self.bytes.get(self.pos + 1).is_some_and(u8::is_ascii_digit))
            {
                let num = self.scan_number()?;
                let mut kind = TokenKind::Number(num);
                // A BigInt literal: `10n`.
                if self.bytes.get(self.pos) == Some(&b'n')
                    && !self
                        .bytes
                        .get(self.pos + 1)
                        .is_some_and(|&c| is_ident_continue(c))
                {
                    let digits = String::from_utf8_lossy(&self.bytes[offset..self.pos]);
                    let value = BigInt::parse(&digits.replace('_', "")).map_err(|err| {
                        record(
                            ErrorTier::Medium,
                            Subsystem::Script,
                            "SCRIPT_SYNTAX_ERROR",
                            format!("invalid BigInt literal at byte {offset}: {err}"),
                        )
                    })?;
                    self.pos += 1;
                    kind = TokenKind::BigInt(value);
                }
                out.push(Token {
                    kind,
                    offset,
                    newline_before: self.newline,
                });
                continue;
            }

            if b == b'#' && offset == 0 && self.bytes.get(1) == Some(&b'!') {
                // Hashbang line (`#!/usr/bin/env node`): a comment at the start of a script.
                while self.pos < self.bytes.len() && !matches!(self.bytes[self.pos], b'\n' | b'\r')
                {
                    self.pos += 1;
                }
                continue;
            }

            if b == b'#'
                && self
                    .bytes
                    .get(self.pos + 1)
                    .is_some_and(|&next| is_ident_start(next) || next == b'\\')
            {
                self.pos += 1;
                let name = self.scan_ident_owned();
                out.push(Token {
                    kind: TokenKind::PrivateName(format!("#{name}")),
                    offset,
                    newline_before: self.newline,
                });
                continue;
            }

            if is_ident_start(b) || (b == b'\\' && self.bytes.get(self.pos + 1) == Some(&b'u')) {
                let ident = self.scan_ident_owned();
                let kind = keyword_or_ident(&ident);
                out.push(Token {
                    kind,
                    offset,
                    newline_before: self.newline,
                });
                continue;
            }

            if b == b'/'
                && !self.bytes[self.pos..].starts_with(b"//")
                && !self.bytes[self.pos..].starts_with(b"/*")
                && self.can_start_regex(out)
            {
                let (pattern, flags) = self.scan_regex_literal()?;
                out.push(Token {
                    kind: TokenKind::Regex(pattern, flags),
                    offset,
                    newline_before: self.newline,
                });
                continue;
            }

            if let Some(tok) = self.scan_punct() {
                match tok {
                    TokenKind::LBrace => brace_depth += 1,
                    TokenKind::RBrace if in_substitution && brace_depth == 0 => return Ok(()),
                    TokenKind::RBrace => brace_depth = brace_depth.saturating_sub(1),
                    _ => {}
                }
                self.track_group(&tok, out);
                out.push(Token {
                    kind: tok,
                    offset,
                    newline_before: self.newline,
                });
                continue;
            }

            if b >= 0x80 {
                let ch = self.src[self.pos..].chars().next().unwrap_or('\u{fffd}');
                if ch.is_alphabetic() || crate::ident_chars::is_id_start_extra(ch) {
                    let ident = self.scan_ident_owned();
                    out.push(Token {
                        kind: keyword_or_ident(&ident),
                        offset,
                        newline_before: self.newline,
                    });
                    continue;
                }
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_SYNTAX_ERROR",
                    format!(
                        "unexpected character '{ch}' (U+{:04X}) at byte {offset}",
                        ch as u32
                    ),
                ));
            }

            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_SYNTAX_ERROR",
                format!("unexpected character '{}' at byte {offset}", b as char),
            ));
        }

        if in_substitution {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_SYNTAX_ERROR",
                format!(
                    "unterminated ${{...}} substitution in template literal at byte {}",
                    self.pos
                ),
            ));
        }
        Ok(())
    }

    fn skip_whitespace_and_comments(&mut self) -> Result<(), LumenError> {
        loop {
            while self.pos < self.bytes.len() {
                let b = self.bytes[self.pos];
                if b.is_ascii_whitespace() || b == 0x0b {
                    self.newline |= matches!(b, b'\n' | b'\r');
                    self.pos += 1;
                } else if b >= 0x80 {
                    let ch = self.src[self.pos..].chars().next().unwrap_or('\0');
                    if is_js_space(ch) {
                        self.newline |= matches!(ch, '\u{2028}' | '\u{2029}');
                        self.pos += ch.len_utf8();
                    } else {
                        break;
                    }
                } else {
                    break;
                }
            }
            let rest = &self.bytes[self.pos..];
            // `<!--` opens a comment anywhere and `-->` at the start of a line: both hide
            // scripts from browsers without scripting, and old pages still carry them.
            if rest.starts_with(b"//")
                || rest.starts_with(b"<!--")
                || (self.newline && rest.starts_with(b"-->"))
            {
                while self.pos < self.bytes.len() && !matches!(self.bytes[self.pos], b'\n' | b'\r')
                {
                    self.pos += 1;
                }
                continue;
            }
            if rest.starts_with(b"/*") {
                self.pos += 2;
                let rest = &self.src[self.pos..];
                if let Some(rel) = rest.find("*/") {
                    self.newline |= rest[..rel].contains(['\n', '\r', '\u{2028}', '\u{2029}']);
                    self.pos += rel + 2;
                    continue;
                }
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_SYNTAX_ERROR",
                    "unterminated block comment in script",
                ));
            }
            break;
        }
        Ok(())
    }

    fn scan_quoted_string(&mut self, quote: u8) -> Result<String, LumenError> {
        let start_offset = self.pos;
        self.pos += 1; // skip opening quote
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == quote {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                self.scan_escape(&mut out).map_err(|err| {
                    record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_SYNTAX_ERROR",
                        format!("{} at byte {}", err.message, self.pos),
                    )
                })?;
                continue;
            }
            if matches!(b, b'\n' | b'\r') {
                break;
            }
            let ch = self.next_char();
            out.push(ch);
        }
        Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_SYNTAX_ERROR",
            format!("unterminated string literal starting at byte {start_offset}"),
        ))
    }

    fn scan_template_literal(
        &mut self,
        out: &mut Vec<Token>,
        template_depth: usize,
    ) -> Result<(), LumenError> {
        let start_offset = self.pos;
        self.pos += 1; // skip opening '`'

        let mut cur_lit = String::new();
        let mut raw_start = self.pos;
        let mut has_expr = false;

        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'`' {
                let raw = template_raw(&self.src[raw_start..self.pos]);
                self.pos += 1;
                let kind = if has_expr {
                    TokenKind::TemplateEnd(cur_lit, raw)
                } else {
                    TokenKind::TemplateSimple(cur_lit, raw)
                };
                out.push(Token {
                    kind,
                    offset: if has_expr { self.pos } else { start_offset },
                    newline_before: self.newline && !has_expr,
                });
                return Ok(());
            }
            if b == b'\\' {
                self.pos += 1;
                let escape = self.pos;
                // Tags such as `String.raw` accept escapes that name no character; they see
                // them as written.
                if self.scan_escape(&mut cur_lit).is_err() {
                    self.pos = escape;
                    cur_lit.push('\\');
                }
                continue;
            }
            if b == b'$' && self.bytes.get(self.pos + 1) == Some(&b'{') {
                let lit = std::mem::take(&mut cur_lit);
                let raw = template_raw(&self.src[raw_start..self.pos]);
                let kind = if has_expr {
                    TokenKind::TemplateMid(lit, raw)
                } else {
                    TokenKind::TemplateStart(lit, raw)
                };
                out.push(Token {
                    kind,
                    offset: if has_expr { self.pos } else { start_offset },
                    newline_before: self.newline && !has_expr,
                });
                has_expr = true;
                self.pos += 2; // skip "${"
                self.lex_into(out, template_depth + 1, true)?;
                raw_start = self.pos;
                continue;
            }
            match self.next_char() {
                '\r' => {
                    if self.bytes.get(self.pos) == Some(&b'\n') {
                        self.pos += 1;
                    }
                    cur_lit.push('\n');
                }
                ch => cur_lit.push(ch),
            }
        }

        Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_SYNTAX_ERROR",
            format!("unterminated template literal starting at byte {start_offset}"),
        ))
    }

    fn scan_escape(&mut self, out: &mut String) -> Result<(), LumenError> {
        if self.pos >= self.bytes.len() {
            return Err(LumenError::new(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_SYNTAX_ERROR",
                "dangling escape sequence in string literal",
            ));
        }
        let ch = self.next_char();
        match ch {
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            '\\' => out.push('\\'),
            '\'' => out.push('\''),
            '"' => out.push('"'),
            '`' => out.push('`'),
            // `\0` is NUL; more octal digits name a character in sloppy scripts (`\033`).
            '0'..='7' => {
                let mut code = ch as u32 - '0' as u32;
                for _ in 0..2 {
                    match self.bytes.get(self.pos) {
                        Some(&b @ b'0'..=b'7') if code * 8 + u32::from(b - b'0') <= 0xff => {
                            code = code * 8 + u32::from(b - b'0');
                            self.pos += 1;
                        }
                        _ => break,
                    }
                }
                out.push(char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER));
            }
            'b' => out.push('\u{8}'),
            'f' => out.push('\u{c}'),
            'v' => out.push('\u{b}'),
            '\n' | '\u{2028}' | '\u{2029}' => {}
            '\r' => {
                if self.bytes.get(self.pos) == Some(&b'\n') {
                    self.pos += 1;
                }
            }
            'x' => out.push(self.hex_escape(2)? as u8 as char),
            'u' => {
                let mut code = if self.bytes.get(self.pos) == Some(&b'{') {
                    self.pos += 1;
                    let digits = self.bytes[self.pos..]
                        .iter()
                        .take_while(|b| b.is_ascii_hexdigit())
                        .count();
                    let value = self.hex_escape(digits)?;
                    if value > 0x10ffff || self.bytes.get(self.pos) != Some(&b'}') {
                        return Err(invalid_escape());
                    }
                    self.pos += 1;
                    value
                } else {
                    self.hex_escape(4)?
                };
                // Combine escaped UTF-16 pairs before converting to Rust's scalar strings.
                if (0xd800..=0xdbff).contains(&code)
                    && self.src[self.pos..].starts_with("\\u")
                    && self.bytes.get(self.pos + 2) != Some(&b'{')
                {
                    let saved = self.pos;
                    self.pos += 2;
                    let low = self.hex_escape(4)?;
                    if (0xdc00..=0xdfff).contains(&low) {
                        code = 0x10000 + ((code - 0xd800) << 10) + low - 0xdc00;
                    } else {
                        self.pos = saved;
                    }
                }
                out.push(char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER));
            }
            other => out.push(other),
        }
        Ok(())
    }

    fn hex_escape(&mut self, digits: usize) -> Result<u32, LumenError> {
        let end = self.pos.saturating_add(digits);
        let hex = self.src.get(self.pos..end).ok_or_else(invalid_escape)?;
        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid_escape());
        }
        let value = u32::from_str_radix(hex, 16).map_err(|_| invalid_escape())?;
        self.pos = end;
        Ok(value)
    }

    fn scan_number(&mut self) -> Result<f64, LumenError> {
        let start = self.pos;
        let rest = &self.bytes[start..];
        let radix = match (rest.first(), rest.get(1)) {
            (Some(b'0'), Some(b'x' | b'X')) => Some((16, "hex")),
            (Some(b'0'), Some(b'o' | b'O')) => Some((8, "octal")),
            (Some(b'0'), Some(b'b' | b'B')) => Some((2, "binary")),
            _ => None,
        };
        if let Some((radix, name)) = radix {
            self.pos += 2;
            let digits = self.scan_digits(radix);
            if digits.is_empty() {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_SYNTAX_ERROR",
                    format!("invalid {name} literal at byte {start}"),
                ));
            }
            return Ok(radix_value(&digits, radix));
        }

        let mut text = self.scan_digits(10);
        // `017` is octal in sloppy scripts, while `08` and `09` stay decimal.
        if text.len() > 1
            && text.starts_with('0')
            && text.bytes().all(|b| (b'0'..b'8').contains(&b))
        {
            return Ok(radix_value(&text, 8));
        }
        if self.bytes.get(self.pos) == Some(&b'.') {
            // The first dot always belongs to the literal: `1..toString()` reads a member of
            // `1.`.
            self.pos += 1;
            text.push('.');
            let fraction = self.scan_digits(10);
            if text == "." {
                text.insert(0, '0');
            }
            text.push_str(if fraction.is_empty() { "0" } else { &fraction });
        }
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            let exp_pos = self.pos;
            self.pos += 1;
            let mut exponent = String::from("e");
            if let Some(&sign @ (b'+' | b'-')) = self.bytes.get(self.pos) {
                exponent.push(sign as char);
                self.pos += 1;
            }
            let digits = self.scan_digits(10);
            if digits.is_empty() {
                self.pos = exp_pos;
            } else {
                text.push_str(&exponent);
                text.push_str(&digits);
            }
        }
        text.parse::<f64>().map_err(|_| {
            record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_SYNTAX_ERROR",
                format!("invalid number literal '{text}' at byte {start}"),
            )
        })
    }

    /// Reads digits of `radix`, dropping the `_` separators between them (`1_000`).
    fn scan_digits(&mut self, radix: u32) -> String {
        let mut digits = String::new();
        while let Some(&b) = self.bytes.get(self.pos) {
            let is_digit = |b: u8| char::from(b).is_digit(radix);
            if is_digit(b) {
                digits.push(b as char);
            } else if b != b'_'
                || digits.is_empty()
                || !self.bytes.get(self.pos + 1).is_some_and(|&b| is_digit(b))
            {
                break;
            }
            self.pos += 1;
        }
        digits
    }

    fn scan_ident_owned(&mut self) -> String {
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'\\' && self.bytes.get(self.pos + 1) == Some(&b'u') {
                self.pos += 2;
                if self.pos < self.bytes.len() && self.bytes[self.pos] == b'{' {
                    self.pos += 1;
                    let hex_start = self.pos;
                    while self.pos < self.bytes.len() && self.bytes[self.pos] != b'}' {
                        self.pos += 1;
                    }
                    let hex = &self.src[hex_start..self.pos];
                    if self.pos < self.bytes.len() {
                        self.pos += 1; // '}'
                    }
                    if let Ok(code) = u32::from_str_radix(hex, 16) {
                        if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                        }
                    }
                } else if self.pos + 4 <= self.bytes.len() {
                    let hex = &self.src[self.pos..self.pos + 4];
                    if let Ok(code) = u32::from_str_radix(hex, 16) {
                        if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                            self.pos += 4;
                            continue;
                        }
                    }
                    out.push('u');
                }
            } else if is_ident_continue(b) {
                out.push(b as char);
                self.pos += 1;
            } else if b >= 0x80 {
                let ch = self.src[self.pos..].chars().next().unwrap_or('\0');
                // ID_Continue beyond ASCII, plus ZWNJ/ZWJ.
                if crate::ident_chars::is_id_continue(ch) {
                    out.push(ch);
                    self.pos += ch.len_utf8();
                } else {
                    break;
                }
            } else {
                break;
            }
        }
        out
    }

    fn scan_regex_literal(&mut self) -> Result<(String, String), LumenError> {
        let start_offset = self.pos;
        self.pos += 1; // opening '/'
        let mut pattern = String::new();
        let mut in_class = false;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'\n' || b == b'\r' {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_SYNTAX_ERROR",
                    format!("unterminated regular expression starting at byte {start_offset}"),
                ));
            }
            if b == b'\\' {
                pattern.push('\\');
                self.pos += 1;
                if self.pos < self.bytes.len() {
                    pattern.push(self.next_char());
                }
                continue;
            }
            if b == b'[' {
                in_class = true;
                pattern.push('[');
                self.pos += 1;
                continue;
            }
            if b == b']' && in_class {
                in_class = false;
                pattern.push(']');
                self.pos += 1;
                continue;
            }
            if b == b'/' && !in_class {
                self.pos += 1; // closing '/'
                let mut flags = String::new();
                while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_alphabetic() {
                    flags.push(self.bytes[self.pos] as char);
                    self.pos += 1;
                }
                return Ok((pattern, flags));
            }
            pattern.push(self.next_char());
        }
        Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_SYNTAX_ERROR",
            format!("unterminated regular expression starting at byte {start_offset}"),
        ))
    }

    fn scan_punct(&mut self) -> Option<TokenKind> {
        let rest = &self.bytes[self.pos..];
        let (len, kind) = if rest.starts_with(b">>>=") {
            (4, TokenKind::UShrAssign)
        } else if rest.starts_with(b"...") {
            (3, TokenKind::DotDotDot)
        } else if rest.starts_with(b"===") {
            (3, TokenKind::EqEqEq)
        } else if rest.starts_with(b"!==") {
            (3, TokenKind::BangEqEq)
        } else if rest.starts_with(b">>>") {
            (3, TokenKind::UShr)
        } else if rest.starts_with(b"<<=") {
            (3, TokenKind::ShlAssign)
        } else if rest.starts_with(b">>=") {
            (3, TokenKind::ShrAssign)
        } else if rest.starts_with(b"&&=") {
            (3, TokenKind::AndAssign)
        } else if rest.starts_with(b"||=") {
            (3, TokenKind::OrAssign)
        } else if rest.starts_with(b"??=") {
            (3, TokenKind::NullishAssign)
        } else if rest.starts_with(b"??") {
            (2, TokenKind::QuestionQuestion)
        } else if rest.starts_with(b"?.") && rest.get(2).is_none_or(|b| !b.is_ascii_digit()) {
            (2, TokenKind::QuestionDot)
        } else if rest.starts_with(b"==") {
            (2, TokenKind::EqEq)
        } else if rest.starts_with(b"!=") {
            (2, TokenKind::BangEq)
        } else if rest.starts_with(b"<=") {
            (2, TokenKind::Le)
        } else if rest.starts_with(b">=") {
            (2, TokenKind::Ge)
        } else if rest.starts_with(b"<<") {
            (2, TokenKind::Shl)
        } else if rest.starts_with(b">>") {
            (2, TokenKind::Shr)
        } else if rest.starts_with(b"&&") {
            (2, TokenKind::AndAnd)
        } else if rest.starts_with(b"||") {
            (2, TokenKind::OrOr)
        } else if rest.starts_with(b"=>") {
            (2, TokenKind::Arrow)
        } else if rest.starts_with(b"++") {
            (2, TokenKind::PlusPlus)
        } else if rest.starts_with(b"--") {
            (2, TokenKind::MinusMinus)
        } else if rest.starts_with(b"+=") {
            (2, TokenKind::PlusAssign)
        } else if rest.starts_with(b"-=") {
            (2, TokenKind::MinusAssign)
        } else if rest.starts_with(b"**=") {
            (3, TokenKind::StarStarAssign)
        } else if rest.starts_with(b"**") {
            (2, TokenKind::StarStar)
        } else if rest.starts_with(b"*=") {
            (2, TokenKind::StarAssign)
        } else if rest.starts_with(b"/=") {
            (2, TokenKind::SlashAssign)
        } else if rest.starts_with(b"%=") {
            (2, TokenKind::PercentAssign)
        } else if rest.starts_with(b"&=") {
            (2, TokenKind::AmpAssign)
        } else if rest.starts_with(b"|=") {
            (2, TokenKind::PipeAssign)
        } else if rest.starts_with(b"^=") {
            (2, TokenKind::CaretAssign)
        } else {
            let k = match rest[0] {
                b'(' => TokenKind::LParen,
                b')' => TokenKind::RParen,
                b'{' => TokenKind::LBrace,
                b'}' => TokenKind::RBrace,
                b'[' => TokenKind::LBracket,
                b']' => TokenKind::RBracket,
                b'.' => TokenKind::Dot,
                b',' => TokenKind::Comma,
                b';' => TokenKind::Semicolon,
                b':' => TokenKind::Colon,
                b'?' => TokenKind::Question,
                b'=' => TokenKind::Assign,
                b'<' => TokenKind::Lt,
                b'>' => TokenKind::Gt,
                b'&' => TokenKind::Amp,
                b'|' => TokenKind::Pipe,
                b'^' => TokenKind::Caret,
                b'~' => TokenKind::Tilde,
                b'!' => TokenKind::Bang,
                b'+' => TokenKind::Plus,
                b'-' => TokenKind::Minus,
                b'*' => TokenKind::Star,
                b'/' => TokenKind::Slash,
                b'%' => TokenKind::Percent,
                _ => return None,
            };
            (1, k)
        };
        self.pos += len;
        Some(kind)
    }

    /// Notes what `tok` opens or closes, given the tokens before it.
    fn track_group(&mut self, tok: &TokenKind, before: &[Token]) {
        match tok {
            TokenKind::LParen => self.groups.push(Group {
                // `/` after `if (...)`, `while (...)` or `for (...)` starts a statement.
                is_value: !matches!(
                    before.last().map(|t| &t.kind),
                    Some(TokenKind::If | TokenKind::While | TokenKind::For)
                ) || is_member_name(before),
            }),
            TokenKind::LBracket => self.groups.push(Group { is_value: true }),
            TokenKind::LBrace => {
                let is_value = self.opens_object(before);
                self.groups.push(Group { is_value });
            }
            TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                self.closed = self.groups.pop().unwrap_or_default();
            }
            _ => {}
        }
    }

    /// Whether a `{` after the tokens `before` opens an object literal rather than a block.
    fn opens_object(&self, before: &[Token]) -> bool {
        let Some(prev) = before.last() else {
            return false;
        };
        match &prev.kind {
            TokenKind::Colon => self.groups.last().is_some_and(|group| group.is_value),
            TokenKind::Return | TokenKind::Throw => !self.newline,
            TokenKind::Semicolon
            | TokenKind::LBrace
            | TokenKind::RBrace
            | TokenKind::RParen
            | TokenKind::RBracket
            | TokenKind::Arrow
            | TokenKind::Else
            | TokenKind::Do
            | TokenKind::Try
            | TokenKind::Catch
            | TokenKind::Finally
            | TokenKind::Class
            | TokenKind::Ident(_)
            | TokenKind::Str(_)
            | TokenKind::PrivateName(_)
            | TokenKind::Number(_)
            | TokenKind::BigInt(_) => false,
            _ => !is_member_name(before),
        }
    }

    /// Whether a `/` after the tokens `before` starts a regular expression literal.
    fn can_start_regex(&self, before: &[Token]) -> bool {
        let Some(prev) = before.last() else {
            return true;
        };
        match prev.kind {
            TokenKind::RParen | TokenKind::RBrace => !self.closed.is_value,
            TokenKind::Ident(_)
            | TokenKind::PrivateName(_)
            | TokenKind::Number(_)
            | TokenKind::BigInt(_)
            | TokenKind::Str(_)
            | TokenKind::TemplateSimple(..)
            | TokenKind::TemplateEnd(..)
            | TokenKind::Regex(_, _)
            | TokenKind::RBracket
            | TokenKind::True
            | TokenKind::False
            | TokenKind::Null
            | TokenKind::Undefined
            | TokenKind::This
            | TokenKind::Super
            | TokenKind::Of
            | TokenKind::Async
            | TokenKind::PlusPlus
            | TokenKind::MinusMinus => {
                // `for (x of /re/...)`: `of` between a binding and a value.
                matches!(prev.kind, TokenKind::Of)
                    && before.len() > 1
                    && matches!(
                        before[before.len() - 2].kind,
                        TokenKind::Ident(_) | TokenKind::RBracket | TokenKind::RBrace
                    )
            }
            // Never a property name, even right after `?.`: `s?.replace?.(/re/, x)`.
            TokenKind::LParen | TokenKind::LBracket => true,
            _ => !is_member_name(before),
        }
    }

    fn next_char(&mut self) -> char {
        let ch = self.src[self.pos..].chars().next().unwrap_or('\0');
        self.pos += ch.len_utf8();
        ch
    }
}

/// Whether the last token names a property (`a.return`, `a?.in`), whatever keyword it spells.
fn is_member_name(tokens: &[Token]) -> bool {
    tokens.len() > 1
        && matches!(
            tokens[tokens.len() - 2].kind,
            TokenKind::Dot | TokenKind::QuestionDot
        )
}

/// The raw text of a template piece: as written, with line breaks normalised to `\n`.
fn template_raw(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// The value of `digits` in `radix`, rounded once the exact value does not fit.
fn radix_value(digits: &str, radix: u32) -> f64 {
    u64::from_str_radix(digits, radix).map_or_else(
        |_| {
            digits
                .chars()
                .filter_map(|c| c.to_digit(radix))
                .fold(0.0, |acc, d| acc * f64::from(radix) + f64::from(d))
        },
        |value| value as f64,
    )
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || matches!(b, b'_' | b'$')
}

/// The caller records it, or keeps the escape as written in a tagged template.
fn invalid_escape() -> LumenError {
    LumenError::new(
        ErrorTier::Medium,
        Subsystem::Script,
        "SCRIPT_SYNTAX_ERROR",
        "invalid hexadecimal or Unicode escape in string literal",
    )
}

/// `WhiteSpace` and `LineTerminator` code points beyond ASCII (NBSP, BOM, the `Zs` spaces,
/// LS and PS).
fn is_js_space(ch: char) -> bool {
    matches!(
        ch,
        '\u{a0}' | '\u{feff}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
    )
}

fn is_ident_continue(b: u8) -> bool {
    is_ident_start(b) || b.is_ascii_digit()
}

fn keyword_or_ident(raw: &str) -> TokenKind {
    match raw {
        "let" => TokenKind::Let,
        "const" => TokenKind::Const,
        "var" => TokenKind::Var,
        "function" => TokenKind::Function,
        "return" => TokenKind::Return,
        "if" => TokenKind::If,
        "else" => TokenKind::Else,
        "do" => TokenKind::Do,
        "while" => TokenKind::While,
        "for" => TokenKind::For,
        "of" => TokenKind::Of,
        "in" => TokenKind::In,
        "instanceof" => TokenKind::Instanceof,
        "break" => TokenKind::Break,
        "continue" => TokenKind::Continue,
        "true" => TokenKind::True,
        "false" => TokenKind::False,
        "null" => TokenKind::Null,
        "undefined" => TokenKind::Undefined,
        "typeof" => TokenKind::Typeof,
        "void" => TokenKind::Void,
        "delete" => TokenKind::Delete,
        "new" => TokenKind::New,
        "try" => TokenKind::Try,
        "catch" => TokenKind::Catch,
        "finally" => TokenKind::Finally,
        "throw" => TokenKind::Throw,
        "async" => TokenKind::Async,
        "await" => TokenKind::Await,
        "yield" => TokenKind::Yield,
        "switch" => TokenKind::Switch,
        "case" => TokenKind::Case,
        "default" => TokenKind::Default,
        "class" => TokenKind::Class,
        "extends" => TokenKind::Extends,
        "super" => TokenKind::Super,
        "this" => TokenKind::This,
        _ => TokenKind::Ident(raw.to_owned()),
    }
}
