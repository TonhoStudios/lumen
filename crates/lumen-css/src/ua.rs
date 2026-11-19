#![forbid(unsafe_code)]

//! Default HTML5 User-Agent stylesheet for Lumen.

use std::sync::OnceLock;

use lumen_limits::ResourceLimits;

use crate::parser::parse_stylesheet;
use crate::types::Stylesheet;

/// Raw CSS source for the default User-Agent stylesheet.
pub const DEFAULT_UA_CSS: &str = r#"
head, style, title, meta, link, script {
    display: none;
}

html, body, div, p, header, main, footer, section, article, nav, aside,
blockquote, pre, figure, figcaption, ul, ol, li,
h1, h2, h3, h4, h5, h6, hr {
    display: block;
}

span {
    display: inline;
}

body {
    margin: 8px;
}

p {
    margin-top: 1em;
    margin-bottom: 1em;
}

ul, ol {
    margin-top: 1em;
    margin-bottom: 1em;
    padding-left: 40px;
}

h1 {
    font-size: 2em;
    font-weight: 700;
    margin-top: 0.67em;
    margin-bottom: 0.67em;
}

h2 {
    font-size: 1.5em;
    font-weight: 700;
    margin-top: 0.83em;
    margin-bottom: 0.83em;
}

h3 {
    font-size: 1.17em;
    font-weight: 700;
    margin-top: 1em;
    margin-bottom: 1em;
}

h4 {
    font-size: 1em;
    font-weight: 700;
    margin-top: 1.33em;
    margin-bottom: 1.33em;
}

h5 {
    font-size: 0.83em;
    font-weight: 700;
    margin-top: 1.67em;
    margin-bottom: 1.67em;
}

h6 {
    font-size: 0.67em;
    font-weight: 700;
    margin-top: 2.33em;
    margin-bottom: 2.33em;
}

hr {
    margin-top: 0.5em;
    margin-bottom: 0.5em;
    border-top: 1px solid #808080;
}

strong, b {
    font-weight: 700;
}
"#;

static UA_STYLESHEET: OnceLock<Stylesheet> = OnceLock::new();

/// Returns the cached parsed default User-Agent stylesheet.
#[must_use]
pub fn default_ua_stylesheet() -> &'static Stylesheet {
    UA_STYLESHEET.get_or_init(|| {
        parse_stylesheet(DEFAULT_UA_CSS, &ResourceLimits::default())
            .unwrap_or_else(|_| Stylesheet::default())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_ua_stylesheet_parses_all_rules_cleanly() {
        let sheet = default_ua_stylesheet();
        assert!(sheet.rules.len() >= 14);
        assert!(sheet.rules.iter().any(|r| r
            .selectors
            .iter()
            .any(|s| s.parts.len() == 1 && s.parts[0].compound.tag.as_deref() == Some("body"))));
        assert!(sheet
            .rules
            .iter()
            .any(|r| r.selectors.iter().any(
                |s| s.parts.len() == 1 && s.parts[0].compound.tag.as_deref() == Some("script")
            )));
    }
}
