#![forbid(unsafe_code)]

use std::fs;

use lumen_css::{
    AlignItems, AutoEdges, BoxSizing, ColorRgba, ComputedStyle, CornerRadii, Dimension, Display,
    Edges, FlexDirection, FlexWrap, JustifyContent, Overflow, TextAlign,
};
use lumen_display::{Color, DisplayItem};
use lumen_dom::{Document, NodeId};
use lumen_error::{ErrorTier, ScopedThreadLogDir};
use lumen_font::Font;
use lumen_limits::ResourceLimits;

use crate::{layout_and_build_display_list, LayoutTree};

struct TestBuilder {
    doc: Document,
    styles: Vec<ComputedStyle>,
}

impl TestBuilder {
    fn new(limits: ResourceLimits) -> Self {
        let doc = Document::new(limits);
        let styles = vec![ComputedStyle::default()];
        Self { doc, styles }
    }

    fn root(&self) -> NodeId {
        self.doc.root()
    }

    fn elem(&mut self, parent: NodeId, tag: &str, style: ComputedStyle) -> NodeId {
        let id = self.doc.create_element(tag, &[]).expect("create_element");
        self.doc.append_child(parent, id).expect("append_child");
        self.ensure_style_slot(id, style);
        id
    }

    fn text(&mut self, parent: NodeId, content: &str) -> NodeId {
        let id = self.doc.create_text(content).expect("create_text");
        self.doc.append_child(parent, id).expect("append_child");
        let parent_style = self
            .styles
            .get(parent.0 as usize)
            .cloned()
            .unwrap_or_default();
        let text_style = ComputedStyle {
            color: parent_style.color,
            font_size: parent_style.font_size,
            line_height: parent_style.line_height,
            font_weight: parent_style.font_weight,
            text_align: parent_style.text_align,
            ..ComputedStyle::default()
        };
        self.ensure_style_slot(id, text_style);
        id
    }

    fn comment(&mut self, parent: NodeId, content: &str) -> NodeId {
        let id = self.doc.create_comment(content).expect("create_comment");
        self.doc.append_child(parent, id).expect("append_child");
        self.ensure_style_slot(id, ComputedStyle::default());
        id
    }

    fn ensure_style_slot(&mut self, id: NodeId, style: ComputedStyle) {
        let idx = id.0 as usize;
        if self.styles.len() <= idx {
            self.styles.resize(idx + 1, ComputedStyle::default());
        }
        self.styles[idx] = style;
    }
}

fn block_style() -> ComputedStyle {
    ComputedStyle {
        display: Display::Block,
        ..ComputedStyle::default()
    }
}

fn approx_eq(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-3
}

#[test]
fn ignores_non_visual_elements_comments_and_display_none() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    let html = b.elem(root, "html", block_style());
    let head = b.elem(html, "head", block_style());
    let title = b.elem(head, "title", block_style());
    b.text(title, "Title should not render");
    let style_el = b.elem(head, "style", block_style());
    b.text(style_el, "body { color: red; }");
    let meta = b.elem(head, "meta", block_style());
    let link = b.elem(head, "link", block_style());

    let body = b.elem(html, "body", block_style());
    let comment = b.comment(body, "secret comment");
    let script = b.elem(body, "script", block_style());
    b.text(script, "console.log('ignored');");

    let hidden = b.elem(
        body,
        "div",
        ComputedStyle {
            display: Display::None,
            width: Dimension::Px(100.0),
            height: Dimension::Px(100.0),
            ..block_style()
        },
    );
    b.text(hidden, "Invisible");

    let visible = b.elem(
        body,
        "div",
        ComputedStyle {
            height: Dimension::Px(24.0),
            ..block_style()
        },
    );
    b.text(visible, "Shown");

    let (tree, dl) = layout_and_build_display_list(&b.doc, &b.styles, &font, 800, 600, &limits)
        .expect("layout succeeds");

    for ignored in [head, title, style_el, meta, link, comment, script, hidden] {
        assert!(tree.find_by_node(ignored).is_none());
    }
    let vis_box = tree.find_by_node(visible).expect("visible box exists");
    assert!(approx_eq(vis_box.geometry.border_rect.y, 0.0));
    assert!(approx_eq(vis_box.geometry.border_rect.height, 24.0));
    let rendered_chars: String = dl.glyphs.iter().map(|g| g.codepoint).collect();
    assert_eq!(rendered_chars, "Shown");
}

