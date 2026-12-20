//! Positioned `::before` / `::after`, pseudo-elements as flex items and
//! percentage corner radii.

use lumen_css::{compute_styles, parse_stylesheet};
use lumen_display::{Color, DisplayItem, DisplayList, Rect};
use lumen_dom::Document;
use lumen_error::ScopedThreadLogDir;
use lumen_font::Font;
use lumen_layout::{layout_with_state, LayoutInteractionState, LayoutTree, ViewportScroll};
use lumen_limits::ResourceLimits;

const BLUE: Color = Color::rgba(0, 0, 255, 255);

struct Page {
    tree: LayoutTree,
    dl: DisplayList,
    target: lumen_dom::NodeId,
}

/// `<div class=t>` holding `inner`, styled by `css`.
fn render(inner: &[(&str, &str)], css: &str) -> Page {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let target = doc.create_element("div", &[("class", "t")]).unwrap();
    doc.append_child(doc.root(), target).unwrap();
    for (tag, text) in inner {
        let child = doc.create_element(tag, &[]).unwrap();
        doc.append_child(target, child).unwrap();
        let t = doc.create_text(text).unwrap();
        doc.append_child(child, t).unwrap();
    }
    let after = doc.create_element("p", &[]).unwrap();
    doc.append_child(doc.root(), after).unwrap();
    let sheet = parse_stylesheet(css, &limits).unwrap();
    let sheets = [sheet];
    let styles = compute_styles(&doc, &sheets, &limits).unwrap();
    let state = LayoutInteractionState {
        pseudo_styles: lumen_css::compute_pseudo_styles_with_state(
            &doc,
            &sheets,
            &styles,
            &Default::default(),
            &limits,
        )
        .unwrap(),
        ..Default::default()
    };
    let (tree, dl) = layout_with_state(
        &doc,
        &styles,
        &Font::builtin_test_font(),
        &Default::default(),
        320,
        240,
        ViewportScroll::default(),
        &state,
        &limits,
    )
    .unwrap();
    Page { tree, dl, target }
}

impl Page {
    fn rect(&self) -> Rect {
        self.tree
            .find_by_node(self.target)
            .unwrap()
            .geometry
            .border_rect
    }

    fn blue_fills(&self) -> Vec<(Rect, f32)> {
        self.dl
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::FillRect { rect, color, radii } if *color == BLUE => {
                    Some((*rect, radii.top_left))
                }
                _ => None,
            })
            .collect()
    }
}

const DOT: &str = "content:'';position:absolute;width:12px;height:12px;background:#00f";

#[test]
fn absolute_pseudo_elements_take_no_space() {
    let _log = ScopedThreadLogDir::new_temp("pseudo_abs_block");
    // Block-level, inline-level and margin-shifted dots.
    for rule in [
        format!(".t::after{{{DOT};display:block;top:4px;left:6px;margin-top:32px}}"),
        format!(".t::before{{{DOT};top:4px;left:6px}}"),
    ] {
        let page = render(
            &[("span", "x")],
            &format!("div{{position:relative;font-size:10px;line-height:20px}}{rule}"),
        );
        let r = page.rect();
        assert_eq!(r.height, 20.0, "{rule}: the dot must not add height");
        let fills = page.blue_fills();
        assert_eq!(fills.len(), 1, "{rule}");
        assert_eq!(fills[0].0.x, r.x + 6.0, "{rule}");
        assert!(fills[0].0.y >= r.y + 4.0, "{rule}");
    }
}

#[test]
fn absolute_pseudo_inside_an_inline_link_is_placed_against_it() {
    let _log = ScopedThreadLogDir::new_temp("pseudo_abs_inline");
    let page = render(
        &[("a", "Article")],
        "div{font-size:10px;line-height:20px}
         a{position:relative;display:inline-block;padding:4px}
         a::after{content:'';position:absolute;bottom:0;left:0;width:100%;height:2px;background:#00f}",
    );
    let fills = page.blue_fills();
    assert_eq!(fills.len(), 1);
    let underline = fills[0].0;
    assert_eq!(underline.height, 2.0);
    assert!(
        underline.width > 10.0,
        "width: 100% of the link: {underline:?}"
    );
    assert_eq!(page.rect().height, 28.0);
    assert_eq!(underline.y + underline.height, page.rect().y + 28.0);
}

#[test]
fn flex_containers_lay_out_their_pseudo_elements() {
    let _log = ScopedThreadLogDir::new_temp("pseudo_flex");
    let page = render(
        &[("span", "Menu")],
        "div{display:flex;align-items:center;font-size:10px;line-height:20px}
         .t::before{content:'';width:8px;height:8px;background:#00f;margin-right:4px}
         .t::after{content:'';position:absolute;top:0;left:0;width:3px;height:3px;background:#00f}",
    );
    let r = page.rect();
    let mut fills = page.blue_fills();
    fills.sort_by(|a, b| a.0.width.total_cmp(&b.0.width));
    assert_eq!(fills.len(), 2);
    // The positioned ::after sits at the initial containing block's corner.
    assert_eq!((fills[0].0.x, fills[0].0.y), (0.0, 0.0));
    // The in-flow ::before is the first flex item, centered on the line.
    let icon = fills[1].0;
    assert_eq!(icon.x, r.x);
    assert_eq!(icon.y, r.y + 6.0);
    let span = page.tree.boxes.iter().find(|b| {
        b.geometry.border_rect.x > r.x
            && b.geometry.border_rect.y >= r.y
            && b.node_id.is_some()
            && b.node_id != Some(page.target)
    });
    assert!(span.is_some_and(|b| b.geometry.border_rect.x >= r.x + 12.0));
}

#[test]
fn percentage_radii_follow_the_box_size() {
    let _log = ScopedThreadLogDir::new_temp("pseudo_radius");
    let page = render(
        &[],
        ".t{width:20px;height:20px;background:#00f;border-radius:50%}",
    );
    assert_eq!(page.blue_fills(), vec![(page.rect(), 10.0)]);
    let page = render(
        &[],
        ".t{width:40px;height:10px;background:#00f;border-top-left-radius:50%}",
    );
    assert_eq!(page.blue_fills()[0].1, 5.0);
    let page = render(
        &[],
        ".t{width:40px;height:10px;background:#00f;border-radius:-5%}",
    );
    assert_eq!(page.blue_fills()[0].1, 0.0);
}
