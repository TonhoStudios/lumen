//! CSS transforms that do more than move a box: what is drawn, where the pointer hits and how
//! large the page is.

use std::collections::HashMap;

use lumen_css::{compute_styles, default_ua_stylesheet, parse_stylesheet, ComputedStyle};
use lumen_display::{Affine, DisplayItem, DisplayList, Rect};
use lumen_dom::{Document, NodeId};
use lumen_error::ScopedThreadLogDir;
use lumen_font::{Font, FontRegistry};
use lumen_html::parse_html;
use lumen_layout::{
    layout_page, measure_page, scroll_page, LayoutInteractionState, LayoutTree, MeasuredPage,
    PageInputs, PaintCache, RetainedLayout, ViewportScroll,
};
use lumen_limits::ResourceLimits;

const VIEWPORT: (u32, u32) = (400, 300);

struct Page {
    doc: Document,
    styles: Vec<ComputedStyle>,
    fonts: FontRegistry,
    images: HashMap<String, lumen_layout::LayoutImage>,
    limits: ResourceLimits,
    state: LayoutInteractionState,
}

struct Frame {
    tree: LayoutTree,
    list: DisplayList,
    retained: RetainedLayout,
}

fn down(y: f32) -> ViewportScroll {
    ViewportScroll {
        scroll_x: 0.0,
        scroll_y: y,
    }
}

impl Page {
    fn new(css: &str, body: &str) -> Self {
        let limits = ResourceLimits::strict_for_tests();
        let doc = parse_html(body, &limits).unwrap().document;
        let css = format!("body {{ margin: 0 }} {css}");
        let sheets = [
            default_ua_stylesheet().clone(),
            parse_stylesheet(&css, &limits).unwrap(),
        ];
        let styles = compute_styles(&doc, &sheets, &limits).unwrap();
        Self {
            doc,
            styles,
            fonts: FontRegistry::new(Font::builtin_test_font()),
            images: HashMap::new(),
            limits,
            state: LayoutInteractionState::default(),
        }
    }

    fn inputs(&self) -> PageInputs<'_> {
        PageInputs {
            doc: &self.doc,
            styles: &self.styles,
            fonts: &self.fonts,
            images: &self.images,
            limits: &self.limits,
        }
    }

    fn frame(&self, scroll: ViewportScroll) -> Frame {
        let mut cache = PaintCache::default();
        let (tree, list, retained) =
            layout_page(&self.inputs(), VIEWPORT, scroll, &self.state, &mut cache).unwrap();
        Frame {
            tree,
            list,
            retained,
        }
    }

    fn node(&self, id: &str) -> NodeId {
        self.doc.get_element_by_id(id).unwrap()
    }

    /// The id of the element under a point of the viewport.
    fn hit(&self, frame: &Frame, scroll: ViewportScroll, x: f32, y: f32) -> String {
        frame
            .tree
            .hit_test_viewport(&self.doc, scroll, x, y)
            .and_then(|hit| self.doc.get_attribute(hit.node_id, "id"))
            .unwrap_or_default()
            .to_owned()
    }

    fn bounds(&self, frame: &Frame, id: &str) -> Option<Rect> {
        let node = self.node(id);
        let bounds = frame.tree.transformed_bounds();
        bounds.into_iter().find(|(n, _)| *n == node).map(|b| b.1)
    }
}

/// The filled rectangles of a frame where they show, with the transforms around each.
fn fills(list: &DisplayList) -> Vec<(Rect, usize)> {
    let mut stack = vec![Affine::IDENTITY];
    let mut found = Vec::new();
    for item in &list.items {
        match item {
            DisplayItem::PushTransform { matrix } => {
                stack.push(stack.last().unwrap().then_inner(*matrix));
            }
            DisplayItem::PopTransform => {
                stack.pop();
            }
            DisplayItem::FillRect { rect, .. } => {
                found.push((stack.last().unwrap().map_rect(*rect), stack.len() - 1));
            }
            _ => {}
        }
    }
    assert_eq!(stack.len(), 1, "every transform ends");
    found
}

fn pushes(list: &DisplayList) -> usize {
    let is_push = |item: &&DisplayItem| matches!(item, DisplayItem::PushTransform { .. });
    list.items.iter().filter(is_push).count()
}