#[test]
fn ignores_block_indentation_whitespace_while_preserving_inline_spaces() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    let container = b.elem(root, "div", block_style());
    b.text(container, "\n  ");
    let p1 = b.elem(
        container,
        "p",
        ComputedStyle {
            height: Dimension::Px(20.0),
            ..block_style()
        },
    );
    b.text(container, "\n  ");
    let p2 = b.elem(
        container,
        "p",
        ComputedStyle {
            height: Dimension::Px(20.0),
            ..block_style()
        },
    );
    b.text(container, "\n");

    let p_inline = b.elem(container, "p", block_style());
    let s1 = b.elem(p_inline, "span", ComputedStyle::default());
    b.text(s1, "A");
    b.text(p_inline, " ");
    let s2 = b.elem(p_inline, "span", ComputedStyle::default());
    b.text(s2, "B");

    let (tree, dl) = layout_and_build_display_list(&b.doc, &b.styles, &font, 400, 300, &limits)
        .expect("layout succeeds");

    let b1 = tree.find_by_node(p1).unwrap();
    let b2 = tree.find_by_node(p2).unwrap();
    let bi = tree.find_by_node(p_inline).unwrap();
    assert!(approx_eq(b1.geometry.border_rect.y, 0.0));
    assert!(approx_eq(b2.geometry.border_rect.y, 20.0));
    assert!(approx_eq(bi.geometry.border_rect.y, 40.0));

    // Space between 'A' and 'B' must separate their X coordinates by at least space advance.
    let glyph_a = dl.glyphs.iter().find(|g| g.codepoint == 'A').unwrap();
    let glyph_b = dl.glyphs.iter().find(|g| g.codepoint == 'B').unwrap();
    let adv_a = font.glyph_advance('A', 16.0);
    let adv_space = font.glyph_advance(' ', 16.0);
    assert!(approx_eq(glyph_b.x - glyph_a.x, adv_a + adv_space));
}

#[test]
fn br_inserts_explicit_line_break_in_ifc() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    let p = b.elem(
        root,
        "p",
        ComputedStyle {
            line_height: 22.0,
            ..block_style()
        },
    );
    b.text(p, "First");
    b.elem(p, "br", ComputedStyle::default());
    b.elem(p, "br", ComputedStyle::default());
    b.text(p, "Third");

    let (tree, dl) = layout_and_build_display_list(&b.doc, &b.styles, &font, 500, 300, &limits)
        .expect("layout succeeds");

    let p_box = tree.find_by_node(p).unwrap();
    assert!(approx_eq(p_box.geometry.content_rect.height, 66.0));

    let f_glyph = dl.glyphs.iter().find(|g| g.codepoint == 'F').unwrap();
    let t_glyph = dl.glyphs.iter().find(|g| g.codepoint == 'T').unwrap();
    assert!(approx_eq(t_glyph.y - f_glyph.y, 44.0));
}

#[test]
fn canvas_background_priority_and_redundant_fullscreen_fill_omission() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();

    // 1. Default Color::WHITE when neither html nor body has opaque/semi-transparent background.
    {
        let mut b = TestBuilder::new(limits);
        let root = b.root();
        let html = b.elem(root, "html", block_style());
        b.elem(html, "body", block_style());
        let (_tree, dl) =
            layout_and_build_display_list(&b.doc, &b.styles, &font, 320, 240, &limits)
                .expect("layout succeeds");
        assert_eq!(dl.background, Color::WHITE);
    }

    // 2. Body background wins over default, and no redundant FillRect when margin/border/radius == 0.
    {
        let mut b = TestBuilder::new(limits);
        let root = b.root();
        let html = b.elem(root, "html", block_style());
        b.elem(
            html,
            "body",
            ComputedStyle {
                background_color: ColorRgba::rgb(20, 40, 60),
                ..block_style()
            },
        );
        let (_tree, dl) =
            layout_and_build_display_list(&b.doc, &b.styles, &font, 320, 240, &limits)
                .expect("layout succeeds");
        assert_eq!(dl.background, Color::rgba(20, 40, 60, 255));
        assert!(
            !dl.items
                .iter()
                .any(|it| matches!(it, DisplayItem::FillRect { .. })),
            "body without margin/border/radius/opacity must not emit redundant FillRect"
        );
    }

    // 3. html background takes precedence over body; body with margin+border+radius paints border_rect.
    {
        let mut b = TestBuilder::new(limits);
        let root = b.root();
        let html = b.elem(
            root,
            "html",
            ComputedStyle {
                background_color: ColorRgba::rgb(10, 20, 30),
                ..block_style()
            },
        );
        let body = b.elem(
            html,
            "body",
            ComputedStyle {
                margin: AutoEdges {
                    top: Dimension::Px(12.0),
                    right: Dimension::Px(12.0),
                    bottom: Dimension::Px(12.0),
                    left: Dimension::Px(12.0),
                },
                border_width: Edges::all(2.0),
                border_color: ColorRgba::rgb(255, 0, 0),
                border_radius: CornerRadii::all(6.0),
                background_color: ColorRgba::rgb(240, 240, 240),
                height: Dimension::Px(100.0),
                ..block_style()
            },
        );
        let (tree, dl) = layout_and_build_display_list(&b.doc, &b.styles, &font, 320, 240, &limits)
            .expect("layout succeeds");
        assert_eq!(dl.background, Color::rgba(10, 20, 30, 255));
        let body_rect = tree.find_by_node(body).unwrap().geometry.border_rect;
        assert!(approx_eq(body_rect.x, 12.0));
        assert!(approx_eq(body_rect.y, 12.0));
        assert!(approx_eq(body_rect.width, 296.0));
        assert!(dl.items.iter().any(|it| matches!(
            it,
            DisplayItem::FillRect { rect, color, .. }
                if *rect == body_rect && *color == Color::rgba(240, 240, 240, 255)
        )));
        assert!(dl.items.iter().any(|it| matches!(
            it,
            DisplayItem::StrokeBorder { rect, .. } if *rect == body_rect
        )));
    }
}

