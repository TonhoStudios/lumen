use lumen_css::{compute_styles, parse_stylesheet};
use lumen_display::{DisplayItem, DisplayList, Rect};
use lumen_dom::{Document, NodeId};
use lumen_error::{ErrorTier, LumenError, ScopedThreadLogDir};
use lumen_font::Font;
use lumen_layout::{layout_with_images_and_scroll, LayoutTree, ViewportScroll};
use lumen_limits::ResourceLimits;

struct Page {
    doc: Document,
    target: NodeId,
    child: NodeId,
    tree: LayoutTree,
    list: DisplayList,
}

fn render(rule: &str, scroll: ViewportScroll, limits: ResourceLimits) -> Result<Page, LumenError> {
    let mut doc = Document::new(limits);
    let root = doc.create_element("main", &[])?;
    let target = doc.create_element("div", &[])?;
    let child = doc.create_element("a", &[("href", "#item")])?;
    let text = doc.create_text("Link")?;
    doc.append_child(doc.root(), root)?;
    doc.append_child(root, target)?;
    doc.append_child(target, child)?;
    doc.append_child(child, text)?;
    let css=format!("main{{display:block;width:200px;height:180px}}div{{display:block;position:absolute;left:20px;top:30px;width:100px;height:80px;background:red;{rule}}}a{{display:block;position:relative;z-index:3;width:100px;height:50px;background:blue}}");
    let sheet = parse_stylesheet(&css, &limits)?;
    let styles = compute_styles(&doc, &[sheet], &limits)?;
    let (tree, list) = layout_with_images_and_scroll(
        &doc,
        &styles,
        &Font::builtin_test_font(),
        &Default::default(),
        300,
        250,
        scroll,
        &limits,
    )?;
    Ok(Page {
        doc,
        target,
        child,
        tree,
        list,
    })
}

fn page(rule: &str) -> Page {
    render(
        rule,
        ViewportScroll::default(),
        ResourceLimits::strict_for_tests(),
    )
    .unwrap()
}
fn clips(p: &Page) -> Vec<Rect> {
    p.list
        .items
        .iter()
        .filter_map(|i| match i {
            DisplayItem::PushClip { rect, .. } => Some(*rect),
            _ => None,
        })
        .collect()
}

#[test]
fn legacy_rect_clips_chrome_children_and_hit_tests_without_changing_geometry() {
    let _logs = ScopedThreadLogDir::new_temp("legacy_rect");
    for rule in [
        "clip:rect(10px,70px,auto,5px)",
        "clip:rect(10px 70px auto 5px)",
    ] {
        let p = page(rule);
        assert_eq!(
            p.tree.find_by_node(p.target).unwrap().geometry.border_rect,
            Rect::new(20., 30., 100., 80.)
        );
        assert_eq!(clips(&p), [Rect::new(25., 40., 65., 70.)]);
        assert!(matches!(
            p.list.items.first(),
            Some(DisplayItem::PushClip { .. })
        ));
        assert!(matches!(p.list.items.last(), Some(DisplayItem::PopClip)));
        let hit = |x, y| p.tree.hit_test(&p.doc, x, y).map(|h| h.node_id);
        assert_eq!(hit(25., 40.), Some(p.child));
        assert_eq!(hit(25., 95.), Some(p.target));
        for (x, y) in [(24., 42.), (40., 39.), (90., 45.), (90., 95.)] {
            assert_ne!(hit(x, y), Some(p.child));
            assert_ne!(hit(x, y), Some(p.target));
        }
    }
    assert!(clips(&page("position:relative;clip:rect(0 0 0 0)")).is_empty());
}

#[test]
fn inset_intersects_rect_and_stays_outside_overflow_clip() {
    let _logs = ScopedThreadLogDir::new_temp("inset_intersection");
    let p=page("clip:rect(auto,80px,auto,0);clip-path:inset(25% calc(10% + 2px));overflow:hidden;outline:2px solid green");
    assert_eq!(
        clips(&p),
        [
            Rect::new(32., 50., 68., 40.),
            Rect::new(20., 30., 100., 80.)
        ]
    );
    assert!(matches!(
        p.list.items.as_slice(),
        [
            ..,
            DisplayItem::PopClip,
            DisplayItem::StrokeBorder { .. },
            DisplayItem::PopClip
        ]
    ));
    let p = page("position:static;-webkit-clip-path:inset(10% 20% 25% 5%)");
    assert_eq!(clips(&p), [Rect::new(5., 8., 75., 52.)]);
}

#[test]
fn empty_clips_hide_text_and_links_without_removing_content() {
    let _logs = ScopedThreadLogDir::new_temp("clip_empty");
    for rule in [
        "clip:rect(0 0 0 0)",
        "clip-path:inset(50%)",
        "clip:rect(30px 5px 4px 20px)",
    ] {
        let p = page(rule);
        assert!(p.list.glyphs.is_empty() && p.list.items.is_empty());
        assert_eq!(p.doc.text_content(p.target), "Link");
        assert!(p
            .tree
            .hit_test(&p.doc, 30., 35.)
            .unwrap()
            .link_href
            .is_none());
    }
}

#[test]
fn fixed_clips_and_hits_stay_pinned_during_scroll() {
    let _logs = ScopedThreadLogDir::new_temp("clip_scroll");
    let scroll = ViewportScroll {
        scroll_x: 5.,
        scroll_y: 10.,
    };
    for (pos, x, y) in [("absolute", 25., 30.), ("fixed", 30., 40.)] {
        let p = render(
            &format!("position:{pos};clip-path:inset(10px)"),
            scroll,
            ResourceLimits::strict_for_tests(),
        )
        .unwrap();
        assert_eq!(clips(&p), [Rect::new(x, y, 80., 60.)]);
        assert_eq!(
            p.tree
                .hit_test_viewport(&p.doc, scroll, x, y)
                .unwrap()
                .node_id,
            p.child
        );
        assert_ne!(
            p.tree
                .hit_test_viewport(&p.doc, scroll, x - 1., y)
                .unwrap()
                .node_id,
            p.child
        );
    }
}

#[test]
fn bad_clips_preserve_the_previous_region_and_enforce_display_limits() {
    let logs = ScopedThreadLogDir::new_temp("clip_limits");
    let rule="clip-path:inset(4px);clip-path:inset(2px invalid-probe);clip:rect(0, 0, 0);clip:rect(0 20% 0 0)";
    let p = page(rule);
    assert_eq!(clips(&p), [Rect::new(24., 34., 92., 72.)]);
    let low = std::fs::read_to_string(logs.path().join("low.jsonl")).unwrap();
    assert!(low.contains("CSS_CLIP_UNSUPPORTED") && low.contains("CSS_CLIP_PATH_UNSUPPORTED"));
    assert!(!low.contains("invalid-probe"));
    let mut limits = ResourceLimits::strict_for_tests();
    limits.max_display_items = p.list.items.len() - 1;
    assert_eq!(
        render(rule, ViewportScroll::default(), limits)
            .err()
            .unwrap()
            .tier,
        ErrorTier::Medium
    );
}
