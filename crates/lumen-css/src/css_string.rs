//! CSS string tokens and escapes (CSS Syntax 3, sections 4.3.5 and 4.3.7).

use std::iter::Peekable;
use std::str::Chars;

const WHITESPACE: [char; 5] = [' ', '\t', '\n', '\r', '\x0c'];

/// The text of one or more string tokens separated by whitespace (`"a" 'b'`), escapes
/// decoded; `None` if anything else is there or a string is not closed properly.
pub(crate) fn decode_strings(input: &str) -> Option<String> {
    let mut chars = input.chars().peekable();
    let mut text = String::with_capacity(input.len());
    while let Some(quote) = chars.next() {
        if WHITESPACE.contains(&quote) {
            continue;
        }
        if !matches!(quote, '\'' | '"') {
            return None;
        }
        loop {
            match chars.next()? {
                c if c == quote => break,
                '\n' | '\r' | '\x0c' => return None,
                '\\' => match chars.next()? {
                    // An escaped newline continues the string.
                    '\r' => {
                        chars.next_if_eq(&'\n');
                    }
                    '\n' | '\x0c' => {}
                    c => push_escape(c, &mut chars, &mut text),
                },
                c => text.push(c),
            }
        }
    }
    Some(text)
}

/// The value of an unquoted `url(...)`, escapes decoded.
pub(crate) fn decode_unquoted(input: &str) -> String {
    if !input.contains('\\') {
        return input.to_owned();
    }
    let mut chars = input.chars().peekable();
    let mut text = String::with_capacity(input.len());
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(next) => push_escape(next, &mut chars, &mut text),
                None => text.push(char::REPLACEMENT_CHARACTER),
            },
            c => text.push(c),
        }
    }
    text
}

/// Decodes the escape whose first character after the backslash is `first`.
fn push_escape(first: char, chars: &mut Peekable<Chars<'_>>, text: &mut String) {
    let Some(mut code) = first.to_digit(16) else {
        text.push(first);
        return;
    };
    for _ in 1..6 {
        let Some(digit) = chars.next_if(char::is_ascii_hexdigit) else {
            break;
        };
        code = code * 16 + digit.to_digit(16).unwrap_or(0);
    }
    // One whitespace character after the hex digits belongs to the escape.
    if chars.next_if(|c| WHITESPACE.contains(c)) == Some('\r') {
        chars.next_if_eq(&'\n');
    }
    text.push(
        char::from_u32(code)
            .filter(|&c| c != '\0')
            .unwrap_or(char::REPLACEMENT_CHARACTER),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unquoted_urls_decode_their_escapes() {
        assert_eq!(decode_unquoted("a.png"), "a.png");
        assert_eq!(decode_unquoted(r"a\(1\).png"), "a(1).png");
        assert_eq!(decode_unquoted(r"data:,\3c svg"), "data:,<svg");
        assert_eq!(decode_unquoted("end\\"), "end\u{fffd}");
    }
}
