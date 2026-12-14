#![forbid(unsafe_code)]

//! Bounded JavaScript-subset lexer for `lumen-script`.

use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};

/// Lexical token emitted by [`tokenize`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum TokenKind {
    Number(f64),
    Str(String),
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
    };
    let mut tokens = Vec::new();
    lexer.lex_into(&mut tokens, 0)?;
    tokens.push(Token {
        kind: TokenKind::Eof,
        offset: lexer.bytes.len(),
    });
    Ok(tokens)
}

struct Lexer<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    limits: &'a ResourceLimits,
}

impl<'a> Lexer<'a> {
    fn lex_into(&mut self, out: &mut Vec<Token>, template_depth: usize) -> Result<(), LumenError> {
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
                // A BigInt literal (`10n`) is read as the Number it names: `BigInt` values are
                // approximated by Numbers (exact up to 2^53).
                if self.bytes.get(self.pos) == Some(&b'n')
                    && !self
                        .bytes
                        .get(self.pos + 1)
                        .is_some_and(|&c| is_ident_continue(c))
                {
                    self.pos += 1;
                }
                out.push(Token {
                    kind: TokenKind::Number(num),
                    offset,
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
                });
                continue;
            }

            if is_ident_start(b) || (b == b'\\' && self.bytes.get(self.pos + 1) == Some(&b'u')) {
                let ident = self.scan_ident_owned();
                let kind = keyword_or_ident(&ident);
                out.push(Token { kind, offset });
                continue;
            }

            if b == b'/'
                && !self.bytes[self.pos..].starts_with(b"//")
                && !self.bytes[self.pos..].starts_with(b"/*")
                && can_start_regex(out)
            {
                let (pattern, flags) = self.scan_regex_literal()?;
                out.push(Token {
                    kind: TokenKind::Regex(pattern, flags),
                    offset,
                });
                continue;
            }

