use lumen_css::{compute_styles, parse_stylesheet};
use lumen_dom::Document;
use lumen_error::ScopedThreadLogDir;
use lumen_font::Font;
use lumen_layout::layout_and_build_display_list;
use lumen_limits::ResourceLimits;

fn positions(width: u32, clear: &str, br: bool) -> (f32, f32, f32, f32) {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let parent = doc.create_element("div", &[]).unwrap();
    let link = doc.create_element("a", &[]).unwrap();
    let bar = doc.create_element("nav", &[]).unwrap();
    let wrapper = doc.create_element("section", &[]).unwrap();
    doc.append_child(doc.root(), wrapper).unwrap();
    doc.append_child(wrapper, parent).unwrap();
    doc.append_child(parent, link).unwrap();
    if br {
        let line_break = doc.create_element("br", &[]).unwrap();
        doc.append_child(parent, line_break).unwrap();
    }
    doc.append_child(parent, bar).unwrap();
    let css = format!("section{{display:block}}div{{display:block;float:right}}a{{display:inline-block;width:50px;height:20px;margin-right:5px}}nav{{display:block;float:right;width:100px;height:40px;clear:{clear}}}");
    let sheet = parse_stylesheet(&css, &limits).unwrap();
    let styles = compute_styles(&doc, &[sheet], &limits).unwrap();
    let (tree, _) = layout_and_build_display_list(
        &doc,
        &styles,
        &Font::builtin_test_font(),
        width,
        400,
        &limits,
    )
    .unwrap();
    let a = tree.find_by_node(link).unwrap().geometry.border_rect;
    let b = tree.find_by_node(bar).unwrap().geometry.border_rect;
    (a.x, a.y, b.x, b.y)
}

#[test]
fn trailing_float_shares_available_space_with_the_preceding_inline_box() {
    let _logs = ScopedThreadLogDir::new_temp("float_pair");
    assert_eq!(positions(400, "none", false), (245.0, 0.0, 300.0, 0.0));
    assert_eq!(positions(155, "none", false), (0.0, 0.0, 55.0, 0.0));
}

#[test]
fn narrow_width_clearance_and_breaks_keep_the_float_below() {
    let _logs = ScopedThreadLogDir::new_temp("float_below");
    for (width, clear, br) in [
        (154, "none", false),
        (400, "both", false),
        (400, "none", true),
    ] {
        let (_, y, _, float_y) = positions(width, clear, br);
        assert!(float_y >= y + 20.0, "{width} {clear} {br} {float_y}");
    }
}
