#![forbid(unsafe_code)]

//! Bounded JavaScript-subset lexer for `lumen-script`.

use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};

/// Lexical token emitted by [`tokenize`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum TokenKind {
    Number(f64),
    Str(String),
    Ident(String),

    Let,
    Const,
    Var,
    Function,
    Return,
    If,
    Else,
    While,
    For,
    Of,
    Break,
    Continue,
    True,
    False,
    Null,
    Undefined,
    Typeof,
    New,
    Try,
    Catch,
    Finally,
    Throw,
    Async,
    Await,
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
    Arrow,

    Assign,
    PlusAssign,
    MinusAssign,
    StarAssign,
    EqEq,
    EqEqEq,
    BangEq,
    BangEqEq,
    Lt,
    Le,
    Gt,
    Ge,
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

            if b.is_ascii_digit() {
                let num = self.scan_number()?;
                out.push(Token {
                    kind: TokenKind::Number(num),
                    offset,
                });
                continue;
            }

            if is_ident_start(b) {
                let ident = self.scan_ident();
                let kind = keyword_or_ident(ident);
                out.push(Token { kind, offset });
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
            other => out.push(other),
        }
        Ok(())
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

        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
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

    fn scan_ident(&mut self) -> &'a str {
        let start = self.pos;
        self.pos += 1;
        while self.pos < self.bytes.len() && is_ident_continue(self.bytes[self.pos]) {
            self.pos += 1;
        }
        &self.src[start..self.pos]
    }

    fn scan_punct(&mut self) -> Option<TokenKind> {
        let rest = &self.bytes[self.pos..];
        let (len, kind) = if rest.starts_with(b"...") {
            (3, TokenKind::DotDotDot)
        } else if rest.starts_with(b"===") {
            (3, TokenKind::EqEqEq)
        } else if rest.starts_with(b"!==") {
            (3, TokenKind::BangEqEq)
        } else if rest.starts_with(b"==") {
            (2, TokenKind::EqEq)
        } else if rest.starts_with(b"!=") {
            (2, TokenKind::BangEq)
        } else if rest.starts_with(b"<=") {
            (2, TokenKind::Le)
        } else if rest.starts_with(b">=") {
            (2, TokenKind::Ge)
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
        } else if rest.starts_with(b"*=") {
            (2, TokenKind::StarAssign)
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

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || matches!(b, b'_' | b'$')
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
        "while" => TokenKind::While,
        "for" => TokenKind::For,
        "of" => TokenKind::Of,
        "break" => TokenKind::Break,
        "continue" => TokenKind::Continue,
        "true" => TokenKind::True,
        "false" => TokenKind::False,
        "null" => TokenKind::Null,
        "undefined" => TokenKind::Undefined,
        "typeof" => TokenKind::Typeof,
        "new" => TokenKind::New,
        "try" => TokenKind::Try,
        "catch" => TokenKind::Catch,
        "finally" => TokenKind::Finally,
        "throw" => TokenKind::Throw,
        "async" => TokenKind::Async,
        "await" => TokenKind::Await,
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