            if let Some(tok) = self.scan_punct() {
                out.push(Token { kind: tok, offset });
                continue;
            }

            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_SYNTAX_ERROR",
                format!("unexpected character '{}' at offset {offset}", b as char),
            ));
        }

        Ok(())
    }

    fn skip_whitespace_and_comments(&mut self) -> Result<(), LumenError> {
        loop {
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }
            if self.pos + 1 < self.bytes.len() && &self.bytes[self.pos..self.pos + 2] == b"//" {
                self.pos += 2;
                while self.pos < self.bytes.len() && !matches!(self.bytes[self.pos], b'\n' | b'\r')
                {
                    self.pos += 1;
                }
                continue;
            }
            if self.pos + 1 < self.bytes.len() && &self.bytes[self.pos..self.pos + 2] == b"/*" {
                self.pos += 2;
                let rest = &self.src[self.pos..];
                if let Some(rel) = rest.find("*/") {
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
                self.scan_escape(&mut out)?;
                continue;
            }
            let ch = self.next_char();
            out.push(ch);
        }
        Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_SYNTAX_ERROR",
            "unterminated string literal in script",
        ))
    }

    fn scan_template_literal(
        &mut self,
        out: &mut Vec<Token>,
        template_depth: usize,
    ) -> Result<(), LumenError> {
        let start_offset = self.pos;
        self.pos += 1; // skip opening '`'

        // Desugar `lit ${expr} lit` cleanly into `( "lit" + (expr) + "lit" )`.
        out.push(Token {
            kind: TokenKind::LParen,
            offset: start_offset,
        });

        let mut cur_lit = String::new();
        let mut emitted_any = false;

        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'`' {
                self.pos += 1;
                if !emitted_any || !cur_lit.is_empty() {
                    if emitted_any {
                        out.push(Token {
                            kind: TokenKind::Plus,
                            offset: self.pos,
                        });
                    }
                    out.push(Token {
                        kind: TokenKind::Str(cur_lit),
                        offset: self.pos,
                    });
                }
                out.push(Token {
                    kind: TokenKind::RParen,
                    offset: self.pos,
                });
                return Ok(());
            }
            if b == b'\\' {
                self.pos += 1;
                self.scan_escape(&mut cur_lit)?;
                continue;
            }
            if b == b'$' && self.bytes.get(self.pos + 1) == Some(&b'{') {
                if !cur_lit.is_empty() || !emitted_any {
                    if emitted_any {
                        out.push(Token {
                            kind: TokenKind::Plus,
                            offset: self.pos,
                        });
                    }
                    out.push(Token {
                        kind: TokenKind::Str(std::mem::take(&mut cur_lit)),
                        offset: self.pos,
                    });
                    emitted_any = true;
                }
                self.pos += 2; // skip "${"
                let expr_src = self.scan_balanced_braces_src()?;
                if emitted_any {
                    out.push(Token {
                        kind: TokenKind::Plus,
                        offset: self.pos,
                    });
                }
                out.push(Token {
                    kind: TokenKind::LParen,
                    offset: self.pos,
                });
                let mut sub_lexer = Lexer {
                    src: expr_src,
                    bytes: expr_src.as_bytes(),
                    pos: 0,
                    limits: self.limits,
                };
                sub_lexer.lex_into(out, template_depth + 1)?;
                out.push(Token {
                    kind: TokenKind::RParen,
                    offset: self.pos,
                });
                emitted_any = true;
                continue;
            }
            cur_lit.push(self.next_char());
        }

        Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_SYNTAX_ERROR",
            "unterminated template literal in script",
        ))
    }

    fn scan_balanced_braces_src(&mut self) -> Result<&'a str, LumenError> {
        let start = self.pos;
        let mut depth = 1usize;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' || b == b'\'' {
                let _ = self.scan_quoted_string(b)?;
                continue;
            }
            if b == b'{' {
                depth += 1;
                self.pos += 1;
                continue;
            }
            if b == b'}' {
                depth -= 1;
                if depth == 0 {
                    let slice = &self.src[start..self.pos];
                    self.pos += 1;
                    return Ok(slice);
                }
                self.pos += 1;
                continue;
            }
            self.pos += 1;
        }
        Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_SYNTAX_ERROR",
            "unterminated ${...} interpolation in template literal",
        ))
    }

    fn scan_escape(&mut self, out: &mut String) -> Result<(), LumenError> {
        if self.pos >= self.bytes.len() {
            return Err(record(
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
            '0' => out.push('\0'),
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
        if self.src[self.pos..].starts_with("0x") || self.src[self.pos..].starts_with("0X") {
            self.pos += 2;
            let hex_start = self.pos;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_hexdigit() {
                self.pos += 1;
            }
            let hex_str = &self.src[hex_start..self.pos];
            let val = u64::from_str_radix(hex_str, 16).map_err(|_| {
                record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_SYNTAX_ERROR",
                    format!("invalid hex literal '0x{hex_str}'"),
                )
            })?;
            return Ok(val as f64);
        }

        if self.src[self.pos..].starts_with("0b") || self.src[self.pos..].starts_with("0B") {
            self.pos += 2;
            let bin_start = self.pos;
            while self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'0' | b'1') {
                self.pos += 1;
            }
            let bin_str = &self.src[bin_start..self.pos];
            let val = u64::from_str_radix(bin_str, 2).map_err(|_| {
                record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_SYNTAX_ERROR",
                    format!("invalid binary literal '0b{bin_str}'"),
                )
            })?;
            return Ok(val as f64);
        }
        if self.src[self.pos..].starts_with("0o") || self.src[self.pos..].starts_with("0O") {
            self.pos += 2;
            let oct_start = self.pos;
            while self.pos < self.bytes.len() && (b'0'..=b'7').contains(&self.bytes[self.pos]) {
                self.pos += 1;
            }
            let oct_str = &self.src[oct_start..self.pos];
            let val = u64::from_str_radix(oct_str, 8).map_err(|_| {
                record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_SYNTAX_ERROR",
                    format!("invalid octal literal '0o{oct_str}'"),
                )
            })?;
            return Ok(val as f64);
        }

        let int_start = self.pos;
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        if self.pos > int_start
            && self.bytes.get(self.pos) == Some(&b'.')
            && self.bytes.get(self.pos + 1) == Some(&b'.')
            && self.bytes.get(self.pos + 2) != Some(&b'.')
        {
            // `1..toString()`: the first dot ends the literal `1.`, the second reads a member.
            self.pos += 1;
            let raw = &self.src[start..self.pos - 1];
            return raw.parse::<f64>().map_err(|_| {
                record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_SYNTAX_ERROR",
                    format!("invalid number literal '{raw}' at offset {start}"),
                )
            });
        }
        if self.pos < self.bytes.len()
            && self.bytes[self.pos] == b'.'
            && self.bytes.get(self.pos + 1).is_some_and(u8::is_ascii_digit)
        {
            self.pos += 1;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'e' | b'E') {
            let exp_pos = self.pos;
            self.pos += 1;
            if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'+' | b'-') {
                self.pos += 1;
            }
            let digits_start = self.pos;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
            if self.pos == digits_start {
                self.pos = exp_pos;
            }
        }
        let raw = &self.src[start..self.pos];
        raw.parse::<f64>().map_err(|_| {
            record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_SYNTAX_ERROR",
                format!("invalid number literal '{raw}'"),
            )
        })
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
                    format!("unterminated regular expression at offset {start_offset}"),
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
            format!("unterminated regular expression at offset {start_offset}"),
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

    fn next_char(&mut self) -> char {
        let ch = self.src[self.pos..].chars().next().unwrap_or('\0');
        self.pos += ch.len_utf8();
        ch
    }
}

fn can_start_regex(tokens: &[Token]) -> bool {
    let Some(prev) = tokens.last() else {
        return true;
    };
    if matches!(prev.kind, TokenKind::RParen) {
        // After `if (...)`, `while (...)`, or `for (...)`, `/` starts a RegExp literal.
        let mut depth = 0usize;
        for idx in (0..tokens.len()).rev() {
            match tokens[idx].kind {
                TokenKind::RParen => depth += 1,
                TokenKind::LParen => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return idx > 0
                            && matches!(
                                tokens[idx - 1].kind,
                                TokenKind::If | TokenKind::While | TokenKind::For
                            );
                    }
                }
                _ => {}
            }
        }
        return false;
    }
    !matches!(
        prev.kind,
        TokenKind::Ident(_)
            | TokenKind::Number(_)
            | TokenKind::Str(_)
            | TokenKind::Regex(_, _)
            | TokenKind::RBracket
            | TokenKind::True
            | TokenKind::False
            | TokenKind::Null
            | TokenKind::Undefined
            | TokenKind::This
            | TokenKind::PlusPlus
            | TokenKind::MinusMinus
    )
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || matches!(b, b'_' | b'$')
}

fn invalid_escape() -> LumenError {
    record(
        ErrorTier::Medium,
        Subsystem::Script,
        "SCRIPT_SYNTAX_ERROR",
        "invalid hexadecimal or Unicode escape in string literal",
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
