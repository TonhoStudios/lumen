//! Boxes placed above the top of the page keep the height of their content.

use lumen_css::{compute_styles, parse_stylesheet};
use lumen_dom::Document;
use lumen_error::ScopedThreadLogDir;
use lumen_font::Font;
use lumen_layout::{layout_with_state, LayoutInteractionState, ViewportScroll};
use lumen_limits::ResourceLimits;

#[test]
fn skip_links_hidden_above_the_page_do_not_stretch_into_it() {
    let _log = ScopedThreadLogDir::new_temp("negative_offsets");
    let limits = ResourceLimits::strict_for_tests();
    for extra in ["", "overflow:hidden;", "display:flow-root;"] {
        let mut doc = Document::new(limits);
        let link = doc.create_element("a", &[("href", "#main")]).unwrap();
        doc.append_child(doc.root(), link).unwrap();
        let text = doc.create_text("Skip to content").unwrap();
        doc.append_child(link, text).unwrap();
        let css = format!(
            "a{{position:absolute;top:-1000px;padding:12px 20px;font-size:14px;line-height:14px;{extra}}}"
        );
        let sheet = parse_stylesheet(&css, &limits).unwrap();
        let styles = compute_styles(&doc, &[sheet], &limits).unwrap();
        let (tree, _) = layout_with_state(
            &doc,
            &styles,
            &Font::builtin_test_font(),
            &Default::default(),
            400,
            300,
            ViewportScroll::default(),
            &LayoutInteractionState::default(),
            &limits,
        )
        .unwrap();
        let rect = tree.find_by_node(link).unwrap().geometry.border_rect;
        assert_eq!(rect.y, -1000.0, "{extra}");
        assert_eq!(
            rect.height, 38.0,
            "{extra}: 14px line and 12px padding on each side"
        );
    }
}
