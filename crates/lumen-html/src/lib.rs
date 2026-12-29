#![forbid(unsafe_code)]

//! Safe HTML5 tokenizer and tree builder for Lumen.

pub mod encoding;
mod entities;
mod tokenizer;
mod tree_builder;

use lumen_dom::Document;
pub use lumen_dom::StylesheetSource;
use lumen_error::{ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};

/// Replaces the character references (`&amp;`, `&#233;`) of `html` with the characters they name.
#[must_use]
pub fn decode_text(html: &str) -> std::borrow::Cow<'_, str> {
    entities::decode_entities(html)
}

/// Result of parsing an HTML5 document under configured resource limits.
#[derive(Debug, Clone)]
pub struct HtmlParseOutput {
    /// Arena-backed DOM tree produced from the HTML input.
    pub document: Document,
    /// CSS source strings extracted from `<style>` elements in document order.
    pub stylesheets: Vec<String>,
    /// Stylesheet sources (`<style>` inline blocks and `<link rel="stylesheet" href="...">` links) in document order.
    pub stylesheet_sources: Vec<StylesheetSource>,
    /// Non-fatal medium-tier errors (such as DOM truncation or oversized attribute truncation).
    pub warnings: Vec<LumenError>,
}

/// Tokenizes and parses `html` into a [`Document`] while enforcing [`ResourceLimits`].
///
/// Exceeding `limits.max_html_bytes` logs a `Medium` HTML error and returns `Err`.
/// Exceeding `max_dom_nodes`, `max_dom_depth`, or `max_attributes_per_element`
/// logs a `Medium` warning into [`HtmlParseOutput::warnings`] and returns a cleanly
/// truncated DOM without panicking.
pub fn parse_html(html: &str, limits: &ResourceLimits) -> Result<HtmlParseOutput, LumenError> {
    parse_html_with_scripting(html, limits, false)
}

