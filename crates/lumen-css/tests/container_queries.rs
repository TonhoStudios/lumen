//! `container-type`, `container-name` and `@container` rules in the cascade,
//! given the container sizes a layout found.

use lumen_css::{
    compute_styles_with_state, parse_stylesheet, ColorRgba, ContainerSizes, ContainerType,
    InteractionState, SizedContainer, Stylesheet,
};
use lumen_dom::Document;
use lumen_error::ScopedThreadLogDir;
use lumen_html::parse_html;
use lumen_limits::ResourceLimits;

const CSS: &str = "
    #outer { container: page / size }
    #card { container-type: inline-size; container-name: card }
    p { color: black }
    @container (width > 300px) { p { color: rgb(0, 0, 255) } }
    @container page (height < 100px) { p { background-color: rgb(255, 0, 0) } }
    @container card (orientation: portrait) { p { border-top-color: rgb(0, 255, 0) } }
    @container (min-width: 100px) {
        @container page (max-width: 1000px) { p { outline-color: rgb(1, 2, 3) } }
    }
    @container nothing (width > 0) { p { opacity: 0.5 } }
";

fn setup() -> (Document, Stylesheet, ResourceLimits) {
    let limits = ResourceLimits::strict_for_tests();
    let doc = parse_html(
        r#"<div id="outer"><div id="card"><p id="p">a</p></div></div><p id="free">b</p>"#,
        &limits,
    )
    .unwrap()
    .document;
    let sheet = parse_stylesheet(CSS, &limits).unwrap();
    (doc, sheet, limits)
}

fn sized(
    doc: &Document,
    styles: &[lumen_css::ComputedStyle],
    sizes: &[(&str, f32, f32)],
) -> ContainerSizes {
    ContainerSizes::new(
        sizes
            .iter()
            .map(|&(id, width, height)| {
                let node = doc.get_element_by_id(id).unwrap();
                SizedContainer {
                    node,
                    spec: styles[node.0 as usize].container,
                    width,
                    height,
                }
            })
            .collect(),
    )
}

#[test]
fn container_properties_compute() {
    let _log = ScopedThreadLogDir::new_temp("container_properties");
    let (doc, sheet, limits) = setup();
    let styles =
        compute_styles_with_state(&doc, &[sheet], &InteractionState::default(), &limits).unwrap();
    let of = |id: &str| styles[doc.get_element_by_id(id).unwrap().0 as usize].container;
    assert_eq!(of("outer").kind(), ContainerType::Size);
    assert_eq!(of("card").kind(), ContainerType::InlineSize);
    assert!(!of("p").is_container(), "container-type does not inherit");
}

#[test]
fn container_rules_apply_when_their_container_matches() {
    let _log = ScopedThreadLogDir::new_temp("container_rules");
    let (doc, sheet, limits) = setup();
    let sheets = [sheet];
    let base =
        compute_styles_with_state(&doc, &sheets, &InteractionState::default(), &limits).unwrap();
    let p = doc.get_element_by_id("p").unwrap().0 as usize;
    let free = doc.get_element_by_id("free").unwrap().0 as usize;
    // Before any layout no container has a size: no `@container` rule applies.
    assert_eq!(base[p].color, ColorRgba::BLACK);

    let style_with = |sizes: &[(&str, f32, f32)]| {
        let state = InteractionState {
            containers: sized(&doc, &base, sizes),
            ..InteractionState::default()
        };
        compute_styles_with_state(&doc, &sheets, &state, &limits).unwrap()
    };

    // The card (inline-size, 400px wide) is the nearest container: it answers widths but not
    // orientation, which needs a height; the named queries look past it for the page.
    let wide = style_with(&[("outer", 800.0, 50.0), ("card", 400.0, 900.0)]);
    assert_eq!(
        wide[p].color,
        ColorRgba::rgb(0, 0, 255),
        "width > 300px of the card"
    );
    assert_eq!(
        wide[p].background_color,
        ColorRgba::rgb(255, 0, 0),
        "named query skips the card and finds the page"
    );
    assert_ne!(
        wide[p].border_colors[0],
        ColorRgba::rgb(0, 255, 0),
        "inline-size cannot answer orientation"
    );
    assert_eq!(
        wide[p].outline.color,
        ColorRgba::rgb(1, 2, 3),
        "nested queries both hold"
    );
    assert_eq!(wide[p].opacity, 1.0, "no container is named `nothing`");
    assert_eq!(
        wide[free].color,
        ColorRgba::BLACK,
        "outside every container"
    );

    let narrow = style_with(&[("outer", 2000.0, 500.0), ("card", 200.0, 900.0)]);
    assert_eq!(narrow[p].color, ColorRgba::BLACK);
    assert_ne!(narrow[p].background_color, ColorRgba::rgb(255, 0, 0));
    assert_ne!(
        narrow[p].outline.color,
        ColorRgba::rgb(1, 2, 3),
        "page is wider than 1000px"
    );
}

#[test]
fn malformed_container_rules_are_left_out() {
    let _log = ScopedThreadLogDir::new_temp("container_malformed");
    let limits = ResourceLimits::strict_for_tests();
    let sheet = parse_stylesheet(
        "@container { a { color: red } }
         @container none (width > 1px) { a { color: red } }
         @container name { a { color: red } }
         @container (width > 1px) { b { color: blue } }",
        &limits,
    )
    .unwrap();
    assert_eq!(sheet.container_queries.len(), 1);
    assert_eq!(sheet.rules.len(), 1);
    assert_eq!(sheet.rules[0].container, Some(0));
}

#[test]
fn oversized_container_conditions_are_recorded_and_left_out() {
    let log = ScopedThreadLogDir::new_temp("container_limit");
    let limits = ResourceLimits::strict_for_tests();
    let long = format!("(width > {}px)", "1".repeat(limits.max_string_bytes));
    let sheet = parse_stylesheet(
        &format!("@container {long} {{ a {{ color: red }} }}"),
        &limits,
    )
    .unwrap();
    assert!(sheet.container_queries.is_empty() && sheet.rules.is_empty());
    let medium = std::fs::read_to_string(log.path().join("medium.jsonl")).unwrap_or_default();
    assert!(medium.contains("CSS_CONTAINER_QUERY_LIMIT"), "{medium}");
}