#[track_caller]
fn assert_rect(actual: Rect, expected: [f32; 4]) {
    let actual = [actual.x, actual.y, actual.width, actual.height];
    for (a, b) in actual.iter().zip(expected) {
        assert!((a - b).abs() < 0.01, "{actual:?} is not {expected:?}");
    }
}

const TURNED: &str = "#a { position: absolute; left: 100px; top: 100px; width: 100px; \
     height: 20px; background: red; transform: rotate(90deg) }";

#[test]
fn a_turned_box_is_drawn_and_hit_where_it_shows() {
    let page = Page::new(TURNED, "<div id=a></div>");
    let frame = page.frame(down(0.0));
    assert_rect(fills(&frame.list)[0].0, [140.0, 60.0, 20.0, 100.0]);
    let bounds = page.bounds(&frame, "a").unwrap();
    assert_rect(bounds, [140.0, 60.0, 20.0, 100.0]);
    // Layout keeps the box upright.
    let laid_out = frame.tree.find_by_node(page.node("a")).unwrap().geometry;
    assert_rect(laid_out.border_rect, [100.0, 100.0, 100.0, 20.0]);
    assert_eq!(page.hit(&frame, down(0.0), 150.0, 70.0), "a");
    assert_ne!(page.hit(&frame, down(0.0), 110.0, 110.0), "a");
}

#[test]
fn the_origin_moves_the_turn() {
    let page = Page::new(
        &format!("{TURNED} #a {{ transform-origin: 0 0 }}"),
        "<div id=a></div>",
    );
    let frame = page.frame(down(0.0));
    assert_rect(
        page.bounds(&frame, "a").unwrap(),
        [80.0, 100.0, 20.0, 100.0],
    );
}

#[test]
fn moving_a_box_needs_no_matrix() {
    let css = "#a { width: 50px; height: 50px; background: red; transform: ";
    for (transform, x) in [
        ("translate(30px, 5px)", 30.0),
        ("rotate(0deg) translateX(100%)", 50.0),
        ("scale(2) scale(0.5)", 0.0),
        ("none", 0.0),
    ] {
        let page = Page::new(&format!("{css}{transform} }}"), "<div id=a></div>");
        let frame = page.frame(down(0.0));
        assert_eq!(pushes(&frame.list), 0, "{transform}");
        assert_eq!(fills(&frame.list)[0].0.x, x, "{transform}");
        assert!(frame.tree.transformed_bounds().is_empty());
    }
}

#[test]
fn nested_transforms_compose() {
    let page = Page::new(
        "#a { margin-left: 100px; width: 200px; height: 200px; transform: scale(0.5); transform-origin: 0 0 }
         #b { width: 100px; height: 40px; background: red; transform: rotate(90deg);
              transform-origin: 0 0 }
         #c { width: 10px; height: 10px; background: blue }",
        "<div id=a><div id=b><div id=c></div></div></div>",
    );
    let frame = page.frame(down(0.0));
    let shown = fills(&frame.list);
    assert_rect(shown[0].0, [80.0, 0.0, 20.0, 50.0]);
    assert_rect(shown[1].0, [95.0, 0.0, 5.0, 5.0]);
    assert_eq!((shown[0].1, shown[1].1), (2, 2));
    assert_rect(page.bounds(&frame, "c").unwrap(), [95.0, 0.0, 5.0, 5.0]);
}

#[test]
fn the_pointer_goes_through_nested_transforms_and_scrolled_boxes() {
    let mut page = Page::new(
        "#a { position: absolute; left: 100px; top: 0; width: 100px; height: 100px;
              transform: rotate(180deg) }
         #scroller { width: 100px; height: 100px; overflow: scroll }
         #tall { height: 300px }
         #b { width: 100px; height: 20px; transform: scaleX(0.5); transform-origin: 0 0 }",
        "<div id=a><div id=scroller><div id=b></div><div id=tall></div></div></div>",
    );
    let frame = page.frame(down(0.0));
    // Upside down: the start of the box shows at its bottom right.
    assert_eq!(page.hit(&frame, down(0.0), 190.0, 95.0), "b");
    assert_eq!(page.hit(&frame, down(0.0), 120.0, 95.0), "scroller");
    assert_eq!(page.hit(&frame, down(0.0), 190.0, 50.0), "tall");
    // Outside the scroller, its content is clipped away.
    assert_eq!(page.hit(&frame, down(0.0), 190.0, 120.0), "");

    page.state
        .scroll_offsets
        .insert(page.node("scroller"), down(10.0));
    let frame = page.frame(down(0.0));
    assert_eq!(page.hit(&frame, down(0.0), 190.0, 95.0), "b");
    assert_eq!(page.hit(&frame, down(0.0), 190.0, 85.0), "tall");
}