#[test]
fn bfc_box_sizing_min_max_percent_and_auto_margins() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    let html = b.elem(root, "html", block_style());
    // html has auto height -> body height: 50% must resolve against viewport_height (400px -> 200px).
    let body = b.elem(
        html,
        "body",
        ComputedStyle {
            height: Dimension::Percent(50.0),
            ..block_style()
        },
    );

    // Centered box with BorderBox and max_width clamp
    let centered = b.elem(
        body,
        "div",
        ComputedStyle {
            box_sizing: BoxSizing::BorderBox,
            width: Dimension::Px(300.0),
            max_width: Dimension::Px(200.0),
            height: Dimension::Px(50.0),
            padding: Edges::all(10.0),
            border_width: Edges::all(5.0),
            margin: AutoEdges {
                top: Dimension::Px(0.0),
                right: Dimension::Auto,
                bottom: Dimension::Px(0.0),
                left: Dimension::Auto,
            },
            ..block_style()
        },
    );

    // Right-pushed box (`margin-left: auto`)
    let right_pushed = b.elem(
        body,
        "div",
        ComputedStyle {
            width: Dimension::Px(100.0),
            height: Dimension::Px(20.0),
            margin: AutoEdges {
                top: Dimension::Px(0.0),
                right: Dimension::Px(20.0),
                bottom: Dimension::Px(0.0),
                left: Dimension::Auto,
            },
            ..block_style()
        },
    );

    // min_height overrides max_height in ContentBox
    let clamped_h = b.elem(
        body,
        "div",
        ComputedStyle {
            width: Dimension::Percent(25.0),
            height: Dimension::Px(10.0),
            min_height: Dimension::Px(40.0),
            max_height: Dimension::Px(30.0),
            ..block_style()
        },
    );

    let (tree, _dl) = layout_and_build_display_list(&b.doc, &b.styles, &font, 800, 400, &limits)
        .expect("layout succeeds");

    let body_box = tree.find_by_node(body).unwrap();
    assert!(approx_eq(body_box.geometry.border_rect.height, 200.0));

    let c_box = tree.find_by_node(centered).unwrap();
    // BorderBox max_width=200 => border_rect.width=200, content_rect.width=200 - 20 - 10 = 170.
    assert!(approx_eq(c_box.geometry.border_rect.width, 200.0));
    assert!(approx_eq(c_box.geometry.content_rect.width, 170.0));
    assert!(approx_eq(c_box.geometry.border_rect.x, 300.0));

    let r_box = tree.find_by_node(right_pushed).unwrap();
    assert!(approx_eq(r_box.geometry.border_rect.x, 680.0));

    let h_box = tree.find_by_node(clamped_h).unwrap();
    assert!(approx_eq(h_box.geometry.content_rect.width, 200.0));
    assert!(approx_eq(h_box.geometry.content_rect.height, 40.0));
}

