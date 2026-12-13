//! Cascade across shadow trees: sheets scoped to their tree, `:host`, and inheritance from the
//! host into its shadow tree.
use lumen_dom::Document;
use lumen_limits::ResourceLimits;

use crate::cascade::compute_styles;
use crate::parser::parse_stylesheet;
use crate::types::ColorRgba;

#[test]
fn shadow_sheets_reach_their_tree_and_host_and_inheritance_crosses_into_it() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let root = doc.root();
    let host = doc.create_element("x-app", &[("class", "dark")]).unwrap();
    doc.append_child(root, host).unwrap();
    let plain_host = doc.create_element("x-app", &[]).unwrap();
    doc.append_child(root, plain_host).unwrap();
    let shadow = doc.attach_shadow(host).unwrap();
    let inner = doc.create_element("span", &[]).unwrap();
    doc.append_child(shadow, inner).unwrap();
    let plain_shadow = doc.attach_shadow(plain_host).unwrap();

    let page = parse_stylesheet(
        "x-app { color: rgb(255, 0, 0) } span { width: 5px }",
        &limits,
    )
    .unwrap();
    let mut scoped = parse_stylesheet(
        ":host(.dark) { color: rgb(0, 0, 255) } span { height: 7px }",
        &limits,
    )
    .unwrap();
    scoped.scope = Some(shadow.0 as usize);
    let mut other = parse_stylesheet(":host { height: 9px }", &limits).unwrap();
    other.scope = Some(plain_shadow.0 as usize);

    let styles = compute_styles(&doc, &[scoped, other, page], &limits).unwrap();
    let blue = ColorRgba::rgb(0, 0, 255);
    // The page's rule wins over `:host` at equal specificity only when it comes later; here
    // `:host(.dark)` is more specific, so the host turns blue and its shadow tree inherits it.
    assert_eq!(styles[host.0 as usize].color, blue);
    assert_eq!(styles[inner.0 as usize].color, blue);
    assert_eq!(
        styles[plain_host.0 as usize].color,
        ColorRgba::rgb(255, 0, 0)
    );
    assert_eq!(
        format!("{:?}", styles[inner.0 as usize].height),
        "Px(7.0)",
        "the shadow sheet's own rule applies inside its tree"
    );
    assert_ne!(
        format!("{:?}", styles[inner.0 as usize].width),
        "Px(5.0)",
        "the page's rules do not enter the shadow tree"
    );
    assert_eq!(
        format!("{:?}", styles[plain_host.0 as usize].height),
        "Px(9.0)"
    );
    assert_ne!(format!("{:?}", styles[host.0 as usize].height), "Px(9.0)");
}
