#![forbid(unsafe_code)]

//! HTML5 named and numeric character reference decoding.

use std::borrow::Cow;

const MAX_NAMED_ENTITY_LEN: usize = 16;

/// Decodes HTML named and numeric entities in `input` without allocating when none are decoded.
pub(crate) fn decode_entities(input: &str) -> Cow<'_, str> {
    if !input.contains('&') {
        return Cow::Borrowed(input);
    }

    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut last_copied = 0usize;

    while i < bytes.len() {
        if bytes[i] != b'&' {
            i += 1;
            continue;
        }
        if let Some((ch, consumed)) = parse_entity(&input[i..]) {
            out.push_str(&input[last_copied..i]);
            out.push(ch);
            i += consumed;
            last_copied = i;
        } else {
            i += 1;
        }
    }

    if last_copied == 0 {
        return Cow::Borrowed(input);
    }

    out.push_str(&input[last_copied..]);
    Cow::Owned(out)
}

fn parse_entity(slice: &str) -> Option<(char, usize)> {
    let rest = slice.strip_prefix('&')?;
    if let Some(after_hash) = rest.strip_prefix('#') {
        if let Some(hex_part) = after_hash
            .strip_prefix('x')
            .or_else(|| after_hash.strip_prefix('X'))
        {
            return parse_numeric_entity(hex_part, 16, 3);
        }
        return parse_numeric_entity(after_hash, 10, 2);
    }

    let bytes = rest.as_bytes();
    let max_scan = bytes.len().min(MAX_NAMED_ENTITY_LEN);
    let mut name_len = 0usize;
    while name_len < max_scan && bytes[name_len].is_ascii_alphanumeric() {
        name_len += 1;
    }

    if name_len == 0 || bytes.get(name_len) != Some(&b';') {
        return None;
    }

    let ch = lookup_named_entity(&rest[..name_len])?;
    Some((ch, 1 + name_len + 1))
}

fn parse_numeric_entity(
    digits_and_rest: &str,
    radix: u32,
    prefix_len: usize,
) -> Option<(char, usize)> {
    let bytes = digits_and_rest.as_bytes();
    let mut len = 0usize;
    while len < bytes.len() {
        let valid_digit = match radix {
            16 => bytes[len].is_ascii_hexdigit(),
            _ => bytes[len].is_ascii_digit(),
        };
        if !valid_digit {
            break;
        }
        len += 1;
    }

    if len == 0 || bytes.get(len) != Some(&b';') {
        return None;
    }

    let mut value: u32 = 0;
    let mut overflowed = false;
    for &b in &bytes[..len] {
        let digit = match b {
            b'0'..=b'9' => u32::from(b - b'0'),
            b'a'..=b'f' => u32::from(b - b'a' + 10),
            b'A'..=b'F' => u32::from(b - b'A' + 10),
            _ => return None,
        };
        match value.checked_mul(radix).and_then(|v| v.checked_add(digit)) {
            Some(next) => value = next,
            None => {
                overflowed = true;
                break;
            }
        }
    }

    let ch = if overflowed || value == 0 {
        '\u{FFFD}'
    } else {
        char::from_u32(value).unwrap_or('\u{FFFD}')
    };

    Some((ch, prefix_len + len + 1))
}

fn lookup_named_entity(name: &str) -> Option<char> {
    match name {
        "amp" | "AMP" => Some('&'),
        "lt" | "LT" => Some('<'),
        "gt" | "GT" => Some('>'),
        "quot" | "QUOT" => Some('"'),
        "apos" | "APOS" => Some('\''),
        "nbsp" | "NBSP" => Some('\u{00A0}'),
        "copy" | "COPY" => Some('\u{00A9}'),
        "reg" | "REG" => Some('\u{00AE}'),
        "mdash" => Some('\u{2014}'),
        "ndash" => Some('\u{2013}'),
        "hellip" => Some('\u{2026}'),
        "lsquo" => Some('\u{2018}'),
        "rsquo" => Some('\u{2019}'),
        "ldquo" => Some('\u{201C}'),
        "rdquo" => Some('\u{201D}'),
        "trade" => Some('\u{2122}'),
        "euro" => Some('\u{20AC}'),
        "pound" => Some('\u{00A3}'),
        "yen" => Some('\u{00A5}'),
        "cent" => Some('\u{00A2}'),
        "times" => Some('\u{00D7}'),
        "divide" => Some('\u{00F7}'),
        "plusmn" => Some('\u{00B1}'),
        "deg" => Some('\u{00B0}'),
        "laquo" => Some('\u{00AB}'),
        "raquo" => Some('\u{00BB}'),
        "bull" => Some('\u{2022}'),
        "middot" => Some('\u{00B7}'),
        "sect" => Some('\u{00A7}'),
        "para" => Some('\u{00B6}'),
        "larr" => Some('\u{2190}'),
        "uarr" => Some('\u{2191}'),
        "rarr" => Some('\u{2192}'),
        "darr" => Some('\u{2193}'),
        "shy" => Some('\u{00AD}'),
        "ensp" => Some('\u{2002}'),
        "emsp" => Some('\u{2003}'),
        "thinsp" => Some('\u{2009}'),
        "zwnj" => Some('\u{200C}'),
        "zwj" => Some('\u{200D}'),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_required_named_entities() {
        let input = concat!(
            "&amp;&lt;&gt;&quot;&apos;&nbsp;&copy;&reg;",
            "&mdash;&ndash;&hellip;&lsquo;&rsquo;&ldquo;&rdquo;",
        );
        let decoded = decode_entities(input);
        assert_eq!(
            decoded.as_ref(),
            concat!(
                "&<>\"'\u{00A0}\u{00A9}\u{00AE}",
                "\u{2014}\u{2013}\u{2026}\u{2018}\u{2019}\u{201C}\u{201D}",
            )
        );
    }

    #[test]
    fn decodes_decimal_and_hex_numeric_entities_safely() {
        assert_eq!(
            decode_entities("&#123;&#x1F;&#x1f600;").as_ref(),
            "{\u{001F}😀"
        );
        assert_eq!(decode_entities("&#0;").as_ref(), "\u{FFFD}");
        assert_eq!(decode_entities("&#xD800;").as_ref(), "\u{FFFD}");
        assert_eq!(decode_entities("&#999999999999999;").as_ref(), "\u{FFFD}");
        assert_eq!(
            decode_entities("a & b &#; &#x; &#12 &unknown;").as_ref(),
            "a & b &#; &#x; &#12 &unknown;"
        );
    }

    #[test]
    fn returns_borrowed_when_no_entity_is_present() {
        let input = "plain text with utf-8 áéíóú";
        assert!(matches!(decode_entities(input), Cow::Borrowed(_)));
    }
}