#[test]
fn bfc_vertical_margin_collapsing_and_no_collapse_in_flex() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    let bfc = b.elem(root, "div", block_style());
    let d1 = b.elem(
        bfc,
        "div",
        ComputedStyle {
            height: Dimension::Px(20.0),
            margin: AutoEdges {
                top: Dimension::Px(10.0),
                bottom: Dimension::Px(25.0),
                ..AutoEdges::ZERO
            },
            ..block_style()
        },
    );
    let d2 = b.elem(
        bfc,
        "div",
        ComputedStyle {
            height: Dimension::Px(20.0),
            margin: AutoEdges {
                top: Dimension::Px(15.0),
                bottom: Dimension::Px(-10.0),
                ..AutoEdges::ZERO
            },
            ..block_style()
        },
    );
    let d3 = b.elem(
        bfc,
        "div",
        ComputedStyle {
            height: Dimension::Px(20.0),
            margin: AutoEdges {
                top: Dimension::Px(-20.0),
                bottom: Dimension::Px(-5.0),
                ..AutoEdges::ZERO
            },
            ..block_style()
        },
    );
    let d4 = b.elem(
        bfc,
        "div",
        ComputedStyle {
            height: Dimension::Px(20.0),
            margin: AutoEdges {
                top: Dimension::Px(15.0),
                bottom: Dimension::Px(0.0),
                ..AutoEdges::ZERO
            },
            ..block_style()
        },
    );

    // Flex column container: margins must NOT collapse.
    let flex_col = b.elem(
        bfc,
        "div",
        ComputedStyle {
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            ..block_style()
        },
    );
    let f1 = b.elem(
        flex_col,
        "div",
        ComputedStyle {
            height: Dimension::Px(20.0),
            margin: AutoEdges {
                bottom: Dimension::Px(15.0),
                ..AutoEdges::ZERO
            },
            ..block_style()
        },
    );
    let f2 = b.elem(
        flex_col,
        "div",
        ComputedStyle {
            height: Dimension::Px(20.0),
            margin: AutoEdges {
                top: Dimension::Px(10.0),
                ..AutoEdges::ZERO
            },
            ..block_style()
        },
    );

    let (tree, _dl) = layout_and_build_display_list(&b.doc, &b.styles, &font, 400, 600, &limits)
        .expect("layout succeeds");

    let y1 = tree.find_by_node(d1).unwrap().geometry.border_rect.y;
    let y2 = tree.find_by_node(d2).unwrap().geometry.border_rect.y;
    let y3 = tree.find_by_node(d3).unwrap().geometry.border_rect.y;
    let y4 = tree.find_by_node(d4).unwrap().geometry.border_rect.y;

    assert!(approx_eq(y1, 10.0));
    // collapse(25, 15) = 25 -> 10 + 20 + 25 = 55
    assert!(approx_eq(y2, 55.0));
    // collapse(-10, -20) = -20 -> 55 + 20 - 20 = 55
    assert!(approx_eq(y3, 55.0));
    // collapse(-5, 15) = 10 -> 55 + 20 + 10 = 85
    assert!(approx_eq(y4, 85.0));

    let fy1 = tree.find_by_node(f1).unwrap().geometry.border_rect.y;
    let fy2 = tree.find_by_node(f2).unwrap().geometry.border_rect.y;
    // In flex, no collapsing: 15 + 10 = 25 gap between f1 bottom and f2 top.
    assert!(approx_eq(fy2 - (fy1 + 20.0), 25.0));
}

#[test]
fn ifc_whitespace_normalization_wrapping_alignment_and_baseline() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    let box_el = b.elem(
        root,
        "div",
        ComputedStyle {
            width: Dimension::Px(70.0),
            font_size: 16.0,
            line_height: 24.0,
            text_align: TextAlign::Right,
            ..block_style()
        },
    );
    b.text(box_el, "   Hello    World   ");

    let center_el = b.elem(
        root,
        "div",
        ComputedStyle {
            width: Dimension::Px(200.0),
            font_size: 16.0,
            line_height: 20.0,
            text_align: TextAlign::Center,
            ..block_style()
        },
    );
    b.text(center_el, "Hi");

    let (_tree, dl) = layout_and_build_display_list(&b.doc, &b.styles, &font, 400, 300, &limits)
        .expect("layout succeeds");

    // Verify expected baseline formula on line 1 (`Hello`) and line 2 (`World`).
    let asc = font.ascender(16.0);
    let desc = font.descender(16.0);
    let half_leading = (24.0 - (asc - desc)) * 0.5;
    let expected_y1 = half_leading + asc;
    let expected_y2 = 24.0 + half_leading + asc;

    let h_glyph = dl.glyphs.iter().find(|g| g.codepoint == 'H').unwrap();
    let w_glyph = dl.glyphs.iter().find(|g| g.codepoint == 'W').unwrap();
    assert!(approx_eq(h_glyph.y, expected_y1));
    assert!(approx_eq(w_glyph.y, expected_y2));

    // Verify right alignment for "Hello" on line 1 (`width=70`).
    let hello_w = font.measure_text("Hello", 16.0);
    assert!(approx_eq(h_glyph.x, 70.0 - hello_w));

    // Verify center alignment for "Hi" in `width=200`.
    let hi_glyph = dl.glyphs.iter().rfind(|g| g.codepoint == 'H').unwrap();
    let hi_w = font.measure_text("Hi", 16.0);
    assert!(approx_eq(hi_glyph.x, (200.0 - hi_w) * 0.5));
}

