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

a {
    display: inline;
    color: #0066cc;
}

img {
    display: inline-block;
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
    use crate::cascade::compute_styles;
    use crate::types::{ColorRgba, Display};
    use lumen_dom::Document;

    #[test]
    fn default_ua_stylesheet_parses_all_rules_cleanly() {
        let sheet = default_ua_stylesheet();
        assert!(sheet.rules.len() >= 16);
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
        assert!(sheet.rules.iter().any(|r| r
            .selectors
            .iter()
            .any(|s| s.parts.len() == 1 && s.parts[0].compound.tag.as_deref() == Some("a"))));
        assert!(sheet.rules.iter().any(|r| r
            .selectors
            .iter()
            .any(|s| s.parts.len() == 1 && s.parts[0].compound.tag.as_deref() == Some("img"))));
    }

    #[test]
    fn default_ua_rules_style_links_and_images() {
        let _log_scope = lumen_error::ScopedThreadLogDir::new_temp("css_ua_links_images");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let root = doc.root();
        let body = doc.create_element("body", &[]).unwrap();
        let link = doc
            .create_element("a", &[("href", "https://example.com")])
            .unwrap();
        let img = doc.create_element("img", &[("src", "pic.png")]).unwrap();
        doc.append_child(root, body).unwrap();
        doc.append_child(body, link).unwrap();
        doc.append_child(body, img).unwrap();

        let styles = compute_styles(&doc, &[], &limits).unwrap();
        assert_eq!(styles[link.0 as usize].display, Display::Inline);
        assert_eq!(
            styles[link.0 as usize].color,
            ColorRgba::rgb(0x00, 0x66, 0xcc)
        );
        assert_eq!(styles[img.0 as usize].display, Display::InlineBlock);

        // Author override must still take precedence over UA defaults.
        let author = parse_stylesheet("a { color: #ff0000; } img { display: block; }", &limits)
            .expect("author stylesheet");
        let overridden = compute_styles(&doc, &[author], &limits).unwrap();
        assert_eq!(overridden[link.0 as usize].color, ColorRgba::rgb(255, 0, 0));
        assert_eq!(overridden[img.0 as usize].display, Display::Block);
    }
}
