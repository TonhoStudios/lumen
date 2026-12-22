//! String tokens in generated content.

pub(super) fn decode(input: &str) -> Option<String> {
    crate::css_string::decode_strings(input)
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