/// [`parse_html`] with the HTML scripting flag: when `scripting_enabled`, the content of a
/// `<noscript>` element is one raw text node instead of markup.
pub fn parse_html_with_scripting(
    html: &str,
    limits: &ResourceLimits,
    scripting_enabled: bool,
) -> Result<HtmlParseOutput, LumenError> {
    if let Err(violation) = check_limit(LimitKind::HtmlBytes, html.len(), limits.max_html_bytes) {
        return Err(lumen_error::record(
            ErrorTier::Medium,
            Subsystem::Html,
            violation.kind.as_str(),
            violation.to_string(),
        ));
    }

    Ok(tree_builder::build_tree(html, limits, scripting_enabled))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_dom::NodeKind;

    #[test]
    fn noscript_is_raw_text_when_scripting_is_enabled() {
        let html = "<html><head><noscript><style>p{}</style></noscript></head>\
                    <body><noscript><p>a &amp; b</p></NOSCRIPT><i>after</i></body></html>";
        let limits = ResourceLimits::default();
        let out = parse_html_with_scripting(html, &limits, true).expect("parse");
        let doc = &out.document;
        let found = doc.elements_by_tag_name("noscript");
        assert_eq!(found.len(), 2);
        for (node, text) in found
            .into_iter()
            .zip(["<style>p{}</style>", "<p>a &amp; b</p>"])
        {
            let children = doc.children(node);
            assert_eq!(children.len(), 1);
            assert!(matches!(
                doc.node(children[0]).map(|n| &n.kind),
                Some(NodeKind::Text(held)) if held == text
            ));
        }
        assert!(out.stylesheets.is_empty());
        assert_eq!(doc.elements_by_tag_name("i").len(), 1);

        let plain = parse_html(html, &limits).expect("parse");
        assert_eq!(plain.document.elements_by_tag_name("p").len(), 1);
    }

    #[test]
    fn parses_full_document_with_styles_inline_style_and_entities() {
        let html = concat!(
            "<!DOCTYPE html>\n",
            "<!-- header comment -->\n",
            "<html lang=\"en\">\n",
            "  <head>\n",
            "    <meta charset=\"utf-8\">\n",
            "    <title>Lumen &amp; Web &#x1F600;</title>\n",
            "    <style>body { color: #222; } h1 > span { margin: 0; }</style>\n",
            "  </head>\n",
            "  <body class=\"page main\" id=\"root\">\n",
            "    <style>.card { padding: 12px; }</style>\n",
            "    <div id=hero class='card  featured' style=\"background: #fff\" ",
            "data-quote=\"&ldquo;Hello&rdquo; &mdash; &copy;\">\n",
            "      <p>Price: &pound;10 &hellip; Line<br/>Next</p>\n",
            "    </div>\n",
            "    <script>const ok = a < b && c > d;</script>\n",
            "  </body>\n",
            "</html>\n",
        );

        let out = parse_html(html, &ResourceLimits::default()).expect("parse full html");
        assert!(out.warnings.is_empty());
        assert_eq!(
            out.stylesheets,
            vec![
                "body { color: #222; } h1 > span { margin: 0; }".to_string(),
                ".card { padding: 12px; }".to_string(),
            ]
        );
        assert_eq!(out.document.collect_style_texts(), out.stylesheets);

        let body_id = out.document.elements_by_tag_name("body")[0];
        let body_node = out.document.node(body_id).expect("body");
        let NodeKind::Element(ref body_data) = body_node.kind else {
            panic!("expected body element");
        };
        assert_eq!(body_data.id.as_deref(), Some("root"));
        assert!(body_data.has_class("page"));
        assert!(body_data.has_class("main"));

        let hero_id = out.document.get_element_by_id("hero").expect("hero");
        let hero_node = out.document.node(hero_id).expect("hero");
        let NodeKind::Element(ref hero_data) = hero_node.kind else {
            panic!("expected hero element");
        };
        assert_eq!(hero_data.classes, vec!["card", "featured"]);
        assert_eq!(hero_data.inline_style.as_deref(), Some("background: #fff"));
        assert_eq!(
            hero_data.attr_value(out.document.interner(), "data-quote"),
            Some("\u{201C}Hello\u{201D} \u{2014} \u{00A9}")
        );

        let br_nodes = out.document.elements_by_tag_name("br");
        assert_eq!(br_nodes.len(), 1);
        assert!(out.document.children(br_nodes[0]).is_empty());
    }

    #[test]
    fn drops_the_newline_right_after_a_pre_start_tag() {
        let html = "<pre>\n  a\n b</pre><pre>\r\nx</pre><p>\nkept</p>";
        let out = parse_html(html, &ResourceLimits::default()).expect("parse");
        let doc = &out.document;
        let html_id = doc.children(doc.root())[0];
        let body = doc.children(html_id)[1];
        let blocks = doc.children(body);
        assert_eq!(doc.text_content(blocks[0]), "  a\n b");
        assert_eq!(doc.text_content(blocks[1]), "x");
        assert_eq!(doc.text_content(blocks[2]), "\nkept");
    }

    #[test]
    fn creates_implicit_html_head_body_structure_for_fragments() {
        let html = "<style>p{color:blue}</style><p>Hello</p>";
        let out = parse_html(html, &ResourceLimits::default()).expect("parse fragment");
        assert!(out.warnings.is_empty());

        let root_children = out.document.children(out.document.root());
        assert_eq!(root_children.len(), 1);
        let html_id = root_children[0];
        assert_eq!(out.document.tag_name(html_id), Some("html"));

        let html_children = out.document.children(html_id);
        assert_eq!(html_children.len(), 2);
        assert_eq!(out.document.tag_name(html_children[0]), Some("head"));
        assert_eq!(out.document.tag_name(html_children[1]), Some("body"));
        assert_eq!(out.stylesheets, vec!["p{color:blue}".to_string()]);
    }

    #[test]
    fn options_and_their_groups_end_where_the_next_one_starts() {
        let html = "<select><option>a<option>b<optgroup label=g><option>c<optgroup label=h>\
            <option>d</select><p>after";
        let doc = parse_html(html, &ResourceLimits::default())
            .expect("parse options")
            .document;
        let texts = |tag: &str| {
            let found = doc.elements_by_tag_name(tag).into_iter();
            found.map(|id| doc.text_content(id)).collect::<Vec<_>>()
        };
        assert_eq!(texts("option"), ["a", "b", "c", "d"]);
        assert_eq!(texts("optgroup"), ["c", "d"]);
        assert_eq!(texts("select"), ["abcd"]);
    }

    #[test]
    fn implicitly_closes_paragraphs_and_list_items_and_recovers_malformed_tags() {
        let html = concat!(
            "<p>A<div>B</div>",
            "<p>C<hr>D",
            "<ul><li>One<li>Two<ul><li>Sub1<li>Sub2</ul><li>Three</ul>",
            "<b><i>Bold</b></i></p></body>",
        );
        let out = parse_html(html, &ResourceLimits::default()).expect("parse implicit closes");
        assert!(out.warnings.is_empty());

        let body = out.document.elements_by_tag_name("body")[0];
        let body_children = out.document.children(body);
        let child_tags: Vec<Option<&str>> = body_children
            .iter()
            .map(|&id| out.document.tag_name(id))
            .collect();
        assert_eq!(
            child_tags,
            vec![
                Some("p"),
                Some("div"),
                Some("p"),
                Some("hr"),
                None, // "D" text node
                Some("ul"),
                Some("b"),
            ]
        );

        let uls = out.document.elements_by_tag_name("ul");
        assert_eq!(uls.len(), 2);
        assert_eq!(out.document.children(uls[0]).len(), 3);
        assert_eq!(out.document.children(uls[1]).len(), 2);
    }

    #[test]
    fn rejects_html_exceeding_max_html_bytes_with_medium_error() {
        let log_scope = lumen_error::ScopedThreadLogDir::new_temp("html_max_bytes");
        let limits = ResourceLimits {
            max_html_bytes: 16,
            ..ResourceLimits::strict_for_tests()
        };
        let err = parse_html(
            "<div>this html is way longer than sixteen bytes</div>",
            &limits,
        )
        .expect_err("must reject oversized html");

        assert_eq!(err.tier, ErrorTier::Medium);
        assert_eq!(err.subsystem, Subsystem::Html);
        assert_eq!(err.code, "HTML_BYTES");
        assert!(log_scope.path().join("medium.jsonl").exists());
    }

    #[test]
    fn truncates_cleanly_on_max_dom_nodes_and_max_dom_depth() {
        let _log_scope = lumen_error::ScopedThreadLogDir::new_temp("html_dom_trunc");
        let node_limits = ResourceLimits {
            max_dom_nodes: 8,
            ..ResourceLimits::strict_for_tests()
        };
        let many_divs = "<div>x</div>".repeat(30);
        let out_nodes = parse_html(&many_divs, &node_limits).expect("truncated nodes");
        assert_eq!(out_nodes.document.node_count(), 8);
        assert_eq!(out_nodes.warnings.len(), 1);
        assert_eq!(out_nodes.warnings[0].code, LimitKind::DomNodes.as_str());

        let depth_limits = ResourceLimits {
            max_dom_depth: 5,
            ..ResourceLimits::strict_for_tests()
        };
        let deep = format!("{}{}", "<div>".repeat(25), "</div>".repeat(25));
        let out_depth = parse_html(&deep, &depth_limits).expect("depth-truncated output");
        assert_eq!(out_depth.warnings.len(), 1);
        assert_eq!(out_depth.warnings[0].code, LimitKind::DomDepth.as_str());
        for id in out_depth.document.descendants(out_depth.document.root()) {
            assert!(out_depth.document.node(id).expect("node").depth <= 5);
        }
    }

    #[test]
    fn slices_large_multibyte_utf8_text_and_caps_attributes_safely() {
        let _log_scope = lumen_error::ScopedThreadLogDir::new_temp("html_utf8_slice");
        let limits = ResourceLimits {
            max_string_bytes: 7,
            max_attributes_per_element: 2,
            ..ResourceLimits::strict_for_tests()
        };
        let payload = "áéíóú🚀";
        let html = format!("<p title=\"abcdefghij\" a=1 b=2 c=3>{payload}</p>");
        let out = parse_html(&html, &limits).expect("parse utf8 slicing");

        let has_attr_warning = out
            .warnings
            .iter()
            .any(|w| w.code == LimitKind::AttributesPerElement.as_str());
        let has_str_warning = out
            .warnings
            .iter()
            .any(|w| w.code == LimitKind::StringBytes.as_str());
        assert!(has_attr_warning);
        assert!(has_str_warning);

        let p_id = out.document.elements_by_tag_name("p")[0];
        let NodeKind::Element(ref p_data) = out.document.node(p_id).expect("p").kind else {
            panic!("expected element");
        };
        assert_eq!(p_data.attributes.len(), 2);
        assert_eq!(
            p_data.attr_value(out.document.interner(), "title"),
            Some("abcdefg")
        );

        let mut reassembled = String::new();
        for child_id in out.document.children(p_id) {
            if let Some(node) = out.document.node(child_id) {
                if let NodeKind::Text(ref s) = node.kind {
                    assert!(s.len() <= limits.max_string_bytes);
                    reassembled.push_str(s);
                }
            }
        }
        assert_eq!(reassembled, payload);
    }

    #[test]
    fn handles_over_ten_thousand_nodes_and_default_limit_without_panic() {
        let _log_scope = lumen_error::ScopedThreadLogDir::new_temp("html_10k_nodes");
        let items = "<span>a</span>".repeat(6_000);
        let html = format!("<div>{items}</div>");

        // Above 10,000 nodes when budget allows it:
        let large_limits = ResourceLimits {
            max_dom_nodes: 20_000,
            max_html_bytes: 1024 * 1024,
            ..ResourceLimits::default()
        };
        let full = parse_html(&html, &large_limits).expect("parse >10k nodes");
        assert!(full.warnings.is_empty());
        assert!(full.document.node_count() > 10_000);

        // Hitting default 10,000 limit cleanly without panic:
        let default_out =
            parse_html(&html, &ResourceLimits::default()).expect("default truncation");
        assert_eq!(default_out.document.node_count(), 10_000);
        assert_eq!(default_out.warnings.len(), 1);
        assert_eq!(default_out.warnings[0].code, LimitKind::DomNodes.as_str());
    }

    #[test]
    fn collects_ordered_stylesheet_sources_images_and_preserves_stylesheets_compat() {
        let html = concat!(
            "<!DOCTYPE html>\n",
            "<html>\n",
            "  <head>\n",
            "    <link rel=\"icon\" href=\"favicon.ico\">\n",
            "    <link rel=\"stylesheet\" href=\"reset.css\">\n",
            "    <style>body { margin: 0; }</style>\n",
            "    <link rel=\"alternate stylesheet\" href=\"  dark.css \">\n",
            "    <link rel=\"preload\" href=\"font.woff2\">\n",
            "    <link rel=\"stylesheets\" href=\"typo.css\">\n",
            "    <link rel=\"stylesheet\">\n",
            "    <link rel=\"stylesheet\" href=\"   \">\n",
            "  </head>\n",
            "  <body>\n",
            "    <img src=\"  /img/hero.png \">\n",
            "    <style>.card { padding: 12px; }</style>\n",
            "    <link rel=\"StyleSheet alternate\" href=\"theme.css?a=1&amp;b=2\">\n",
            "    <img alt=\"no-src\">\n",
            "    <img src=\"\">\n",
            "    <div><img src=\"nested.webp\" /></div>\n",
            "  </body>\n",
            "</html>\n",
        );

        let out = parse_html(html, &ResourceLimits::default()).expect("parse html");
        assert!(out.warnings.is_empty());

        assert_eq!(
            out.stylesheet_sources,
            vec![
                StylesheetSource::ExternalHref("reset.css".to_string()),
                StylesheetSource::Inline("body { margin: 0; }".to_string()),
                StylesheetSource::ExternalHref("dark.css".to_string()),
                StylesheetSource::Inline(".card { padding: 12px; }".to_string()),
                StylesheetSource::ExternalHref("theme.css?a=1&b=2".to_string()),
            ]
        );
        assert_eq!(
            out.document.collect_stylesheet_sources(),
            out.stylesheet_sources
        );

        assert_eq!(
            out.stylesheets,
            vec![
                "body { margin: 0; }".to_string(),
                ".card { padding: 12px; }".to_string(),
            ]
        );
        assert_eq!(out.document.collect_style_texts(), out.stylesheets);

        assert_eq!(
            out.document.collect_image_srcs(),
            vec!["/img/hero.png".to_string(), "nested.webp".to_string()]
        );
    }

    #[test]
    fn svg_elements_may_close_themselves() {
        let html = concat!(
            "<svg><g/><use/><stop/><path><title>name</title></path>",
            "<foreignobject><div/>text</foreignobject></svg><p/>after",
        );
        let out = parse_html(html, &ResourceLimits::default()).expect("parse");
        let doc = &out.document;
        let svg = doc.elements_by_tag_name("svg")[0];
        let tags: Vec<_> = doc
            .children(svg)
            .iter()
            .map(|id| doc.tag_name(*id).unwrap())
            .collect();
        assert_eq!(tags, ["g", "use", "stop", "path", "foreignobject"]);
        let path = doc.elements_by_tag_name("path")[0];
        assert_eq!(doc.children(path).len(), 1);
        // HTML elements ignore the slash.
        for tag in ["div", "p"] {
            let element = doc.elements_by_tag_name(tag)[0];
            assert_eq!(doc.children(element).len(), 1, "{tag}");
        }
    }

    #[test]
    fn parses_inline_svg_shape_elements_as_siblings() {
        let html = concat!(
            "<svg width=\"100\" height=\"60\">",
            "<rect width=\"40\" height=\"20\"/>",
            "<circle cx=\"50\" cy=\"30\" r=\"10\"/>",
            "<path d=\"M 0 0 L 10 10 Z\"/>",
            "</svg>",
            "<svg>",
            "<rect width=\"10\" height=\"10\"></rect>",
            "<line x1=\"0\" y1=\"0\" x2=\"10\" y2=\"10\"></line>",
            "<polyline points=\"0,0 5,5\"></polyline>",
            "<polygon points=\"0,0 5,0 5,5\"></polygon>",
            "</svg>",
            "<p>after</p>",
        );

        let out = parse_html(html, &ResourceLimits::default()).expect("parse inline svg");
        assert!(out.warnings.is_empty());

        let body_id = out.document.elements_by_tag_name("body")[0];
        let body_children = out.document.children(body_id);
        let body_tags: Vec<Option<&str>> = body_children
            .iter()
            .map(|&id| out.document.tag_name(id))
            .collect();
        assert_eq!(body_tags, vec![Some("svg"), Some("svg"), Some("p")]);

        let first_svg = body_children[0];
        let first_children = out.document.children(first_svg);
        let first_tags: Vec<Option<&str>> = first_children
            .iter()
            .map(|&id| out.document.tag_name(id))
            .collect();
        assert_eq!(first_tags, vec![Some("rect"), Some("circle"), Some("path")]);
        for shape_id in first_children {
            assert!(out.document.children(shape_id).is_empty());
        }

        let second_svg = body_children[1];
        let second_children = out.document.children(second_svg);
        let second_tags: Vec<Option<&str>> = second_children
            .iter()
            .map(|&id| out.document.tag_name(id))
            .collect();
        assert_eq!(
            second_tags,
            vec![
                Some("rect"),
                Some("line"),
                Some("polyline"),
                Some("polygon"),
            ]
        );
        for shape_id in second_children {
            assert!(out.document.children(shape_id).is_empty());
        }
    }

    /// The tag names of the element children of `id`.
    fn child_tags(doc: &lumen_dom::Document, id: lumen_dom::NodeId) -> Vec<&str> {
        doc.children(id)
            .iter()
            .filter_map(|child| doc.tag_name(*child))
            .collect()
    }

    #[test]
    fn html_tags_break_out_of_an_unclosed_svg() {
        let html = concat!(
            "<body><svg style=\"visibility:hidden\"><symbol id=\"a\"><path d=\"M0 0\"/>",
            "</symbol><div id=\"app\">Hello</div><p>after</p>",
        );
        let out = parse_html(html, &ResourceLimits::default()).expect("parse");
        let doc = &out.document;
        let body = doc.elements_by_tag_name("body")[0];
        assert_eq!(child_tags(doc, body), ["svg", "div", "p"]);
        let svg = doc.elements_by_tag_name("svg")[0];
        assert_eq!(child_tags(doc, svg), ["symbol"]);
        let app = doc.elements_by_tag_name("div")[0];
        assert_eq!(doc.parent_element(app), Some(body));
        assert_eq!(doc.text_content(app), "Hello");
    }

    #[test]
    fn html_integration_points_keep_html_inside_svg() {
        let html = concat!(
            "<svg><foreignObject><div>Inside</div><span>too</span></foreignObject>",
            "<desc><b>name</b></desc></svg>",
            "<math><mi><b>bold</b></mi><mrow><p>out</p></mrow></math>",
        );
        let out = parse_html(html, &ResourceLimits::default()).expect("parse");
        let doc = &out.document;
        let foreign = doc.elements_by_tag_name("foreignobject")[0];
        assert_eq!(child_tags(doc, foreign), ["div", "span"]);
        let desc = doc.elements_by_tag_name("desc")[0];
        assert_eq!(child_tags(doc, desc), ["b"]);
        let mi = doc.elements_by_tag_name("mi")[0];
        assert_eq!(child_tags(doc, mi), ["b"]);
        // A `<p>` in MathML outside a text integration point closes the `<math>`.
        let body = doc.elements_by_tag_name("body")[0];
        assert_eq!(child_tags(doc, body), ["svg", "math", "p"]);
    }

    #[test]
    fn nested_svg_stays_svg_and_only_html_tags_break_out() {
        let html = concat!(
            "<div id=\"outer\"><svg><g><path d=\"M0 0\"/><a href=\"#x\"><use href=\"#a\"/></a>",
            "<svg><circle/><font>kept</font><font size=\"2\">out</font></svg></g></svg>",
            "<svg><g></p>end</div>",
        );
        let out = parse_html(html, &ResourceLimits::default()).expect("parse");
        let doc = &out.document;
        let outer = doc.elements_by_tag_name("div")[0];
        let g = doc.elements_by_tag_name("g")[0];
        assert_eq!(child_tags(doc, g), ["path", "a", "svg"]);
        let inner = doc.elements_by_tag_name("svg")[1];
        // `<font>` without color, face or size is an SVG element.
        assert_eq!(child_tags(doc, inner), ["circle", "font"]);
        let fonts = doc.elements_by_tag_name("font");
        assert_eq!(doc.parent_element(fonts[1]), Some(outer));
        // `</p>` ends the SVG.
        let last_svg = doc.elements_by_tag_name("svg")[2];
        assert_eq!(doc.parent_element(last_svg), Some(outer));
        assert!(doc.text_content(last_svg).is_empty());
        assert!(doc.text_content(outer).ends_with("end"));
    }
}