#[test]
fn a_transformed_box_contains_the_fixed_boxes_in_it() {
    let page = Page::new(
        "#a { margin-top: 50px; width: 100px; height: 100px; transform: translateX(10px) }
         #f { position: fixed; left: 5px; top: 5px; width: 10px; height: 10px;
              background: red }
         #abs { position: absolute; right: 0; top: 0; width: 10px; height: 10px }",
        "<div id=a><p><i id=f></i><i id=abs></i></p></div><div style='height: 2000px'></div>",
    );
    let frame = page.frame(down(20.0));
    let at = |id| {
        let layout_box = frame.tree.find_by_node(page.node(id)).unwrap();
        layout_box.geometry.border_rect
    };
    assert_rect(at("f"), [15.0, 55.0, 10.0, 10.0]);
    assert_rect(at("abs"), [100.0, 50.0, 10.0, 10.0]);
    // It scrolls with the page.
    assert_rect(fills(&frame.list)[0].0, [15.0, 35.0, 10.0, 10.0]);
    assert!(frame.list.fixed_ranges.is_empty());
    assert_eq!(page.hit(&frame, down(20.0), 20.0, 40.0), "f");
}

#[test]
fn a_flat_transform_shows_nothing_and_cannot_be_hit() {
    for transform in [
        "scale(0)",
        "scaleX(0)",
        "matrix(1, 1, 1, 1, 0, 0)",
        "skew(45deg, 45deg)",
    ] {
        let css =
            format!("#a {{ width: 50px; height: 50px; background: red; transform: {transform} }}");
        let page = Page::new(&css, "<div id=a>x<p>y</p></div>");
        let frame = page.frame(down(0.0));
        assert!(frame.list.items.is_empty(), "{transform}");
        assert_ne!(page.hit(&frame, down(0.0), 25.0, 25.0), "a", "{transform}");
    }
    // Bounds too large to tell stay numbers.
    let css = "#a { width: 50px; height: 50px; transform: rotate(9deg) scale(1e30) scale(1e30) }";
    let page = Page::new(css, "<div id=a></div>");
    let bounds = page.bounds(&page.frame(down(0.0)), "a").unwrap();
    assert!(bounds.x.is_finite() && bounds.width.is_finite());
}

#[test]
fn transforms_nested_past_the_limit_are_left_out() {
    let log = ScopedThreadLogDir::new_temp("transform_depth");
    let limits = ResourceLimits::strict_for_tests();
    let depth = limits.max_transform_stack_depth + 4;
    let body = "<div>".repeat(depth) + &"</div>".repeat(depth);
    let page = Page::new(
        "div { width: 50px; height: 50px; background: red; transform: rotate(1deg) }",
        &body,
    );
    let frame = page.frame(down(0.0));
    assert_eq!(
        fills(&frame.list).len(),
        limits.max_transform_stack_depth - 1
    );
    let recorded = std::fs::read_to_string(log.path().join("medium.jsonl")).unwrap();
    assert_eq!(recorded.lines().count(), 1);
}

#[test]
fn what_a_transform_brings_into_view_is_drawn_and_the_rest_is_not() {
    // Laid out far to the right; the turn around the left end brings it down instead.
    let page = Page::new(
        "#bar { position: absolute; left: 10px; top: 0; width: 5000px; height: 20px;
                transform: rotate(90deg); transform-origin: 0 0 }
         #far { position: absolute; left: 100px; width: 50px; height: 20px; background: red }
         #gone { position: absolute; left: 2000px; width: 50px; height: 20px;
                 background: blue }",
        "<div id=bar><div id=far></div><div id=gone></div></div>",
    );
    let shown = fills(&page.frame(down(0.0)).list);
    assert_eq!(shown.len(), 1);
    assert_rect(shown[0].0, [-10.0, 100.0, 20.0, 50.0]);
    let shown = fills(&page.frame(down(1900.0)).list);
    assert_eq!(shown.len(), 1);
    assert_rect(shown[0].0, [-10.0, 100.0, 20.0, 50.0]);
    // Out of view altogether, not even the transform is left.
    assert!(page.frame(down(9000.0)).list.items.is_empty());
}

