#![forbid(unsafe_code)]

//! Default HTML5 User-Agent stylesheet for Lumen.

use std::sync::OnceLock;

use lumen_limits::ResourceLimits;

use crate::parser::parse_stylesheet;
use crate::types::Stylesheet;

/// Raw CSS source for the default User-Agent stylesheet.
pub const DEFAULT_UA_CSS: &str = r#"
head, style, title, meta, link, script, template, noscript, area, base, basefont,
datalist, noembed, noframes, param, rp, [hidden], dialog:not([open]) {
    display: none;
}

dialog[open] {
    display: block;
    position: absolute;
    left: 0;
    right: 0;
    margin: auto;
    border: 1px solid light-dark(#000000, #ffffff);
    padding: 1em;
    background-color: Canvas;
    color: CanvasText;
}

html, body, div, p, header, main, footer, section, article, nav, aside,
blockquote, pre, figure, figcaption, ul, ol, li, menu, dl, dt, dd,
h1, h2, h3, h4, h5, h6, hr, hgroup, form, fieldset, legend, address, center,
details, summary, search, listing, plaintext, xmp, optgroup {
    display: block;
}

slot {
    display: contents;
}

details:not([open]) > :not(summary), [popover]:not(:popover-open) {
    display: none;
}

center {
    text-align: center;
}

center > table {
    margin-left: auto;
    margin-right: auto;
    text-align: initial;
}

dl, menu {
    margin-top: 1em;
    margin-bottom: 1em;
}

dd {
    margin-left: 40px;
}

menu {
    padding-left: 40px;
}

blockquote, figure {
    margin: 1em 40px;
}

fieldset {
    margin: 0 2px;
    padding: 0.35em 0.75em 0.625em;
    border: 2px solid #c0c0c0;
}

small, sub, sup {
    font-size: 0.83em;
}

mark {
    background-color: #ffff00;
    color: #000000;
}

span {
    display: inline;
}

pre, listing, xmp, plaintext {
    white-space: pre;
}

nobr {
    white-space: nowrap;
}

a {
    display: inline;
}

u, ins, a:link {
    text-decoration-line: underline;
}

s, strike, del {
    text-decoration-line: line-through;
}

a:link {
    color: light-dark(#0066cc, #9e9eff);
}

img, canvas, svg {
    display: inline-block;
}

body {
    margin: 8px;
}

p {
    margin-top: 1em;
    margin-bottom: 1em;
}

li { display: list-item; }
ol { list-style-type: decimal; }
ul, menu { list-style-type: disc; }
ul ul, ol ul { list-style-type: circle; }
ul ul ul, ol ul ul { list-style-type: square; }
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

i, em, cite, var, dfn, address {
    font-style: italic;
}

table {
    display: table;
}

tr {
    display: table-row;
}

td, th {
    display: table-cell;
    padding: 4px;
}

th {
    font-weight: 700;
    text-align: center;
}

button {
    display: inline-block;
    padding: 4px 10px;
    border: 1px solid light-dark(#64748b, #8b9bb0);
    border-radius: 4px;
    background-color: light-dark(#e2e8f0, #3b4250);
    color: light-dark(#0f172a, #f1f5f9);
    text-align: center;
}

input {
    display: inline-block;
    padding: 3px 6px;
    border: 1px solid light-dark(#94a3b8, #64748b);
    background-color: light-dark(#ffffff, #1e1e1e);
    color: light-dark(#0f172a, #f1f5f9);
}

input[type="submit"], input[type="button"], input[type="reset"] {
    padding: 4px 10px;
    border: 1px solid light-dark(#64748b, #8b9bb0);
    border-radius: 4px;
    background-color: light-dark(#e2e8f0, #3b4250);
}

input[type="checkbox"], input[type="radio"] {
    box-sizing: border-box;
    padding: 0;
    border: 0;
    background: none;
}

select {
    display: inline-block;
    padding: 2px 6px;
    border: 1px solid light-dark(#64748b, #8b9bb0);
    border-radius: 3px;
    background-color: light-dark(#ffffff, #1e1e1e);
    color: light-dark(#0f172a, #f1f5f9);
}

textarea {
    white-space: pre-wrap;
    display: inline-block;
    padding: 4px 6px;
    border: 1px solid light-dark(#94a3b8, #64748b);
    background-color: light-dark(#ffffff, #1e1e1e);
    color: light-dark(#0f172a, #f1f5f9);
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
    use crate::types::{ColorRgba, Display, Edges};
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
        // An `a` without `href` is not a link: it keeps the inherited text color.
        let anchor = doc.create_element("a", &[("name", "top")]).unwrap();
        doc.append_child(root, body).unwrap();
        doc.append_child(body, link).unwrap();
        doc.append_child(body, img).unwrap();
        doc.append_child(body, anchor).unwrap();

        let styles = compute_styles(&doc, &[], &limits).unwrap();
        assert_eq!(styles[link.0 as usize].display, Display::Inline);
        assert_eq!(
            styles[link.0 as usize].color,
            ColorRgba::rgb(0x00, 0x66, 0xcc)
        );
        assert_eq!(styles[img.0 as usize].display, Display::InlineBlock);
        assert_eq!(styles[anchor.0 as usize].display, Display::Inline);
        assert_eq!(
            styles[anchor.0 as usize].color,
            styles[body.0 as usize].color
        );

        // Author override must still take precedence over UA defaults.
        let author = parse_stylesheet("a { color: #ff0000; } img { display: block; }", &limits)
            .expect("author stylesheet");
        let overridden = compute_styles(&doc, &[author], &limits).unwrap();
        assert_eq!(overridden[link.0 as usize].color, ColorRgba::rgb(255, 0, 0));
        assert_eq!(overridden[img.0 as usize].display, Display::Block);
    }

    #[test]
    fn default_ua_rules_hide_hidden_template_and_closed_dialogs() {
        let _log_scope = lumen_error::ScopedThreadLogDir::new_temp("css_ua_hidden");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let root = doc.root();
        let body = doc.create_element("body", &[]).unwrap();
        let hidden = doc.create_element("div", &[("hidden", "")]).unwrap();
        let template = doc.create_element("template", &[]).unwrap();
        let closed = doc.create_element("dialog", &[]).unwrap();
        let open = doc.create_element("dialog", &[("open", "")]).unwrap();
        doc.append_child(root, body).unwrap();
        for id in [hidden, template, closed, open] {
            doc.append_child(body, id).unwrap();
        }

        let styles = compute_styles(&doc, &[], &limits).unwrap();
        assert_eq!(styles[hidden.0 as usize].display, Display::None);
        assert_eq!(styles[template.0 as usize].display, Display::None);
        assert_eq!(styles[closed.0 as usize].display, Display::None);
        assert_eq!(styles[open.0 as usize].display, Display::Block);

        // An author rule still wins over the UA `[hidden]` rule, as in browsers.
        let author = crate::parser::parse_stylesheet("div { display: flex; }", &limits).unwrap();
        let styles = compute_styles(&doc, &[author], &limits).unwrap();
        assert_eq!(styles[hidden.0 as usize].display, Display::Flex);
    }

    #[test]
    fn default_ua_rules_style_tables_and_form_controls() {
        let _log_scope = lumen_error::ScopedThreadLogDir::new_temp("css_ua_tables_forms");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let root = doc.root();
        let body = doc.create_element("body", &[]).unwrap();
        let table = doc.create_element("table", &[]).unwrap();
        let tr = doc.create_element("tr", &[]).unwrap();
        let th = doc.create_element("th", &[]).unwrap();
        let td = doc.create_element("td", &[]).unwrap();
        let button = doc.create_element("button", &[]).unwrap();
        let input = doc.create_element("input", &[]).unwrap();
        let textarea = doc.create_element("textarea", &[]).unwrap();

        doc.append_child(root, body).unwrap();
        doc.append_child(body, table).unwrap();
        doc.append_child(table, tr).unwrap();
        doc.append_child(tr, th).unwrap();
        doc.append_child(tr, td).unwrap();
        doc.append_child(body, button).unwrap();
        doc.append_child(body, input).unwrap();
        doc.append_child(body, textarea).unwrap();

        let styles = compute_styles(&doc, &[], &limits).unwrap();

        assert_eq!(styles[table.0 as usize].display, Display::Table);
        assert_eq!(styles[tr.0 as usize].display, Display::TableRow);
        assert_eq!(styles[th.0 as usize].display, Display::TableCell);
        assert_eq!(styles[th.0 as usize].padding, Edges::all(4.0));
        assert_eq!(styles[th.0 as usize].font_weight, 700);
        assert_eq!(styles[td.0 as usize].display, Display::TableCell);
        assert_eq!(styles[td.0 as usize].padding, Edges::all(4.0));
        assert_eq!(styles[td.0 as usize].font_weight, 400);

        let btn_s = &styles[button.0 as usize];
        assert_eq!(btn_s.display, Display::InlineBlock);
        assert_eq!(
            btn_s.padding,
            Edges {
                top: 4.0,
                right: 10.0,
                bottom: 4.0,
                left: 10.0
            }
        );
        assert_eq!(btn_s.border_width, Edges::all(1.0));
        assert_eq!(btn_s.border_colors[0], ColorRgba::rgb(0x64, 0x74, 0x8b));
        assert_eq!(btn_s.background_color, ColorRgba::rgb(0xe2, 0xe8, 0xf0));
        assert_eq!(btn_s.color, ColorRgba::rgb(0x0f, 0x17, 0x2a));

        let input_s = &styles[input.0 as usize];
        assert_eq!(input_s.display, Display::InlineBlock);
        assert_eq!(
            input_s.padding,
            Edges {
                top: 3.0,
                right: 6.0,
                bottom: 3.0,
                left: 6.0
            }
        );
        assert_eq!(input_s.border_width, Edges::all(1.0));
        assert_eq!(input_s.border_colors[0], ColorRgba::rgb(0x94, 0xa3, 0xb8));
        assert_eq!(input_s.background_color, ColorRgba::WHITE);
        assert_eq!(input_s.color, ColorRgba::rgb(0x0f, 0x17, 0x2a));

        let ta_s = &styles[textarea.0 as usize];
        assert_eq!(ta_s.display, Display::InlineBlock);
        assert_eq!(
            ta_s.padding,
            Edges {
                top: 4.0,
                right: 6.0,
                bottom: 4.0,
                left: 6.0
            }
        );
        assert_eq!(ta_s.border_width, Edges::all(1.0));
        assert_eq!(ta_s.border_colors[0], ColorRgba::rgb(0x94, 0xa3, 0xb8));
        assert_eq!(ta_s.background_color, ColorRgba::WHITE);
        assert_eq!(ta_s.color, ColorRgba::rgb(0x0f, 0x17, 0x2a));
    }
}
