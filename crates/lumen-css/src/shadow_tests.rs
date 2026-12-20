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

#[test]
fn slotted_rules_reach_the_light_children_shown_in_the_slot_they_name() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let root = doc.root();
    let host = doc.create_element("x-menu", &[]).unwrap();
    doc.append_child(root, host).unwrap();
    let shown = doc.create_element("p", &[("slot", "panel")]).unwrap();
    doc.append_child(host, shown).unwrap();
    let other = doc.create_element("p", &[]).unwrap();
    doc.append_child(host, other).unwrap();
    let shadow = doc.attach_shadow(host).unwrap();
    for attrs in [&[("name", "panel")][..], &[]] {
        let slot = doc.create_element("slot", attrs).unwrap();
        doc.append_child(shadow, slot).unwrap();
    }
    let mut scoped = parse_stylesheet(
        "slot[name=panel]::slotted(p) { height: 7px } ::slotted(*) { width: 5px } p { width: 1px }",
        &limits,
    )
    .unwrap();
    scoped.scope = Some(shadow.0 as usize);
    let styles = compute_styles(&doc, &[scoped], &limits).unwrap();
    let height = |id: lumen_dom::NodeId| format!("{:?}", styles[id.0 as usize].height);
    let width = |id: lumen_dom::NodeId| format!("{:?}", styles[id.0 as usize].width);
    assert_eq!(height(shown), "Px(7.0)");
    assert_ne!(height(other), "Px(7.0)");
    assert_eq!(
        (width(shown), width(other)),
        ("Px(5.0)".into(), "Px(5.0)".into())
    );
}

#[test]
fn part_rules_reach_named_parts_of_the_shadow_trees_of_matching_hosts() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let root = doc.root();
    let host = doc
        .create_element("x-button", &[("class", "compact")])
        .unwrap();
    doc.append_child(root, host).unwrap();
    let plain_host = doc.create_element("x-button", &[]).unwrap();
    doc.append_child(root, plain_host).unwrap();
    let mut make_tree = |host| {
        let shadow = doc.attach_shadow(host).unwrap();
        let label = doc
            .create_element("span", &[("part", "label  text")])
            .unwrap();
        doc.append_child(shadow, label).unwrap();
        let icon = doc.create_element("span", &[("part", "icon")]).unwrap();
        doc.append_child(shadow, icon).unwrap();
        (label, icon)
    };
    let (label, icon) = make_tree(host);
    let (plain_label, _) = make_tree(plain_host);
    // A light child with the same attribute is not a part of anything.
    let light = doc.create_element("span", &[("part", "label")]).unwrap();
    doc.append_child(root, light).unwrap();

    let page = parse_stylesheet(
        ".compact::part(label) { width: 0px } \
         x-button::part(text label) { height: 3px } \
         .compact::part(label):hover { width: 9px } \
         ::part(icon missing) { height: 8px }",
        &limits,
    )
    .unwrap();
    let styles = compute_styles(&doc, &[page], &limits).unwrap();
    let dim = |id: lumen_dom::NodeId, which: &str| {
        let s = &styles[id.0 as usize];
        format!("{:?}", if which == "w" { s.width } else { s.height })
    };
    assert_eq!(dim(label, "w"), "Px(0.0)");
    assert_eq!(dim(label, "h"), "Px(3.0)");
    assert_eq!(
        dim(plain_label, "w"),
        "Auto",
        "the host must match the compound"
    );
    assert_eq!(dim(plain_label, "h"), "Px(3.0)");
    assert_eq!(dim(icon, "h"), "Auto", "every named part is required");
    assert_eq!(dim(light, "h"), "Auto");
}