#[test]
fn ifc_supports_inline_spans_and_inline_blocks() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    let p = b.elem(root, "p", block_style());
    let span = b.elem(
        p,
        "span",
        ComputedStyle {
            display: Display::Inline,
            color: ColorRgba::rgb(200, 10, 10),
            background_color: ColorRgba::rgb(255, 255, 0),
            padding: Edges {
                top: 2.0,
                right: 4.0,
                bottom: 2.0,
                left: 4.0,
            },
            ..ComputedStyle::default()
        },
    );
    b.text(span, "Tag");
    b.text(p, " ");
    let ib = b.elem(
        p,
        "span",
        ComputedStyle {
            display: Display::InlineBlock,
            background_color: ColorRgba::rgb(0, 128, 255),
            padding: Edges::all(4.0),
            ..ComputedStyle::default()
        },
    );
    b.text(ib, "Btn");

    let (tree, dl) = layout_and_build_display_list(&b.doc, &b.styles, &font, 400, 300, &limits)
        .expect("layout succeeds");

    let span_box = tree.find_by_node(span).expect("span box exists");
    let ib_box = tree.find_by_node(ib).expect("inline-block box exists");

    // InlineBlock shrink-to-fit width should be close to text("Btn") + 8px padding.
    let btn_text_w = font.measure_text("Btn", 16.0);
    assert!(approx_eq(
        ib_box.geometry.border_rect.width,
        btn_text_w + 8.0
    ));
    // InlineBlock sits to the right of the span.
    assert!(ib_box.geometry.border_rect.x > span_box.geometry.border_rect.x);

    // Span yellow FillRect and red DrawGlyphRun should both be emitted.
    assert!(dl.items.iter().any(|it| matches!(
        it,
        DisplayItem::FillRect { color, .. } if *color == Color::rgba(255, 255, 0, 255)
    )));
    assert!(dl.items.iter().any(|it| matches!(
        it,
        DisplayItem::DrawGlyphRun { color, .. } if *color == Color::rgba(200, 10, 10, 255)
    )));
}

#[test]
fn flex_row_grow_shrink_gap_justify_and_align() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    // 1. Row with gap, flex_grow: 1 and 2, align_items: Center
    let row = b.elem(
        root,
        "div",
        ComputedStyle {
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            width: Dimension::Px(320.0),
            height: Dimension::Px(100.0),
            column_gap: 20.0,
            ..block_style()
        },
    );
    let i1 = b.elem(
        row,
        "div",
        ComputedStyle {
            flex_grow: 1.0,
            flex_basis: Dimension::Px(0.0),
            height: Dimension::Px(40.0),
            ..block_style()
        },
    );
    let i2 = b.elem(
        row,
        "div",
        ComputedStyle {
            flex_grow: 2.0,
            flex_basis: Dimension::Px(0.0),
            height: Dimension::Px(60.0),
            ..block_style()
        },
    );

    // 2. Row with flex_shrink and flex_shrink: 0
    let shrink_row = b.elem(
        root,
        "div",
        ComputedStyle {
            display: Display::Flex,
            width: Dimension::Px(300.0),
            height: Dimension::Px(50.0),
            ..block_style()
        },
    );
    let s1 = b.elem(
        shrink_row,
        "div",
        ComputedStyle {
            width: Dimension::Px(200.0),
            flex_shrink: 0.0,
            ..block_style()
        },
    );
    let s2 = b.elem(
        shrink_row,
        "div",
        ComputedStyle {
            width: Dimension::Px(200.0),
            flex_shrink: 1.0,
            ..block_style()
        },
    );

    // 3. SpaceBetween and SpaceAround
    let sb = b.elem(
        root,
        "div",
        ComputedStyle {
            display: Display::Flex,
            justify_content: JustifyContent::SpaceBetween,
            width: Dimension::Px(300.0),
            height: Dimension::Px(30.0),
            ..block_style()
        },
    );
    let sb1 = b.elem(
        sb,
        "div",
        ComputedStyle {
            width: Dimension::Px(50.0),
            ..block_style()
        },
    );
    let sb2 = b.elem(
        sb,
        "div",
        ComputedStyle {
            width: Dimension::Px(50.0),
            ..block_style()
        },
    );

    let sa = b.elem(
        root,
        "div",
        ComputedStyle {
            display: Display::Flex,
            justify_content: JustifyContent::SpaceAround,
            width: Dimension::Px(300.0),
            height: Dimension::Px(30.0),
            ..block_style()
        },
    );
    let sa1 = b.elem(
        sa,
        "div",
        ComputedStyle {
            width: Dimension::Px(50.0),
            ..block_style()
        },
    );
    let sa2 = b.elem(
        sa,
        "div",
        ComputedStyle {
            width: Dimension::Px(50.0),
            ..block_style()
        },
    );

    let (tree, _dl) = layout_and_build_display_list(&b.doc, &b.styles, &font, 800, 600, &limits)
        .expect("layout succeeds");

    let g1 = tree.find_by_node(i1).unwrap().geometry.border_rect;
    let g2 = tree.find_by_node(i2).unwrap().geometry.border_rect;
    // Available after 20px gap is 300px -> i1 gets 100px, i2 gets 200px.
    assert!(approx_eq(g1.width, 100.0));
    assert!(approx_eq(g2.width, 200.0));
    assert!(approx_eq(g2.x, 120.0));
    assert!(approx_eq(g1.y, 30.0)); // (100 - 40)/2
    assert!(approx_eq(g2.y, 20.0)); // (100 - 60)/2

    let gs1 = tree.find_by_node(s1).unwrap().geometry.border_rect;
    let gs2 = tree.find_by_node(s2).unwrap().geometry.border_rect;
    assert!(approx_eq(gs1.width, 200.0));
    assert!(approx_eq(gs2.width, 100.0));
    // Stretch align_items default stretches height to 50.
    assert!(approx_eq(gs1.height, 50.0));

    let gsb1 = tree.find_by_node(sb1).unwrap().geometry.border_rect;
    let gsb2 = tree.find_by_node(sb2).unwrap().geometry.border_rect;
    assert!(approx_eq(gsb1.x, 0.0));
    assert!(approx_eq(gsb2.x, 250.0));

    let gsa1 = tree.find_by_node(sa1).unwrap().geometry.border_rect;
    let gsa2 = tree.find_by_node(sa2).unwrap().geometry.border_rect;
    // Leftover = 200, slot = 100, half-slot = 50 -> sa1 at 50, sa2 at 200.
    assert!(approx_eq(gsa1.x, 50.0));
    assert!(approx_eq(gsa2.x, 200.0));
}

