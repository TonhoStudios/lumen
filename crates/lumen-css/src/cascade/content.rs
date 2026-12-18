//! String tokens in generated content.

pub(super) fn decode(input: &str) -> Option<String> {
    let mut chars = input.chars().peekable();
    let mut text = String::with_capacity(input.len());
    while let Some(quote) = chars.next() {
        if matches!(quote, ' ' | '\t' | '\n' | '\r' | '\x0c') {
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
                    '\r' => {
                        chars.next_if_eq(&'\n');
                    }
                    '\n' | '\x0c' => {}
                    c if c.is_ascii_hexdigit() => {
                        let mut code = c.to_digit(16)?;
                        for _ in 1..6 {
                            let Some(digit) = chars.next_if(char::is_ascii_hexdigit) else {
                                break;
                            };
                            code = code * 16 + digit.to_digit(16)?;
                        }
                        if chars.next_if(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'))
                            == Some('\r')
                        {
                            chars.next_if_eq(&'\n');
                        }
                        text.push(
                            char::from_u32(code)
                                .filter(|&c| c != '\0')
                                .unwrap_or(char::REPLACEMENT_CHARACTER),
                        );
                    }
                    c => text.push(c),
                },
                c => text.push(c),
            }
        }
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::super::{parse_css_content_value, ContentValue};

    #[test]
    fn generated_text_decodes_css_escapes() {
        for (raw, expected) in [
            (r#""\f019""#, "\u{f019}"),
            (r#""\000041b" ' \1f600  x'"#, "Ab 😀 x"),
            (r#""\"\\é""#, "\"\\é"),
            ("'a\\\r\nb'", "ab"),
            (r"'\0 \D800 \110000'", "���"),
        ] {
            assert_eq!(
                parse_css_content_value(raw),
                Some(ContentValue::Text(expected.into()))
            );
        }
        for raw in [r#""foo\""#, "'a\nb'", "'a' bogus 'b'"] {
            assert_eq!(parse_css_content_value(raw), None);
        }
    }
}
