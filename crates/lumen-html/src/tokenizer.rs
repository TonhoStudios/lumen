#![forbid(unsafe_code)]

//! Iterative, panic-free HTML5 tokenizer supporting RAWTEXT and RCDATA states.

use crate::entities::decode_entities;

/// Token emitted by [`Tokenizer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Token {
    Doctype,
    StartTag {
        name: String,
        attrs: Vec<(String, String)>,
        attr_limit_exceeded: bool,
        /// Whether the tag ends in `/>`, which only means something in SVG and MathML.
        self_closing: bool,
    },
    EndTag {
        name: String,
    },
    Text(String),
    Comment(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenizerMode {
    Data,
    RawText(&'static str),
    RcData(&'static str),
}

/// Pull-based HTML5 tokenizer operating over an immutable UTF-8 slice.
pub(crate) struct Tokenizer<'a> {
    input: &'a str,
    bytes: &'a [u8],
    pos: usize,
    mode: TokenizerMode,
    max_attributes: usize,
    scripting_enabled: bool,
}

impl<'a> Tokenizer<'a> {
    pub(crate) fn new(input: &'a str, max_attributes: usize) -> Self {
        Self {
            input,
            bytes: input.as_bytes(),
            pos: 0,
            mode: TokenizerMode::Data,
            max_attributes,
            scripting_enabled: false,
        }
    }

    /// With scripting enabled, `<noscript>` holds raw text.
    pub(crate) fn with_scripting(mut self, enabled: bool) -> Self {
        self.scripting_enabled = enabled;
        self
    }

    pub(crate) fn next_token(&mut self) -> Option<Token> {
        loop {
            if self.pos >= self.bytes.len() {
                return None;
            }

            match self.mode {
                TokenizerMode::RawText(tag) => {
                    if let Some(tok) = self.next_raw_token(tag, false) {
                        return Some(tok);
                    }
                }
                TokenizerMode::RcData(tag) => {
                    if let Some(tok) = self.next_raw_token(tag, true) {
                        return Some(tok);
                    }
                }
                TokenizerMode::Data => {
                    if self.bytes[self.pos] == b'<' {
                        if let Some(&next) = self.bytes.get(self.pos + 1) {
                            if next == b'!' {
                                return Some(self.parse_bang_markup());
                            }
                            if next == b'?' {
                                return Some(self.parse_pi_comment());
                            }
                            if next == b'/' {
                                if let Some(tok) = self.parse_end_tag() {
                                    return Some(tok);
                                }
                                continue;
                            }
                            if next.is_ascii_alphabetic() {
                                return self.parse_start_tag();
                            }
                        }
                    }
                    return Some(Token::Text(self.parse_text_in_data()));
                }
            }
        }
    }

    fn next_raw_token(&mut self, tag: &'static str, decode: bool) -> Option<Token> {
        let rest = &self.input[self.pos..];
        let end_offset = find_raw_end_tag(rest, tag);
        self.mode = TokenizerMode::Data;

        match end_offset {
            Some(0) => None,
            Some(offset) => {
                let raw_slice = &rest[..offset];
                self.pos += offset;
                let text = if decode {
                    decode_entities(raw_slice).into_owned()
                } else {
                    raw_slice.to_owned()
                };
                Some(Token::Text(text))
            }
            None => {
                self.pos = self.bytes.len();
                let text = if decode {
                    decode_entities(rest).into_owned()
                } else {
                    rest.to_owned()
                };
                if text.is_empty() {
                    None
                } else {
                    Some(Token::Text(text))
                }
            }
        }
    }

    fn parse_bang_markup(&mut self) -> Token {
        if self.input[self.pos..].starts_with("<!--") {
            self.pos += 4;
            let rest = &self.input[self.pos..];
            if rest.starts_with('>') {
                self.pos += 1;
                return Token::Comment(String::new());
            }
            if rest.starts_with("->") {
                self.pos += 2;
                return Token::Comment(String::new());
            }
            if let Some(end) = rest.find("-->") {
                let comment = rest[..end].to_owned();
                self.pos += end + 3;
                return Token::Comment(comment);
            }
            self.pos = self.bytes.len();
            return Token::Comment(rest.to_owned());
        }

        let after_bang = &self.input[self.pos + 2..];
        // `get`: byte 7 may fall inside a character of malformed markup.
        if after_bang
            .get(..7)
            .is_some_and(|word| word.eq_ignore_ascii_case("doctype"))
        {
            self.pos += 9;
            if let Some(rel) = self.input[self.pos..].find('>') {
                self.pos += rel + 1;
            } else {
                self.pos = self.bytes.len();
            }
            return Token::Doctype;
        }

        self.pos += 2;
        self.consume_bogus_comment()
    }

    /// `<?name ...>` is a comment in HTML, and the `?` belongs to its text.
    fn parse_pi_comment(&mut self) -> Token {
        self.pos += 1;
        self.consume_bogus_comment()
    }

    fn consume_bogus_comment(&mut self) -> Token {
        if let Some(rel) = self.input[self.pos..].find('>') {
            let text = self.input[self.pos..self.pos + rel].to_owned();
            self.pos += rel + 1;
            Token::Comment(text)
        } else {
            let text = self.input[self.pos..].to_owned();
            self.pos = self.bytes.len();
            Token::Comment(text)
        }
    }

    fn parse_end_tag(&mut self) -> Option<Token> {
        match self.bytes.get(self.pos + 2) {
            Some(&b) if b.is_ascii_alphabetic() => {
                self.pos += 2;
                let name_start = self.pos;
                while self.pos < self.bytes.len()
                    && !is_html_whitespace(self.bytes[self.pos])
                    && !matches!(self.bytes[self.pos], b'/' | b'>')
                {
                    self.pos += 1;
                }
                let name = self.input[name_start..self.pos].to_ascii_lowercase();
                if let Some(rel) = self.input[self.pos..].find('>') {
                    self.pos += rel + 1;
                    Some(Token::EndTag { name })
                } else {
                    self.pos = self.bytes.len();
                    None
                }
            }
            Some(&b'>') => {
                self.pos += 3;
                None
            }
            _ => {
                self.pos += 2;
                Some(self.consume_bogus_comment())
            }
        }
    }

    fn parse_start_tag(&mut self) -> Option<Token> {
        self.pos += 1; // skip '<'
        let name_start = self.pos;
        while self.pos < self.bytes.len()
            && !is_html_whitespace(self.bytes[self.pos])
            && !matches!(self.bytes[self.pos], b'/' | b'>')
        {
            self.pos += 1;
        }
        let name = self.input[name_start..self.pos].to_ascii_lowercase();

        let mut attrs: Vec<(String, String)> = Vec::new();
        let mut attr_limit_exceeded = false;
        let mut seen_attrs = 0usize;
        let mut self_closing = false;

        loop {
            self.skip_whitespace();
            if self.pos >= self.bytes.len() {
                return None;
            }
            if self.bytes[self.pos] == b'>' {
                self.pos += 1;
                break;
            }
            if self.bytes[self.pos] == b'/' {
                self.pos += 1;
                if self.pos < self.bytes.len() && self.bytes[self.pos] == b'>' {
                    self.pos += 1;
                    self_closing = true;
                    break;
                }
                continue;
            }

            let attr_start = self.pos;
            if self.bytes[self.pos] == b'=' {
                self.pos += 1;
            }
            while self.pos < self.bytes.len()
                && !is_html_whitespace(self.bytes[self.pos])
                && !matches!(self.bytes[self.pos], b'=' | b'/' | b'>')
            {
                self.pos += 1;
            }
            let attr_name = self.input[attr_start..self.pos].to_ascii_lowercase();

            self.skip_whitespace();
            let value = if self.pos < self.bytes.len() && self.bytes[self.pos] == b'=' {
                self.pos += 1;
                self.skip_whitespace();
                if self.pos >= self.bytes.len() {
                    return None;
                }
                let quote = self.bytes[self.pos];
                if matches!(quote, b'"' | b'\'') {
                    self.pos += 1;
                    let val_start = self.pos;
                    while self.pos < self.bytes.len() && self.bytes[self.pos] != quote {
                        self.pos += 1;
                    }
                    if self.pos >= self.bytes.len() {
                        return None;
                    }
                    let raw = &self.input[val_start..self.pos];
                    self.pos += 1;
                    decode_entities(raw).into_owned()
                } else {
                    let val_start = self.pos;
                    while self.pos < self.bytes.len()
                        && !is_html_whitespace(self.bytes[self.pos])
                        && self.bytes[self.pos] != b'>'
                    {
                        self.pos += 1;
                    }
                    decode_entities(&self.input[val_start..self.pos]).into_owned()
                }
            } else {
                String::new()
            };

            seen_attrs = seen_attrs.saturating_add(1);
            if seen_attrs > self.max_attributes {
                attr_limit_exceeded = true;
            } else if !attrs.iter().any(|(existing, _)| existing == &attr_name) {
                attrs.push((attr_name, value));
            }
        }

        self.mode = match name.as_str() {
            "style" => TokenizerMode::RawText("style"),
            "script" => TokenizerMode::RawText("script"),
            "noscript" if self.scripting_enabled => TokenizerMode::RawText("noscript"),
            "title" => TokenizerMode::RcData("title"),
            "textarea" => TokenizerMode::RcData("textarea"),
            _ => TokenizerMode::Data,
        };

        Some(Token::StartTag {
            name,
            attrs,
            attr_limit_exceeded,
            self_closing,
        })
    }

    fn parse_text_in_data(&mut self) -> String {
        let start = self.pos;
        self.pos += 1;
        while self.pos < self.bytes.len() {
            if self.bytes[self.pos] == b'<' && self.starts_markup_at(self.pos) {
                break;
            }
            self.pos += 1;
        }
        decode_entities(&self.input[start..self.pos]).into_owned()
    }

    fn starts_markup_at(&self, idx: usize) -> bool {
        if self.bytes.get(idx) != Some(&b'<') {
            return false;
        }
        let Some(&next) = self.bytes.get(idx + 1) else {
            return false;
        };
        matches!(next, b'!' | b'?' | b'/') || next.is_ascii_alphabetic()
    }

    fn skip_whitespace(&mut self) {
        while self.pos < self.bytes.len() && is_html_whitespace(self.bytes[self.pos]) {
            self.pos += 1;
        }
    }
}

fn is_html_whitespace(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0C)
}

fn find_raw_end_tag(haystack: &str, tag: &str) -> Option<usize> {
    let bytes = haystack.as_bytes();
    let tag_bytes = tag.as_bytes();
    let needle_len = 2 + tag_bytes.len();
    if bytes.len() < needle_len {
        return None;
    }

    let mut i = 0usize;
    while i + needle_len <= bytes.len() {
        if bytes[i] == b'<'
            && bytes[i + 1] == b'/'
            && bytes[i + 2..i + needle_len].eq_ignore_ascii_case(tag_bytes)
        {
            let after = i + needle_len;
            if after == bytes.len()
                || is_html_whitespace(bytes[after])
                || matches!(bytes[after], b'/' | b'>')
            {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect_tokens(html: &str, max_attrs: usize) -> Vec<Token> {
        let mut tok = Tokenizer::new(html, max_attrs);
        let mut out = Vec::new();
        while let Some(t) = tok.next_token() {
            out.push(t);
        }
        out
    }

    #[test]
    fn tokenizes_doctype_comments_tags_and_attributes() {
        let html = concat!(
            "<!DOCTYPE html><!-- hi -->",
            "<div class=\"a &amp; b\" id=main style='color: red' disabled><br/></div>",
        );
        let tokens = collect_tokens(html, 16);
        assert_eq!(
            tokens,
            vec![
                Token::Doctype,
                Token::Comment(" hi ".to_string()),
                Token::StartTag {
                    name: "div".to_string(),
                    attrs: vec![
                        ("class".to_string(), "a & b".to_string()),
                        ("id".to_string(), "main".to_string()),
                        ("style".to_string(), "color: red".to_string()),
                        ("disabled".to_string(), String::new()),
                    ],
                    attr_limit_exceeded: false,
                    self_closing: false,
                },
                Token::StartTag {
                    name: "br".to_string(),
                    attrs: vec![],
                    attr_limit_exceeded: false,
                    self_closing: true,
                },
                Token::EndTag {
                    name: "div".to_string(),
                },
            ]
        );
    }

    #[test]
    fn handles_rawtext_style_and_script_case_insensitively() {
        let html = concat!(
            "<STYLE>div > p & span { content: \"</styles>\"; }</StYlE>",
            "<script>if (a < b && c > d) {}</SCRIPT>",
        );
        let tokens = collect_tokens(html, 16);
        assert_eq!(
            tokens,
            vec![
                Token::StartTag {
                    name: "style".to_string(),
                    attrs: vec![],
                    attr_limit_exceeded: false,
                    self_closing: false,
                },
                Token::Text("div > p & span { content: \"</styles>\"; }".to_string()),
                Token::EndTag {
                    name: "style".to_string(),
                },
                Token::StartTag {
                    name: "script".to_string(),
                    attrs: vec![],
                    attr_limit_exceeded: false,
                    self_closing: false,
                },
                Token::Text("if (a < b && c > d) {}".to_string()),
                Token::EndTag {
                    name: "script".to_string(),
                },
            ]
        );
    }

    #[test]
    fn processing_instructions_are_comments_that_keep_the_question_mark() {
        let comments = |html: &str| -> Vec<String> {
            collect_tokens(html, 16)
                .into_iter()
                .filter_map(|token| match token {
                    Token::Comment(text) => Some(text),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(comments("<?part$1$><b><?x ?></b>"), ["?part$1$", "?x ?"]);
        // Unfinished, and with a character across the length of `doctype`.
        assert_eq!(comments("<?x"), ["?x"]);
        assert_eq!(comments("<!abcdef\u{e9}g>"), ["abcdef\u{e9}g"]);
    }

    #[test]
    fn handles_stray_less_than_and_malformed_markup_without_panicking() {
        let html = "1 < 2 <3 </><div a=1 a=2 b=3 c=4><p unclosed";
        let tokens = collect_tokens(html, 2);
        assert_eq!(
            tokens,
            vec![
                Token::Text("1 < 2 <3 ".to_string()),
                Token::StartTag {
                    name: "div".to_string(),
                    attrs: vec![("a".to_string(), "1".to_string())],
                    attr_limit_exceeded: true,
                    self_closing: false,
                },
            ]
        );

        let dup_tokens = collect_tokens("<div a=1 a=2 b=3>ok</div>", 8);
        assert_eq!(
            dup_tokens,
            vec![
                Token::StartTag {
                    name: "div".to_string(),
                    attrs: vec![
                        ("a".to_string(), "1".to_string()),
                        ("b".to_string(), "3".to_string()),
                    ],
                    attr_limit_exceeded: false,
                    self_closing: false,
                },
                Token::Text("ok".to_string()),
                Token::EndTag {
                    name: "div".to_string(),
                },
            ]
        );
    }
}