#[test]
fn flex_row_wrap_and_column_direction() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    let wrap_row = b.elem(
        root,
        "div",
        ComputedStyle {
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            width: Dimension::Px(120.0),
            row_gap: 10.0,
            column_gap: 10.0,
            ..block_style()
        },
    );
    let w1 = b.elem(
        wrap_row,
        "div",
        ComputedStyle {
            width: Dimension::Px(50.0),
            height: Dimension::Px(20.0),
            ..block_style()
        },
    );
    let w2 = b.elem(
        wrap_row,
        "div",
        ComputedStyle {
            width: Dimension::Px(50.0),
            height: Dimension::Px(30.0),
            ..block_style()
        },
    );
    let w3 = b.elem(
        wrap_row,
        "div",
        ComputedStyle {
            width: Dimension::Px(50.0),
            height: Dimension::Px(25.0),
            ..block_style()
        },
    );

    let col = b.elem(
        root,
        "div",
        ComputedStyle {
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            justify_content: JustifyContent::FlexEnd,
            align_items: AlignItems::FlexEnd,
            width: Dimension::Px(200.0),
            height: Dimension::Px(150.0),
            gap: 10.0,
            ..block_style()
        },
    );
    let c1 = b.elem(
        col,
        "div",
        ComputedStyle {
            width: Dimension::Px(60.0),
            height: Dimension::Px(30.0),
            ..block_style()
        },
    );
    let c2 = b.elem(
        col,
        "div",
        ComputedStyle {
            width: Dimension::Px(80.0),
            height: Dimension::Px(40.0),
            ..block_style()
        },
    );

    let (tree, _dl) = layout_and_build_display_list(&b.doc, &b.styles, &font, 400, 600, &limits)
        .expect("layout succeeds");

    let gw1 = tree.find_by_node(w1).unwrap().geometry.border_rect;
    let gw2 = tree.find_by_node(w2).unwrap().geometry.border_rect;
    let gw3 = tree.find_by_node(w3).unwrap().geometry.border_rect;
    assert!(approx_eq(gw1.x, 0.0));
    assert!(approx_eq(gw2.x, 60.0)); // 50 + 10 col_gap
    assert!(approx_eq(gw3.x, 0.0)); // wrapped to line 2
    assert!(approx_eq(gw3.y, 40.0)); // max(20, 30) + 10 row_gap

    let col_rect = tree.find_by_node(col).unwrap().geometry.border_rect;
    let gc1 = tree.find_by_node(c1).unwrap().geometry.border_rect;
    let gc2 = tree.find_by_node(c2).unwrap().geometry.border_rect;
    // Items sum = 30 + 10 + 40 = 80 in 150px col => flex-end starts at +70.
    assert!(approx_eq(gc1.y - col_rect.y, 70.0));
    assert!(approx_eq(gc2.y - col_rect.y, 110.0));
    assert!(approx_eq(gc1.x, 140.0)); // 200 - 60
    assert!(approx_eq(gc2.x, 120.0)); // 200 - 80
}