#[test]
fn the_page_grows_with_what_shows_unless_it_is_clipped() {
    let css = "#a { width: 300px; height: 10px; transform: rotate(90deg) }
         #clip { height: 100px } ";
    let body = "<div id=clip><div id=a></div></div>";
    let frame = Page::new(css, body).frame(down(0.0));
    assert_eq!(frame.tree.content_height, 155.0);
    let clipped = format!("{css} #clip {{ overflow: hidden }}");
    let frame = Page::new(&clipped, body).frame(down(0.0));
    assert_eq!(frame.tree.content_height, 100.0);
}

#[test]
fn text_is_drawn_at_the_size_it_shows() {
    let page = Page::new(
        "p { margin: 0; font-size: 10px; transform-origin: 0 0; text-shadow: 1px 1px red }
         #big { transform: scale(3) } #turned { transform: rotate(20deg) }",
        "<p id=big>Aa</p><p id=turned>Aa</p>",
    );
    let sizes = |list: &DisplayList| {
        let mut sizes: Vec<_> = list.glyphs.iter().map(|g| g.font_size_px).collect();
        sizes.dedup();
        sizes
    };
    let frame = page.frame(down(0.0));
    assert_eq!(sizes(&frame.list), [30.0, 10.0]);
    // The two boxes, and the size of the large text taken back.
    assert_eq!(pushes(&frame.list), 3);

    let page = Page::new(
        "p { margin: 0; font-size: 10px; transform: scale(1000); transform-origin: 0 0 }",
        "<p>Aa</p>",
    );
    assert_eq!(sizes(&page.frame(down(0.0)).list), [200.0]);
}

#[test]
fn a_kept_layout_draws_what_a_new_one_would() {
    let page = Page::new(
        "#a { width: 200px; height: 2000px; background: #eee; box-shadow: 0 0 9px black;
              transform: rotate(10deg) }
         #s { position: sticky; top: 10px; width: 50px; height: 50px; background: red;
              transform: skewX(20deg) }",
        "<div id=s>stuck</div><div id=a>text</div>",
    );
    let mut kept = page.frame(down(0.0));
    let mut cache = PaintCache::default();
    for y in [0.0, 35.0, 700.5, 0.0] {
        let list = scroll_page(
            &page.inputs(),
            &mut kept.tree,
            &mut kept.retained,
            down(y),
            &mut cache,
        )
        .unwrap();
        let new = page.frame(down(y));
        assert_eq!(list.items, new.list.items, "at {y}");
        assert_eq!(kept.tree, new.tree, "at {y}");
    }
    // Stuck, it is turned as a whole where it is in the viewport.
    let stuck = page.frame(down(500.0));
    let (start, end) = stuck.list.fixed_ranges[0];
    let range = &stuck.list.items[start as usize..end as usize];
    assert!(matches!(range[0], DisplayItem::PushTransform { .. }));
    assert_eq!(range.last(), Some(&DisplayItem::PopTransform));
}

#[test]
fn measuring_gives_the_boxes_and_where_they_show() {
    let page = Page::new(TURNED, "<div id=a></div><div id=b></div>");
    let MeasuredPage {
        border_boxes,
        transformed_bounds,
        ..
    } = measure_page(&page.inputs(), VIEWPORT, down(0.0), &page.state);
    let a = page.node("a");
    let of = |rects: &[(NodeId, Rect)]| rects.iter().find(|(node, _)| *node == a).unwrap().1;
    assert_rect(of(&border_boxes), [100.0, 100.0, 100.0, 20.0]);
    assert_rect(of(&transformed_bounds), [140.0, 60.0, 20.0, 100.0]);
    assert_eq!(transformed_bounds.len(), 1);
}
