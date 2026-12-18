//! Shared web text decoders and HTML encoding detection.

use crate::tokenizer::{Token, Tokenizer};
use lumen_error::{ErrorTier, Subsystem};
use lumen_limits::ResourceLimits;

fn charset(content_type: &str) -> Option<&'static str> {
    content_type.split(';').skip(1).find_map(|param| {
        let (key, value) = param.split_once('=')?;
        if !key.trim().eq_ignore_ascii_case("charset") {
            return None;
        }
        text_encoding(value.trim().trim_matches(['"', '\'']))
    })
}

fn meta_encoding(bytes: &[u8], limits: &ResourceLimits) -> Option<&'static str> {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]);
    let mut tokens = Tokenizer::new(&head, limits.max_attributes_per_element);
    while let Some(token) = tokens.next_token() {
        let Token::StartTag { name, attrs, .. } = token else {
            continue;
        };
        if name != "meta" {
            continue;
        }
        let attr = |key: &str| {
            attrs
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.as_str())
        };
        let label = if let Some(label) = attr("charset") {
            text_encoding(label)
        } else if attr("http-equiv").is_some_and(|v| v.eq_ignore_ascii_case("content-type")) {
            attr("content").and_then(charset)
        } else {
            None
        };
        match label {
            Some("utf-16le" | "utf-16be") => return Some("utf-8"),
            Some(_) => return label,
            None => {}
        }
    }
    None
}

/// Decode a network HTML document using BOM, HTTP charset, then early meta tags.
#[must_use]
pub fn decode_document(
    bytes: &[u8],
    content_type: Option<&str>,
    limits: &ResourceLimits,
) -> String {
    let (encoding, data) = match bytes {
        [0xef, 0xbb, 0xbf, rest @ ..] => ("utf-8", rest),
        [0xff, 0xfe, rest @ ..] => ("utf-16le", rest),
        [0xfe, 0xff, rest @ ..] => ("utf-16be", rest),
        _ => (
            content_type
                .and_then(charset)
                .or_else(|| meta_encoding(bytes, limits))
                .unwrap_or("utf-8"),
            bytes,
        ),
    };
    let (text, valid) = decode_bytes(data, encoding);
    if !valid {
        let _ = lumen_error::record(
            ErrorTier::Medium,
            Subsystem::Html,
            "HTML_INVALID_ENCODING",
            format!("replaced invalid byte sequences in {encoding} HTML"),
        );
    }
    text
}

/// The name of the encoding a `TextDecoder` label stands for; `None` when Lumen has no decoder.
pub fn text_encoding(label: &str) -> Option<&'static str> {
    Some(match label.trim().to_ascii_lowercase().as_str() {
        "utf-8" | "utf8" | "unicode-1-1-utf-8" => "utf-8",
        "utf-16" | "utf-16le" | "ucs-2" | "unicode" => "utf-16le",
        "utf-16be" | "unicodefffe" => "utf-16be",
        "ascii" | "us-ascii" | "latin1" | "iso-8859-1" | "iso8859-1" | "l1" | "cp1252"
        | "windows-1252" => "windows-1252",
        _ => return None,
    })
}

/// Decodes `bytes`; the flag is `false` when some of them stand for no character.
pub fn decode_bytes(bytes: &[u8], encoding: &str) -> (String, bool) {
    /// What windows-1252 has where Latin-1 has control characters, from 0x80.
    const WINDOWS_1252: [char; 32] = [
        '\u{20ac}', '\u{81}', '\u{201a}', '\u{192}', '\u{201e}', '\u{2026}', '\u{2020}',
        '\u{2021}', '\u{2c6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8d}', '\u{17d}',
        '\u{8f}', '\u{90}', '\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}', '\u{2022}', '\u{2013}',
        '\u{2014}', '\u{2dc}', '\u{2122}', '\u{161}', '\u{203a}', '\u{153}', '\u{9d}', '\u{17e}',
        '\u{178}',
    ];
    match encoding {
        "windows-1252" => {
            let text = bytes
                .iter()
                .map(|&byte| match byte {
                    0x80..=0x9f => WINDOWS_1252[usize::from(byte - 0x80)],
                    _ => char::from(byte),
                })
                .collect();
            (text, true)
        }
        "utf-16le" | "utf-16be" => {
            let units = bytes.as_chunks::<2>().0.iter().map(|&pair| {
                if encoding == "utf-16le" {
                    u16::from_le_bytes(pair)
                } else {
                    u16::from_be_bytes(pair)
                }
            });
            let mut valid = bytes.len().is_multiple_of(2);
            let mut text: String = char::decode_utf16(units)
                .map(|unit| {
                    unit.unwrap_or_else(|_| {
                        valid = false;
                        char::REPLACEMENT_CHARACTER
                    })
                })
                .collect();
            if !bytes.len().is_multiple_of(2) {
                text.push(char::REPLACEMENT_CHARACTER);
            }
            (text, valid)
        }
        _ => match std::str::from_utf8(bytes) {
            Ok(text) => (text.to_owned(), true),
            Err(_) => (String::from_utf8_lossy(bytes).into_owned(), false),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_error::ScopedThreadLogDir;

    #[test]
    fn document_encoding_precedence() {
        let limits = ResourceLimits::default();
        let html = b"<META HTTP-EQUIV='content-type' CONTENT='text/html; charset=iso-8859-1'>portugu\xeas \x80";
        assert!(decode_document(html, None, &limits).ends_with("português €"));
        assert!(decode_document(b"<meta charset=latin1>\xe9", None, &limits).ends_with('é'));
        assert!(decode_document(
            "<meta charset=latin1>ação".as_bytes(),
            Some("text/html; Charset=\"UTF-8\""),
            &limits
        )
        .ends_with("ação"));
        assert_eq!(
            decode_document(b"\xff\xfeA\0", Some("text/html;charset=utf8"), &limits),
            "A"
        );
        assert_eq!(
            decode_document(
                b"\xef\xbb\xbf\xc3\xa9",
                Some("text/html;charset=latin1"),
                &limits
            ),
            "é"
        );
    }

    #[test]
    fn prescan_is_bounded_and_ignores_comments_and_script_text() {
        let scope = ScopedThreadLogDir::new_temp("html-encoding");
        let limits = ResourceLimits::default();
        let html = format!("<!--<meta charset=latin1>--><script>'<meta charset=latin1>'</script>{}<meta charset=latin1>é", " ".repeat(1024));
        assert_eq!(decode_document(html.as_bytes(), None, &limits), html);
        assert_eq!(decode_document(b"\xfe\xff\x00", None, &limits), "�");
        assert!(std::fs::read_to_string(scope.path().join("medium.jsonl"))
            .unwrap()
            .contains("HTML_INVALID_ENCODING"));
    }
}