#[test]
fn flex_nested_containers_use_two_pass_resolved_dimensions() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    let outer = b.elem(
        root,
        "div",
        ComputedStyle {
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            width: Dimension::Px(400.0),
            height: Dimension::Px(120.0),
            ..block_style()
        },
    );
    let sidebar = b.elem(
        outer,
        "div",
        ComputedStyle {
            width: Dimension::Px(100.0),
            ..block_style()
        },
    );
    // Nested flex column grows to 300px width, and centers its inner flex row.
    let inner_col = b.elem(
        outer,
        "div",
        ComputedStyle {
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            flex_grow: 1.0,
            flex_basis: Dimension::Px(0.0),
            justify_content: JustifyContent::Center,
            ..block_style()
        },
    );
    let inner_row = b.elem(
        inner_col,
        "div",
        ComputedStyle {
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            justify_content: JustifyContent::SpaceBetween,
            height: Dimension::Px(40.0),
            ..block_style()
        },
    );
    let left_btn = b.elem(
        inner_row,
        "div",
        ComputedStyle {
            width: Dimension::Px(50.0),
            ..block_style()
        },
    );
    let right_btn = b.elem(
        inner_row,
        "div",
        ComputedStyle {
            width: Dimension::Px(50.0),
            ..block_style()
        },
    );

    let (tree, _dl) = layout_and_build_display_list(&b.doc, &b.styles, &font, 800, 600, &limits)
        .expect("layout succeeds");

    let sb_rect = tree.find_by_node(sidebar).unwrap().geometry.border_rect;
    let ic_rect = tree.find_by_node(inner_col).unwrap().geometry.border_rect;
    let ir_rect = tree.find_by_node(inner_row).unwrap().geometry.border_rect;
    let lb_rect = tree.find_by_node(left_btn).unwrap().geometry.border_rect;
    let rb_rect = tree.find_by_node(right_btn).unwrap().geometry.border_rect;

    assert!(approx_eq(sb_rect.width, 100.0));
    assert!(approx_eq(ic_rect.x, 100.0));
    assert!(approx_eq(ic_rect.width, 300.0));
    assert!(approx_eq(ir_rect.width, 300.0));
    assert!(approx_eq(ir_rect.y, 40.0)); // (120 - 40)/2
    assert!(approx_eq(lb_rect.x, 100.0));
    assert!(approx_eq(rb_rect.x, 350.0)); // 100 + 300 - 50
}

#[test]
fn display_list_paint_order_opacity_fill_border_clip_children() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    let card = b.elem(
        root,
        "div",
        ComputedStyle {
            width: Dimension::Px(120.0),
            height: Dimension::Px(80.0),
            padding: Edges::all(10.0),
            border_width: Edges::all(2.0),
            border_color: ColorRgba::rgb(10, 20, 30),
            border_radius: CornerRadii::all(8.0),
            background_color: ColorRgba::rgb(200, 210, 220),
            opacity: 0.5,
            overflow: Overflow::Hidden,
            ..block_style()
        },
    );
    b.text(card, "Hi");

    let (tree, dl) = layout_and_build_display_list(&b.doc, &b.styles, &font, 400, 300, &limits)
        .expect("layout succeeds");

    let card_geom = tree.find_by_node(card).unwrap().geometry;
    assert_eq!(dl.items.len(), 7);
    assert!(matches!(dl.items[0], DisplayItem::PushOpacity { opacity } if approx_eq(opacity, 0.5)));
    assert!(
        matches!(dl.items[1], DisplayItem::FillRect { rect, .. } if rect == card_geom.border_rect)
    );
    assert!(
        matches!(dl.items[2], DisplayItem::StrokeBorder { rect, .. } if rect == card_geom.border_rect)
    );
    assert!(
        matches!(dl.items[3], DisplayItem::PushClip { rect, .. } if rect == card_geom.padding_rect)
    );
    assert!(matches!(
        dl.items[4],
        DisplayItem::DrawGlyphRun { glyph_count: 2, .. }
    ));
    assert!(matches!(dl.items[5], DisplayItem::PopClip));
    assert!(matches!(dl.items[6], DisplayItem::PopOpacity));
}

#[test]
fn enforces_max_layout_boxes_and_steps_with_medium_error_and_graceful_truncation() {
    let log_scope = ScopedThreadLogDir::new_temp("layout_budget_limits");
    let font = Font::builtin_test_font();

    // 1. Breach max_layout_boxes
    {
        let limits = ResourceLimits {
            max_layout_boxes: 2,
            ..ResourceLimits::strict_for_tests()
        };
        let mut b = TestBuilder::new(limits);
        let root = b.root();
        let wrapper = b.elem(root, "div", block_style());
        for _ in 0..5 {
            b.elem(
                wrapper,
                "div",
                ComputedStyle {
                    height: Dimension::Px(10.0),
                    ..block_style()
                },
            );
        }

        let (tree, _dl) =
            layout_and_build_display_list(&b.doc, &b.styles, &font, 400, 300, &limits)
                .expect("must truncate gracefully without error or panic");
        assert_eq!(tree.box_count(), 2);
    }

    // 2. Breach max_layout_steps
    {
        let limits = ResourceLimits {
            max_layout_steps: 4,
            ..ResourceLimits::strict_for_tests()
        };
        let mut b = TestBuilder::new(limits);
        let root = b.root();
        let wrapper = b.elem(root, "div", block_style());
        for _ in 0..10 {
            b.elem(wrapper, "div", block_style());
        }

        let (tree, _dl) =
            layout_and_build_display_list(&b.doc, &b.styles, &font, 400, 300, &limits)
                .expect("must truncate gracefully when steps exceed limit");
        assert!(tree.box_count() <= 4);
    }

    let medium_log =
        fs::read_to_string(log_scope.path().join("medium.jsonl")).expect("medium log written");
    assert!(medium_log.contains("LAYOUT_BOXES"));
    assert!(medium_log.contains("LAYOUT_STEPS"));
}

#[test]
fn handles_empty_document_non_finite_styles_and_display_limits() {
    let log_scope = ScopedThreadLogDir::new_temp("layout_edge_cases");
    let font = Font::builtin_test_font();

    // Empty document produces empty LayoutTree cleanly.
    let empty_limits = ResourceLimits::strict_for_tests();
    let empty_doc = Document::new(empty_limits);
    let (empty_tree, empty_dl) =
        layout_and_build_display_list(&empty_doc, &[], &font, 0, 0, &empty_limits)
            .expect("empty doc succeeds");
    assert_eq!(empty_tree, LayoutTree::default());
    assert_eq!(empty_tree.box_count(), 0);
    assert_eq!(empty_tree.root, None);
    assert_eq!(empty_dl.background, Color::WHITE);

    // Zero box budget truncates cleanly without panicking.
    let zero_box_limits = ResourceLimits {
        max_layout_boxes: 0,
        ..empty_limits
    };
    let mut zb = TestBuilder::new(zero_box_limits);
    let zb_root = zb.root();
    zb.elem(zb_root, "div", block_style());
    let (zb_tree, _zb_dl) =
        layout_and_build_display_list(&zb.doc, &zb.styles, &font, 100, 100, &zero_box_limits)
            .expect("zero box limit truncates gracefully");
    assert_eq!(zb_tree.box_count(), 0);
    assert_eq!(zb_tree.root, None);

    // Non-finite floats in style must not produce NaN or panic.
    let mut b = TestBuilder::new(empty_limits);
    let root = b.root();
    let weird = b.elem(
        root,
        "div",
        ComputedStyle {
            width: Dimension::Px(f32::NAN),
            height: Dimension::Px(f32::INFINITY),
            padding: Edges::all(f32::NEG_INFINITY),
            opacity: f32::NAN,
            gap: f32::NAN,
            ..block_style()
        },
    );
    b.text(weird, "Safe");
    let (weird_tree, _dl) =
        layout_and_build_display_list(&b.doc, &b.styles, &font, 300, 200, &empty_limits)
            .expect("non-finite styles handled cleanly");
    let geom = weird_tree.find_by_node(weird).unwrap().geometry;
    assert!(geom.border_rect.width.is_finite());
    assert!(geom.border_rect.height.is_finite());

    // DisplayList limit violation returns Medium LumenError cleanly.
    let tight_display = ResourceLimits {
        max_positioned_glyphs: 1,
        ..ResourceLimits::strict_for_tests()
    };
    let err = layout_and_build_display_list(&b.doc, &b.styles, &font, 300, 200, &tight_display)
        .expect_err("glyph limit breach returns LumenError");
    assert_eq!(err.tier, ErrorTier::Medium);

    let _ = fs::read_to_string(log_scope.path().join("medium.jsonl"));
}

#[test]
fn flex_intrinsic_basis_justify_center_align_start_and_display_list_roundtrip() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    let flex = b.elem(
        root,
        "div",
        ComputedStyle {
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::FlexStart,
            width: Dimension::Px(400.0),
            height: Dimension::Px(100.0),
            background_color: ColorRgba::rgb(245, 245, 245),
            ..block_style()
        },
    );
    // Item 1 has auto width and auto flex_basis -> must measure intrinsic text width in Pass 1.
    let item1 = b.elem(
        flex,
        "div",
        ComputedStyle {
            padding: Edges::all(5.0),
            background_color: ColorRgba::rgb(220, 230, 255),
            ..block_style()
        },
    );
    b.text(item1, "Hello");
    let item2 = b.elem(
        flex,
        "div",
        ComputedStyle {
            width: Dimension::Px(60.0),
            height: Dimension::Px(30.0),
            ..block_style()
        },
    );

    let (tree, dl) = layout_and_build_display_list(&b.doc, &b.styles, &font, 500, 300, &limits)
        .expect("layout succeeds");

    let g1 = tree.find_by_node(item1).unwrap().geometry.border_rect;
    let g2 = tree.find_by_node(item2).unwrap().geometry.border_rect;
    let hello_w = font.measure_text("Hello", 16.0);
    assert!(approx_eq(g1.width, hello_w + 10.0));
    assert!(approx_eq(g1.height, 30.0)); // 20px line_height + 10px vertical padding
    assert!(approx_eq(g1.y, 0.0));
    assert!(approx_eq(g2.y, 0.0));
    let total_items_w = g1.width + g2.width;
    assert!(approx_eq(g1.x, (400.0 - total_items_w) * 0.5));

    // Verify DisplayList binary roundtrip validity.
    let encoded = dl.encode_binary(&limits).expect("encode_binary");
    let decoded =
        lumen_display::DisplayList::decode_binary(&encoded, &limits).expect("decode_binary");
    assert_eq!(dl, decoded);
}
