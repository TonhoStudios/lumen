#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fs;

use lumen_css::{
    AlignItems, AutoEdges, BoxShadowSpec, BoxSizing, ColorRgba, ComputedStyle, CornerRadii,
    CssTransform2D, Dimension, Display, Edges, FlexDirection, FlexWrap, GradientStop,
    GridTrackSize, JustifyContent, ObjectFit, Overflow, Position, PseudoElement, RadialGradient,
    TextAlign, TextShadowSpec, TextTransform, WhiteSpace,
};
use lumen_display::{BorderRadii, Color, DisplayItem, Rect};
use lumen_dom::{Document, NodeId};
use lumen_error::{ErrorTier, ScopedThreadLogDir};
use lumen_font::{Font, FontRegistry};
use lumen_limits::ResourceLimits;

use crate::{
    build_accessibility_tree, layout_and_build_display_list, layout_with_images_and_scroll,
    layout_with_state, layout_with_state_and_fonts, AccessibilityRole, HitTestResult, LayoutImage,
    LayoutInteractionState, LayoutTree, ViewportScroll,
};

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
        self.elem_attrs(parent, tag, &[], style)
    }

    fn elem_attrs(
        &mut self,
        parent: NodeId,
        tag: &str,
        attrs: &[(&str, &str)],
        style: ComputedStyle,
    ) -> NodeId {
        let id = self.doc.create_element(tag, attrs).expect("create_element");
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
            text_transform: parent_style.text_transform,
            white_space: parent_style.white_space,
            visibility: parent_style.visibility,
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

fn grid_tracks<const N: usize>(sizes: [GridTrackSize; N]) -> Vec<lumen_css::GridTrack> {
    sizes.into_iter().map(Into::into).collect()
}

#[test]
fn text_decoration_cascade_keeps_ancestor_colors_and_rejects_invalid_shorthand() {
    let logs = ScopedThreadLogDir::new_temp("decoration_cascade");
    let limits = ResourceLimits::strict_for_tests();
    let mut b = TestBuilder::new(limits);
    let root = b.root();
    let link = b.elem_attrs(root, "a", &[("href", "/")], block_style());
    let u = b.elem(root, "u", block_style());
    let span = b.elem(u, "span", block_style());
    let atomic = b.elem(u, "i", block_style());
    let del = b.elem(root, "del", block_style());
    let ua = lumen_css::compute_styles(&b.doc, &[], &limits).unwrap();
    assert_eq!(ua[link.0 as usize].decoration_lines, [true, false, false]);
    assert_eq!(ua[del.0 as usize].decoration_lines, [false, false, true]);
    let css = lumen_css::parse_stylesheet(
        "
        a {text-decoration:none}
        u {text-decoration: solid underline overline red; text-decoration: none underline blue}
        span {text-decoration: none; color: blue}
        i {display:inline-block; text-decoration-line:line-through; text-decoration-color:blue}
    ",
        &limits,
    )
    .unwrap();
    let styles = lumen_css::compute_styles(&b.doc, &[css], &limits).unwrap();
    assert_eq!(styles[link.0 as usize].decorations, [None; 3]);
    let red = Some(lumen_css::ColorRgba {
        r: 255,
        g: 0,
        b: 0,
        a: 255,
    });
    assert_eq!(
        styles[span.0 as usize]
            .decorations
            .map(|d| d.map(|line| line.color)),
        [red, red, None]
    );
    let blue = Some(lumen_css::ColorRgba {
        r: 0,
        g: 0,
        b: 255,
        a: 255,
    });
    assert_eq!(
        styles[atomic.0 as usize]
            .decorations
            .map(|d| d.map(|line| line.color)),
        [None, None, blue]
    );
    assert!(fs::read_to_string(logs.path().join("low.jsonl"))
        .unwrap()
        .contains("CSS_TEXT_DECORATION_UNSUPPORTED"));
}

#[test]
fn decoration_metrics_follow_the_origin_and_offset_inherits_separately() {
    let logs = ScopedThreadLogDir::new_temp("decoration_metrics");
    let limits = ResourceLimits::strict_for_tests();
    let mut b = TestBuilder::new(limits);
    let root = b.root();
    let div = b.elem(root, "div", block_style());
    let span = b.elem(div, "span", block_style());
    let other = b.elem(div, "i", block_style());
    let reset = b.elem(div, "b", block_style());
    let css = lumen_css::parse_stylesheet(
        "
        div {font-size:20px; text-underline-offset: 20%;
             text-decoration: red 0.15em underline;
             text-decoration: 2px overline 1px; text-decoration-thickness:-2px}
        span {font-size:40px; text-decoration:line-through 10%}
        i {display:inline-block; font-size:30px; text-decoration:underline;
           text-decoration-thickness:calc(1px + 10%); text-underline-offset:unset}
        b {display:inline-block; font-size:16px; text-decoration-thickness:5px;
           text-decoration: underline; text-underline-offset: -2px}
    ",
        &limits,
    )
    .unwrap();
    let styles = lumen_css::compute_styles(&b.doc, &[css], &limits).unwrap();
    let lines = |id: NodeId| styles[id.0 as usize].decorations;
    let origin = lines(div)[0].unwrap();
    assert_eq!((origin.thickness, origin.offset), (3.0, 4.0));
    assert_eq!(lines(span)[0], Some(origin));
    assert!(lines(span)[1].is_none());
    assert_eq!(lines(span)[2].unwrap().thickness, 4.0);
    let inherited = lines(other)[0].unwrap();
    assert_eq!((inherited.thickness, inherited.offset), (4.0, 6.0));
    let default_size = lines(reset)[0].unwrap();
    assert_eq!((default_size.thickness, default_size.offset), (1.0, -2.0));
    let low = fs::read_to_string(logs.path().join("low.jsonl")).unwrap();
    assert!(low.contains("invalid or unsupported value for text-decoration-thickness"));
    assert!(!low.contains("-2px"));
}

#[test]
fn underline_offset_moves_only_the_underline_in_the_display_list() {
    let _logs = ScopedThreadLogDir::new_temp("decoration_offset");
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();
    let div = b.elem(root, "div", block_style());
    b.text(div, "Test");
    let render = |offset: &str| {
        let css = lumen_css::parse_stylesheet(&format!("div {{font-size:20px; text-decoration:underline line-through overline red; text-decoration-thickness:3px; text-underline-offset:{offset}}}"),&limits).unwrap();
        let styles = lumen_css::compute_styles(&b.doc, &[css], &limits).unwrap();
        let (_, dl) =
            layout_and_build_display_list(&b.doc, &styles, &font, 200, 100, &limits).unwrap();
        dl.items
            .into_iter()
            .filter_map(|it| match it {
                DisplayItem::FillRect { rect, color, .. }
                    if color == Color::rgba(255, 0, 0, 255) =>
                {
                    Some(rect)
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let above = render("-2px");
    let below = render("0.2em");
    assert_eq!(above.len(), 3);
    assert_eq!(above[1..], below[1..]);
    assert!(below.iter().all(|rect| rect.height == 3.0));
    assert_eq!(below[0].y - above[0].y, 6.0);
}

#[test]
fn text_decoration_wraps_with_glyphs_and_respects_display_budget() {
    let _logs = ScopedThreadLogDir::new_temp("decoration_wrap");
    let mut limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();
    let div = b.elem(root, "div", block_style());
    b.text(div, "word word");
    let css = lumen_css::parse_stylesheet(
        "div {font-size:16px; text-decoration:underline overline line-through red}",
        &limits,
    )
    .unwrap();
    let styles = lumen_css::compute_styles(&b.doc, &[css], &limits).unwrap();
    let width = font.measure_text("word", 16.0);
    let render = |limits: &ResourceLimits| {
        layout_and_build_display_list(&b.doc, &styles, &font, width.ceil() as u32 + 1, 200, limits)
    };
    let (_, dl) = render(&limits).unwrap();
    let lines: Vec<_> = dl
        .items
        .iter()
        .filter_map(|it| match it {
            DisplayItem::FillRect { rect, color, .. } if *color == Color::rgba(255, 0, 0, 255) => {
                Some(rect)
            }
            _ => None,
        })
        .collect();
    assert_eq!(lines.len(), 6);
    assert!(lines
        .iter()
        .all(|r| approx_eq(r.width, width) && r.height == 1.0));
    assert!(lines[1].y < lines[2].y && lines[2].y < lines[0].y && lines[0].y < lines[3].y);
    limits.max_display_items = dl.items.len() - 1;
    assert_eq!(render(&limits).unwrap_err().tier, ErrorTier::Medium);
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
fn white_space_nowrap_pre_and_text_transform_shape_inline_text() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    // Narrow box: normal text would wrap after every word.
    let nowrap = b.elem(
        root,
        "div",
        ComputedStyle {
            width: Dimension::Px(20.0),
            white_space: WhiteSpace::NoWrap,
            text_transform: TextTransform::Uppercase,
            ..block_style()
        },
    );
    b.text(nowrap, "ab cd ef");
    let pre = b.elem(
        root,
        "div",
        ComputedStyle {
            white_space: WhiteSpace::Pre,
            text_transform: TextTransform::Capitalize,
            ..block_style()
        },
    );
    b.text(pre, "gh\n   ij kl");

    let (_tree, dl) = layout_and_build_display_list(&b.doc, &b.styles, &font, 800, 600, &limits)
        .expect("layout succeeds");

    let glyph = |c: char| dl.glyphs.iter().find(|g| g.codepoint == c).unwrap();
    let chars: String = dl
        .glyphs
        .iter()
        .map(|g| g.codepoint)
        .filter(|c| !c.is_whitespace())
        .collect();
    assert_eq!(chars, "ABCDEFGhIjKl");
    // `nowrap`: one line despite the 20px width.
    assert!(approx_eq(glyph('A').y, glyph('E').y));
    // `pre`: the newline breaks the line and leading spaces are kept.
    assert!(glyph('I').y > glyph('G').y);
    let adv_space = font.glyph_advance(' ', 16.0);
    assert!(approx_eq(glyph('I').x - glyph('G').x, 3.0 * adv_space));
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

    // 1b. A dark root paints the dark `Canvas` color instead.
    {
        let mut b = TestBuilder::new(limits);
        let root = b.root();
        let html = b.elem(
            root,
            "html",
            ComputedStyle {
                color_scheme: lumen_css::ColorScheme::Dark,
                ..block_style()
            },
        );
        b.elem(html, "body", block_style());
        let (_tree, dl) =
            layout_and_build_display_list(&b.doc, &b.styles, &font, 320, 240, &limits)
                .expect("layout succeeds");
        assert_eq!(dl.background, Color::rgba(0x12, 0x12, 0x12, 255));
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
                border_colors: [ColorRgba::rgb(255, 0, 0); 4],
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
fn flex_items_do_not_shrink_below_their_min_content_width() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    let row = b.elem(
        root,
        "div",
        ComputedStyle {
            display: Display::Flex,
            width: Dimension::Px(40.0),
            ..block_style()
        },
    );
    // A long unbreakable word: `min-width: auto` keeps it at its min-content width.
    let word = b.elem(row, "div", block_style());
    b.text(word, "Unbreakableword");
    // An explicit `min-width: 0` lets the item shrink to the container.
    let shrinkable = b.elem(
        root,
        "div",
        ComputedStyle {
            display: Display::Flex,
            width: Dimension::Px(40.0),
            ..block_style()
        },
    );
    let zero = b.elem(
        shrinkable,
        "div",
        ComputedStyle {
            min_width: Dimension::Px(0.0),
            ..block_style()
        },
    );
    b.text(zero, "Unbreakableword");

    let (tree, _dl) = layout_and_build_display_list(&b.doc, &b.styles, &font, 800, 600, &limits)
        .expect("layout succeeds");

    let auto_w = tree.find_by_node(word).unwrap().geometry.border_rect.width;
    let zero_w = tree.find_by_node(zero).unwrap().geometry.border_rect.width;
    assert!(
        auto_w > 40.0,
        "auto min width kept content size, got {auto_w}"
    );
    assert!(zero_w <= 40.0, "min-width: 0 shrinks, got {zero_w}");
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
            border_colors: [ColorRgba::rgb(10, 20, 30); 4],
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

fn solid_image(width: u32, height: u32, rgba: [u8; 4]) -> LayoutImage {
    let count = (width as usize) * (height as usize);
    let mut pixels = Vec::with_capacity(count * 4);
    for _ in 0..count {
        pixels.extend_from_slice(&rgba);
    }
    LayoutImage::new(width, height, pixels)
}

#[test]
fn mask_uses_only_source_alpha_and_never_falls_back_to_an_opaque_box() {
    let logs = ScopedThreadLogDir::new_temp("mask_fill");
    let limits = ResourceLimits::strict_for_tests();
    let mut b = TestBuilder::new(limits);
    let root = b.root();
    let parent = b.elem(root, "div", block_style());
    let mut images = HashMap::new();
    images.insert(
        "mask".to_string(),
        LayoutImage::new(2, 1, vec![1, 2, 3, 0, 255, 255, 255, 128]),
    );
    images.insert("bad".to_string(), LayoutImage::new(2, 1, vec![1]));
    for src in ["mask", "bad", "data:image/png,private-image-payload"] {
        b.elem(
            parent,
            "div",
            ComputedStyle {
                mask_image: Some(src.into()),
                width: Dimension::Px(20.0),
                height: Dimension::Px(10.0),
                background_color: ColorRgba::rgba(12, 34, 56, 128),
                ..block_style()
            },
        );
    }
    let (_, dl) = layout_with_images_and_scroll(
        &b.doc,
        &b.styles,
        &Font::builtin_test_font(),
        &images,
        800,
        600,
        ViewportScroll::default(),
        &limits,
    )
    .unwrap();
    let mut drawn = 0;
    for item in &dl.items {
        match item {
            DisplayItem::DrawImage { rgba_pixels, .. } => {
                drawn += 1;
                assert_eq!(rgba_pixels.len(), 20 * 10 * 4);
                assert!(rgba_pixels
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .all(|pair| *pair == [12, 34, 56, 0, 12, 34, 56, 64]));
            }
            DisplayItem::FillRect { color, .. } => assert_ne!(color.r, 12),
            _ => {}
        }
    }
    assert_eq!(drawn, 1);
    assert!(std::fs::read_to_string(logs.path().join("medium.jsonl"))
        .unwrap()
        .contains("MASK_IMAGE_INVALID"));
    let low = std::fs::read_to_string(logs.path().join("low.jsonl")).unwrap();
    assert!(low.contains("MASK_IMAGE_MISSING"));
    assert!(low.contains("embedded data, box 20x10"));
    assert!(!low.contains("private-image-payload"));
}

#[test]
fn repeated_background_keeps_scroll_phase_and_bounds_total_storage() {
    let logs = ScopedThreadLogDir::new_temp("background_budget");
    let limits = ResourceLimits {
        max_ipc_frame_bytes: 32,
        ..ResourceLimits::strict_for_tests()
    };
    let mut b = TestBuilder::new(limits);
    let parent = b.elem(b.root(), "div", block_style());
    for _ in 0..3 {
        b.elem(
            parent,
            "div",
            ComputedStyle {
                background_url: Some("tile".into()),
                width: Dimension::Px(2.0),
                height: Dimension::Px(4.0),
                ..block_style()
            },
        );
    }
    let images = HashMap::from([(
        "tile".to_owned(),
        LayoutImage::new(1, 2, vec![1, 2, 3, 255, 4, 5, 6, 255]),
    )]);
    let (_, dl) = layout_with_images_and_scroll(
        &b.doc,
        &b.styles,
        &Font::builtin_test_font(),
        &images,
        8,
        8,
        ViewportScroll {
            scroll_x: 0.0,
            scroll_y: 1.0,
        },
        &limits,
    )
    .unwrap();
    let layers: Vec<_> = dl
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::DrawImage {
                rect, rgba_pixels, ..
            } => Some((rect.y, rgba_pixels)),
            _ => None,
        })
        .collect();
    assert_eq!(layers.iter().map(|(_, px)| px.len()).sum::<usize>(), 32);
    // The layer starts one row above the viewport, whose first row shows the second one.
    assert_eq!(layers[0].0, -1.0);
    assert_eq!(&layers[0].1[..4], &[1, 2, 3, 255]);
    assert_eq!(&layers[0].1[8..12], &[4, 5, 6, 255]);
    assert_eq!(
        std::fs::read_to_string(logs.path().join("medium.jsonl"))
            .unwrap()
            .matches("CSS_TILE_BYTES")
            .count(),
        1
    );
}

#[test]
fn img_sizing_priority_aspect_ratio_missing_and_invalid_buffers() {
    let log_scope = ScopedThreadLogDir::new_temp("layout_img_sizing");
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();

    let mut images = HashMap::new();
    images.insert(
        "logo.png".to_string(),
        solid_image(120, 60, [255, 0, 0, 255]),
    );
    images.insert(
        "corrupt.png".to_string(),
        LayoutImage::new(10, 10, vec![1, 2, 3]),
    );

    let mut b = TestBuilder::new(limits);
    let root = b.root();
    let p = b.elem(root, "p", block_style());

    // 1. Intrinsic size from LayoutImage (120x60) with InlineBlock
    let img_intrinsic = b.elem_attrs(
        p,
        "img",
        &[("src", "logo.png")],
        ComputedStyle {
            display: Display::InlineBlock,
            padding: Edges::all(5.0),
            border_width: Edges::all(2.0),
            ..ComputedStyle::default()
        },
    );

    // 2. HTML width/height override intrinsic (and "px" suffix + invalid attrs ignored)
    let img_html = b.elem_attrs(
        p,
        "img",
        &[("src", "logo.png"), ("width", "80"), ("height", "30px")],
        ComputedStyle {
            display: Display::Inline,
            ..ComputedStyle::default()
        },
    );

    // 3. CSS overrides HTML attributes
    let img_css = b.elem_attrs(
        p,
        "img",
        &[("src", "logo.png"), ("width", "80"), ("height", "30")],
        ComputedStyle {
            display: Display::InlineBlock,
            width: Dimension::Px(40.0),
            height: Dimension::Px(50.0),
            ..ComputedStyle::default()
        },
    );

    // 4. Only width specified (HTML) -> height preserves 2:1 aspect ratio (60 -> 30)
    let img_aspect_w = b.elem_attrs(
        p,
        "img",
        &[("src", "logo.png"), ("width", "60"), ("height", "0")],
        ComputedStyle {
            display: Display::InlineBlock,
            ..ComputedStyle::default()
        },
    );

    // 5. Only height specified (CSS) -> width preserves 2:1 aspect ratio (45 -> 90)
    let img_aspect_h = b.elem_attrs(
        p,
        "img",
        &[("src", "logo.png"), ("width", "-10")],
        ComputedStyle {
            display: Display::InlineBlock,
            height: Dimension::Px(45.0),
            ..ComputedStyle::default()
        },
    );

    // 6. Missing image without explicit dims -> 0x0, with explicit dims -> 50x25
    let img_missing_zero = b.elem_attrs(
        p,
        "img",
        &[("src", "missing.png")],
        ComputedStyle {
            display: Display::InlineBlock,
            ..ComputedStyle::default()
        },
    );
    let img_missing_sized = b.elem_attrs(
        p,
        "img",
        &[("src", "missing.png"), ("width", "50"), ("height", "25")],
        ComputedStyle {
            display: Display::InlineBlock,
            ..ComputedStyle::default()
        },
    );

    // 7. Corrupt pixel buffer -> logs Medium error and does not emit DrawImage or panic
    let img_corrupt = b.elem_attrs(
        p,
        "img",
        &[("src", "corrupt.png")],
        ComputedStyle {
            display: Display::InlineBlock,
            ..ComputedStyle::default()
        },
    );

    let (tree, dl) = layout_with_images_and_scroll(
        &b.doc,
        &b.styles,
        &font,
        &images,
        800,
        600,
        ViewportScroll::default(),
        &limits,
    )
    .expect("layout with images succeeds");

    let g_intr = tree.find_by_node(img_intrinsic).unwrap().geometry;
    assert!(approx_eq(g_intr.content_rect.width, 120.0));
    assert!(approx_eq(g_intr.content_rect.height, 60.0));
    assert!(approx_eq(g_intr.border_rect.width, 134.0));
    assert!(approx_eq(g_intr.border_rect.height, 74.0));

    let g_html = tree.find_by_node(img_html).unwrap().geometry.content_rect;
    assert!(approx_eq(g_html.width, 80.0));
    assert!(approx_eq(g_html.height, 30.0));

    let g_css = tree.find_by_node(img_css).unwrap().geometry.content_rect;
    assert!(approx_eq(g_css.width, 40.0));
    assert!(approx_eq(g_css.height, 50.0));

    let g_aw = tree
        .find_by_node(img_aspect_w)
        .unwrap()
        .geometry
        .content_rect;
    assert!(approx_eq(g_aw.width, 60.0));
    assert!(approx_eq(g_aw.height, 30.0));

    let g_ah = tree
        .find_by_node(img_aspect_h)
        .unwrap()
        .geometry
        .content_rect;
    assert!(approx_eq(g_ah.width, 90.0));
    assert!(approx_eq(g_ah.height, 45.0));

    let g_mz = tree
        .find_by_node(img_missing_zero)
        .unwrap()
        .geometry
        .content_rect;
    assert!(approx_eq(g_mz.width, 0.0));
    assert!(approx_eq(g_mz.height, 0.0));

    let g_ms = tree
        .find_by_node(img_missing_sized)
        .unwrap()
        .geometry
        .content_rect;
    assert!(approx_eq(g_ms.width, 50.0));
    assert!(approx_eq(g_ms.height, 25.0));

    assert!(tree.find_by_node(img_corrupt).is_some());

    // 5 valid images present in `images` (intrinsic, html, css, aw, ah) must emit DrawImage;
    // missing and corrupt images must not emit DrawImage.
    let drawn_rects: Vec<Rect> = dl
        .items
        .iter()
        .filter_map(|it| match it {
            DisplayItem::DrawImage {
                rect,
                width,
                height,
                ..
            } => {
                assert_eq!((*width, *height), (120, 60));
                Some(*rect)
            }
            _ => None,
        })
        .collect();
    assert_eq!(drawn_rects.len(), 5);
    assert!(drawn_rects.contains(&g_intr.content_rect));
    assert!(drawn_rects.contains(&g_html));
    assert!(drawn_rects.contains(&g_css));
    assert!(drawn_rects.contains(&g_aw));
    assert!(drawn_rects.contains(&g_ah));

    let medium_log =
        fs::read_to_string(log_scope.path().join("medium.jsonl")).expect("medium log written");
    assert!(medium_log.contains("INVALID_IMAGE_PIXELS"));
}

#[test]
fn img_works_in_block_inline_and_flex_contexts() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut images = HashMap::new();
    images.insert(
        "pic.png".to_string(),
        solid_image(100, 50, [0, 128, 255, 255]),
    );

    let mut b = TestBuilder::new(limits);
    let root = b.root();
    let container = b.elem(
        root,
        "div",
        ComputedStyle {
            width: Dimension::Px(400.0),
            ..block_style()
        },
    );

    // 1. Block <img> with margin: 0 auto centers at x = (400 - 100) / 2 = 150
    let img_block = b.elem_attrs(
        container,
        "img",
        &[("src", "pic.png")],
        ComputedStyle {
            display: Display::Block,
            margin: AutoEdges {
                top: Dimension::Px(0.0),
                right: Dimension::Auto,
                bottom: Dimension::Px(0.0),
                left: Dimension::Auto,
            },
            ..ComputedStyle::default()
        },
    );

    // 2. Inline <img> inside <p> next to text
    let p = b.elem(container, "p", block_style());
    b.text(p, "Hi ");
    let img_inline = b.elem_attrs(
        p,
        "img",
        &[("src", "pic.png"), ("width", "40")],
        ComputedStyle {
            display: Display::Inline,
            ..ComputedStyle::default()
        },
    );

    // 3. Flex Row & Column children
    let flex_row = b.elem(
        container,
        "div",
        ComputedStyle {
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            height: Dimension::Px(100.0),
            column_gap: 10.0,
            ..block_style()
        },
    );
    let img_flex_1 = b.elem_attrs(
        flex_row,
        "img",
        &[("src", "pic.png")],
        ComputedStyle {
            display: Display::InlineBlock,
            ..ComputedStyle::default()
        },
    );
    let img_flex_2 = b.elem_attrs(
        flex_row,
        "img",
        &[("src", "pic.png"), ("width", "60"), ("height", "30")],
        ComputedStyle {
            display: Display::InlineBlock,
            ..ComputedStyle::default()
        },
    );

    let flex_col = b.elem(
        container,
        "div",
        ComputedStyle {
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::FlexStart,
            width: Dimension::Px(200.0),
            ..block_style()
        },
    );
    let img_col = b.elem_attrs(
        flex_col,
        "img",
        &[("src", "pic.png"), ("height", "40")],
        ComputedStyle {
            display: Display::InlineBlock,
            ..ComputedStyle::default()
        },
    );

    let (tree, dl) = layout_with_images_and_scroll(
        &b.doc,
        &b.styles,
        &font,
        &images,
        500,
        500,
        ViewportScroll::default(),
        &limits,
    )
    .expect("layout succeeds");

    let gb = tree.find_by_node(img_block).unwrap().geometry.border_rect;
    assert!(approx_eq(gb.x, 150.0));
    assert!(approx_eq(gb.width, 100.0));
    assert!(approx_eq(gb.height, 50.0));

    let gi = tree.find_by_node(img_inline).unwrap().geometry.border_rect;
    let hi_w = font.measure_text("Hi ", 16.0);
    assert!(approx_eq(gi.x, hi_w));
    assert!(approx_eq(gi.width, 40.0));
    assert!(approx_eq(gi.height, 20.0));

    let gf1 = tree.find_by_node(img_flex_1).unwrap().geometry.border_rect;
    let gf2 = tree.find_by_node(img_flex_2).unwrap().geometry.border_rect;
    assert!(approx_eq(gf1.x, 0.0));
    assert!(approx_eq(gf1.width, 100.0));
    assert!(approx_eq(gf1.height, 50.0));
    assert!(approx_eq(gf2.x, 110.0));
    assert!(approx_eq(gf2.width, 60.0));
    assert!(approx_eq(gf2.height, 30.0));

    let gc = tree.find_by_node(img_col).unwrap().geometry.border_rect;
    assert!(approx_eq(gc.width, 80.0));
    assert!(approx_eq(gc.height, 40.0));

    let draw_img_count = dl
        .items
        .iter()
        .filter(|it| matches!(it, DisplayItem::DrawImage { .. }))
        .count();
    assert_eq!(draw_img_count, 5);
}

#[test]
fn viewport_scroll_translates_display_items_and_updates_culling_while_preserving_page_space() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut images = HashMap::new();
    images.insert(
        "hero.png".to_string(),
        solid_image(60, 40, [10, 200, 10, 255]),
    );

    let mut b = TestBuilder::new(limits);
    let root = b.root();
    let page = b.elem(root, "div", block_style());

    // Top item at y = 10..50
    let top_box = b.elem(
        page,
        "div",
        ComputedStyle {
            margin: AutoEdges {
                top: Dimension::Px(10.0),
                ..AutoEdges::ZERO
            },
            width: Dimension::Px(120.0),
            height: Dimension::Px(40.0),
            background_color: ColorRgba::rgb(255, 0, 0),
            ..block_style()
        },
    );
    b.text(top_box, "Top");

    // Spacer pushing bottom block down to y = 800
    b.elem(
        page,
        "div",
        ComputedStyle {
            height: Dimension::Px(750.0),
            ..block_style()
        },
    );

    // Bottom item at x = 30..230, y = 800..900 (outside 400x600 viewport when scroll_y = 0)
    let bottom_box = b.elem(
        page,
        "div",
        ComputedStyle {
            margin: AutoEdges {
                left: Dimension::Px(30.0),
                ..AutoEdges::ZERO
            },
            width: Dimension::Px(200.0),
            height: Dimension::Px(100.0),
            background_color: ColorRgba::rgb(0, 0, 255),
            border_width: Edges::all(2.0),
            border_colors: [ColorRgba::rgb(0, 0, 0); 4],
            overflow: Overflow::Hidden,
            ..block_style()
        },
    );
    b.text(bottom_box, "Bottom");
    let bottom_img = b.elem_attrs(
        bottom_box,
        "img",
        &[("src", "hero.png")],
        ComputedStyle {
            display: Display::Block,
            ..ComputedStyle::default()
        },
    );

    // 1. Scroll = (0, 0): top_box visible, bottom_box culled
    let (tree0, dl0) = layout_with_images_and_scroll(
        &b.doc,
        &b.styles,
        &font,
        &images,
        400,
        600,
        ViewportScroll::default(),
        &limits,
    )
    .expect("scroll 0");

    let top_geom = tree0.find_by_node(top_box).unwrap().geometry.border_rect;
    let bot_geom = tree0.find_by_node(bottom_box).unwrap().geometry.border_rect;
    assert!(approx_eq(top_geom.y, 10.0));
    assert!(approx_eq(bot_geom.y, 800.0));

    assert!(dl0.items.iter().any(|it| matches!(
        it,
        DisplayItem::FillRect { rect, color, .. }
            if *color == Color::rgba(255, 0, 0, 255) && approx_eq(rect.y, 10.0)
    )));
    assert!(!dl0.items.iter().any(|it| matches!(
        it,
        DisplayItem::FillRect { color, .. } if *color == Color::rgba(0, 0, 255, 255)
    )));
    assert!(!dl0
        .items
        .iter()
        .any(|it| matches!(it, DisplayItem::DrawImage { .. })));

    // 2. Scroll = (20, 400): top_box culled, bottom_box visible at x = 10, y = 400!
    let (tree400, dl400) = layout_with_images_and_scroll(
        &b.doc,
        &b.styles,
        &font,
        &images,
        400,
        600,
        ViewportScroll {
            scroll_x: 20.0,
            scroll_y: 400.0,
        },
        &limits,
    )
    .expect("scroll 400");

    // LayoutTree stays in page space!
    assert_eq!(
        tree400
            .find_by_node(bottom_box)
            .unwrap()
            .geometry
            .border_rect,
        bot_geom
    );

    // Top box must be culled out.
    assert!(!dl400.items.iter().any(|it| matches!(
        it,
        DisplayItem::FillRect { color, .. } if *color == Color::rgba(255, 0, 0, 255)
    )));
    assert!(!dl400.glyphs.iter().any(|g| g.codepoint == 'T'));

    // Bottom box FillRect, StrokeBorder, PushClip, DrawImage, and glyphs all shifted by (-20, -400).
    assert!(dl400.items.iter().any(|it| matches!(
        it,
        DisplayItem::FillRect { rect, color, .. }
            if *color == Color::rgba(0, 0, 255, 255)
                && approx_eq(rect.x, 10.0)
                && approx_eq(rect.y, 400.0)
    )));
    assert!(dl400.items.iter().any(|it| matches!(
        it,
        DisplayItem::StrokeBorder { rect, .. }
            if approx_eq(rect.x, 10.0) && approx_eq(rect.y, 400.0)
    )));
    assert!(dl400.items.iter().any(|it| matches!(
        it,
        DisplayItem::PushClip { rect, .. }
            if approx_eq(rect.x, 12.0) && approx_eq(rect.y, 402.0)
    )));

    let img_page_rect = tree400
        .find_by_node(bottom_img)
        .unwrap()
        .geometry
        .content_rect;
    assert!(dl400.items.iter().any(|it| matches!(
        it,
        DisplayItem::DrawImage { rect, .. }
            if approx_eq(rect.x, img_page_rect.x - 20.0)
                && approx_eq(rect.y, img_page_rect.y - 400.0)
    )));

    let b_glyph_page = dl400.glyphs.iter().find(|g| g.codepoint == 'B').unwrap();
    // Compare against an un-scrolled render with huge viewport height containing y=800.
    let (_tree_tall, dl_tall) = layout_with_images_and_scroll(
        &b.doc,
        &b.styles,
        &font,
        &images,
        400,
        1000,
        ViewportScroll::default(),
        &limits,
    )
    .expect("tall viewport");
    let b_glyph_tall = dl_tall.glyphs.iter().find(|g| g.codepoint == 'B').unwrap();
    assert!(approx_eq(b_glyph_page.x, b_glyph_tall.x - 20.0));
    assert!(approx_eq(b_glyph_page.y, b_glyph_tall.y - 400.0));

    // 3. Non-finite scroll values sanitize safely to 0.0
    let (_tree_nan, dl_nan) = layout_with_images_and_scroll(
        &b.doc,
        &b.styles,
        &font,
        &images,
        400,
        600,
        ViewportScroll {
            scroll_x: f32::NAN,
            scroll_y: f32::INFINITY,
        },
        &limits,
    )
    .expect("non-finite scroll sanitized");
    assert_eq!(dl_nan, dl0);
}

#[test]
fn pointer_events_keep_ancestor_clipping_when_a_child_opts_in() {
    let _logs = ScopedThreadLogDir::new_temp("pointer_clip");
    let limits = ResourceLimits::strict_for_tests();
    let mut b = TestBuilder::new(limits);
    let root = b.root();
    let under = b.elem(root, "div", block_style());
    let cover = b.elem(root, "section", block_style());
    let child = b.elem(cover, "a", block_style());
    let css = lumen_css::parse_stylesheet(
        "
        div, section {position:absolute; left:0; top:0; width:100px; height:40px}
        section {pointer-events:none; width:40px; overflow:hidden; z-index:2}
        a {display:block; width:80px; height:20px; pointer-events:auto}
    ",
        &limits,
    )
    .unwrap();
    let styles = lumen_css::compute_styles(&b.doc, &[css], &limits).unwrap();
    let (tree, _) = layout_and_build_display_list(
        &b.doc,
        &styles,
        &Font::builtin_test_font(),
        120,
        60,
        &limits,
    )
    .unwrap();
    for (x, y, target) in [
        (10.0, 10.0, child),
        (60.0, 10.0, under),
        (10.0, 30.0, under),
    ] {
        let hit = tree.hit_test(&b.doc, x, y).unwrap();
        assert_eq!(hit.node_id, target);
        assert_eq!(
            tree.hit_test_viewport(&b.doc, ViewportScroll::default(), x, y),
            Some(hit)
        );
    }
}

#[test]
fn hit_test_resolves_z_order_nested_link_elements_empty_href_and_multiline_links() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut images = HashMap::new();
    images.insert(
        "icon.png".to_string(),
        solid_image(24, 24, [0, 255, 0, 255]),
    );

    let mut b = TestBuilder::new(limits);
    let root = b.root();

    let wrapper = b.elem(
        root,
        "div",
        ComputedStyle {
            width: Dimension::Px(300.0),
            ..block_style()
        },
    );

    // 1. Plain block child
    let card = b.elem(
        wrapper,
        "div",
        ComputedStyle {
            width: Dimension::Px(100.0),
            height: Dimension::Px(40.0),
            ..block_style()
        },
    );
    b.text(card, "Card");

    // 2. Link containing plain text, a nested <span>, and a nested <img>
    let p_links = b.elem(wrapper, "p", block_style());
    b.text(p_links, "Prefix ");
    let link = b.elem_attrs(
        p_links,
        "a",
        &[("href", "https://lumen.dev/docs")],
        ComputedStyle::default(),
    );
    b.text(link, "Go ");
    let inner_span = b.elem(link, "span", ComputedStyle::default());
    b.text(inner_span, "Now");
    let inner_img = b.elem_attrs(
        link,
        "img",
        &[("src", "icon.png")],
        ComputedStyle {
            display: Display::InlineBlock,
            ..ComputedStyle::default()
        },
    );

    // 3. Link with empty href must NOT resolve as link_href
    let p_empty = b.elem(wrapper, "p", block_style());
    let empty_a = b.elem_attrs(p_empty, "a", &[("href", "")], ComputedStyle::default());
    b.text(empty_a, "NoHref");

    // 4. Multi-line wrapped <a href="..."> inside narrow block
    let narrow = b.elem(
        wrapper,
        "div",
        ComputedStyle {
            width: Dimension::Px(70.0),
            line_height: 20.0,
            ..block_style()
        },
    );
    let multi_a = b.elem_attrs(
        narrow,
        "a",
        &[("href", "https://multi.example/page")],
        ComputedStyle::default(),
    );
    b.text(multi_a, "Hello World");

    let (tree, _dl) = layout_with_images_and_scroll(
        &b.doc,
        &b.styles,
        &font,
        &images,
        500,
        500,
        ViewportScroll::default(),
        &limits,
    )
    .expect("layout succeeds");

    // Outside bounds and non-finite coordinates return None
    assert_eq!(tree.hit_test(&b.doc, -1.0, 5.0), None);
    assert_eq!(tree.hit_test(&b.doc, 450.0, 5.0), None);
    assert_eq!(tree.hit_test(&b.doc, f32::NAN, 5.0), None);

    // Hit inside `card` (z-order picks card over wrapper)
    let card_rect = tree.find_by_node(card).unwrap().geometry.border_rect;
    let hit_card = tree
        .hit_test(&b.doc, card_rect.x + 5.0, card_rect.y + 5.0)
        .expect("hits card");
    assert_eq!(
        hit_card,
        HitTestResult {
            node_id: card,
            box_index: hit_card.box_index,
            link_node_id: None,
            link_href: None,
        }
    );
    // Half-open right edge falls back to `wrapper` (width 300)
    let hit_after_card = tree
        .hit_test(&b.doc, card_rect.x + card_rect.width, card_rect.y + 5.0)
        .expect("hits wrapper");
    assert_eq!(hit_after_card.node_id, wrapper);
    assert_eq!(hit_after_card.link_node_id, None);

    // Direct hit on link text "Go "
    let link_rect = tree.find_by_node(link).unwrap().geometry.border_rect;
    assert!(link_rect.width > 0.0 && link_rect.height > 0.0);
    let hit_link_direct = tree
        .hit_test(&b.doc, link_rect.x + 2.0, link_rect.y + 5.0)
        .expect("hits link");
    assert_eq!(hit_link_direct.node_id, link);
    assert_eq!(hit_link_direct.link_node_id, Some(link));
    assert_eq!(
        hit_link_direct.link_href.as_deref(),
        Some("https://lumen.dev/docs")
    );

    // Hit on non-link "Prefix " in same <p> hits p_links without link
    let prefix_w = font.measure_text("Prefix", 16.0);
    let hit_prefix = tree
        .hit_test(&b.doc, prefix_w * 0.5, link_rect.y + 5.0)
        .expect("hits p_links");
    assert_eq!(hit_prefix.node_id, p_links);
    assert_eq!(hit_prefix.link_node_id, None);
    assert_eq!(hit_prefix.link_href, None);

    // Hit on nested <span> inside <a> returns inner_span with enclosing link
    let span_rect = tree.find_by_node(inner_span).unwrap().geometry.border_rect;
    let hit_span = tree
        .hit_test(&b.doc, span_rect.x + 2.0, span_rect.y + 5.0)
        .expect("hits inner span");
    assert_eq!(hit_span.node_id, inner_span);
    assert_eq!(hit_span.link_node_id, Some(link));
    assert_eq!(
        hit_span.link_href.as_deref(),
        Some("https://lumen.dev/docs")
    );

    // Hit on nested <img> inside <a> returns inner_img with enclosing link
    let img_rect = tree.find_by_node(inner_img).unwrap().geometry.border_rect;
    let hit_img = tree
        .hit_test(&b.doc, img_rect.x + 4.0, img_rect.y + 4.0)
        .expect("hits inner img");
    assert_eq!(hit_img.node_id, inner_img);
    assert_eq!(hit_img.link_node_id, Some(link));
    assert_eq!(hit_img.link_href.as_deref(), Some("https://lumen.dev/docs"));

    // Empty href link does NOT resolve as link
    let empty_rect = tree.find_by_node(empty_a).unwrap().geometry.border_rect;
    let hit_empty = tree
        .hit_test(&b.doc, empty_rect.x + 2.0, empty_rect.y + 5.0)
        .expect("hits empty_a");
    assert_eq!(hit_empty.node_id, empty_a);
    assert_eq!(hit_empty.link_node_id, None);
    assert_eq!(hit_empty.link_href, None);

    // Multi-line wrapped link covers both line 1 and line 2
    let multi_rect = tree.find_by_node(multi_a).unwrap().geometry.border_rect;
    assert!(approx_eq(multi_rect.height, 40.0));
    let hit_line1 = tree
        .hit_test(&b.doc, multi_rect.x + 5.0, multi_rect.y + 10.0)
        .expect("hits line 1 of multiline link");
    let hit_line2 = tree
        .hit_test(&b.doc, multi_rect.x + 5.0, multi_rect.y + 30.0)
        .expect("hits line 2 of multiline link");
    assert_eq!(hit_line1.node_id, multi_a);
    assert_eq!(hit_line1.link_node_id, Some(multi_a));
    assert_eq!(
        hit_line1.link_href.as_deref(),
        Some("https://multi.example/page")
    );
    assert_eq!(hit_line2.node_id, multi_a);
    assert_eq!(hit_line2.link_node_id, Some(multi_a));
    assert_eq!(
        hit_line2.link_href.as_deref(),
        Some("https://multi.example/page")
    );
}

#[test]
fn grid_layout_tracks_fr_percent_px_auto_gaps_spans_and_nesting() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    // 1. Grid with Px(60), Percent(25 of 440 = 110), Auto (80), Fr(1), Fr(2) and 10px column_gap (4 gaps = 40)
    // Remaining for Fr = 440 - 40 - (60 + 110 + 80) = 150 -> 1fr = 50, 2fr = 100.
    let grid = b.elem(
        root,
        "div",
        ComputedStyle {
            display: Display::Grid,
            width: Dimension::Px(440.0),
            column_gap: 10.0,
            row_gap: 8.0,
            align_items: AlignItems::Center,
            grid_template_columns: grid_tracks([
                GridTrackSize::Px(60.0),
                GridTrackSize::Percent(25.0),
                GridTrackSize::Auto,
                GridTrackSize::Fr(1.0),
                GridTrackSize::Fr(2.0),
            ]),
            grid_template_rows: grid_tracks([GridTrackSize::Auto, GridTrackSize::Px(40.0)]),
            ..block_style()
        },
    );

    let g1 = b.elem(
        grid,
        "div",
        ComputedStyle {
            height: Dimension::Px(20.0),
            ..block_style()
        },
    );
    let g2 = b.elem(
        grid,
        "div",
        ComputedStyle {
            height: Dimension::Px(30.0),
            ..block_style()
        },
    );
    let g3 = b.elem(
        grid,
        "div",
        ComputedStyle {
            width: Dimension::Px(80.0),
            height: Dimension::Px(20.0),
            ..block_style()
        },
    );
    let g4 = b.elem(
        grid,
        "div",
        ComputedStyle {
            height: Dimension::Px(20.0),
            ..block_style()
        },
    );
    let g5 = b.elem(
        grid,
        "div",
        ComputedStyle {
            height: Dimension::Px(20.0),
            ..block_style()
        },
    );
    // Out-of-flow absolute child inside grid must NOT consume a grid cell.
    let g_abs = b.elem(
        grid,
        "div",
        ComputedStyle {
            position: Position::Absolute,
            top: Dimension::Px(2.0),
            right: Dimension::Px(2.0),
            width: Dimension::Px(12.0),
            height: Dimension::Px(12.0),
            ..block_style()
        },
    );
    // Row 2: item spanning 2 columns (`col 0..2` -> width 60 + 10 + 110 = 180)
    let g_span = b.elem(
        grid,
        "div",
        ComputedStyle {
            grid_column: lumen_css::GridPlacement::span(2),
            height: Dimension::Px(20.0),
            ..block_style()
        },
    );

    // 2. Grid with row_span and auto-advance when col_span doesn't fit remaining cols
    let span_grid = b.elem(
        root,
        "div",
        ComputedStyle {
            display: Display::Grid,
            width: Dimension::Px(200.0),
            grid_template_columns: grid_tracks([GridTrackSize::Fr(1.0), GridTrackSize::Fr(1.0)]),
            ..block_style()
        },
    );
    let sg1 = b.elem(
        span_grid,
        "div",
        ComputedStyle {
            grid_row: lumen_css::GridPlacement::span(2),
            height: Dimension::Px(50.0),
            ..block_style()
        },
    );
    let sg2 = b.elem(
        span_grid,
        "div",
        ComputedStyle {
            height: Dimension::Px(25.0),
            ..block_style()
        },
    );
    // sg3 spans 2 cols -> doesn't fit in col 1 of row 1, must advance to row 2 (col 0..2)!
    let sg3 = b.elem(
        span_grid,
        "div",
        ComputedStyle {
            grid_column: lumen_css::GridPlacement::span(2),
            height: Dimension::Px(20.0),
            ..block_style()
        },
    );

    // 3. Grid inside Flex and Inline contexts
    let flex_wrap = b.elem(
        root,
        "div",
        ComputedStyle {
            display: Display::Flex,
            width: Dimension::Px(300.0),
            ..block_style()
        },
    );
    let nested_grid = b.elem(
        flex_wrap,
        "div",
        ComputedStyle {
            display: Display::Grid,
            flex_grow: 1.0,
            grid_template_columns: grid_tracks([GridTrackSize::Fr(1.0), GridTrackSize::Fr(1.0)]),
            ..block_style()
        },
    );
    let ng1 = b.elem(
        nested_grid,
        "div",
        ComputedStyle {
            height: Dimension::Px(15.0),
            ..block_style()
        },
    );
    let ng2 = b.elem(
        nested_grid,
        "div",
        ComputedStyle {
            height: Dimension::Px(15.0),
            ..block_style()
        },
    );

    let p_inline = b.elem(root, "p", block_style());
    let span_wrap = b.elem(p_inline, "span", ComputedStyle::default());
    let inline_grid = b.elem(
        span_wrap,
        "div",
        ComputedStyle {
            display: Display::Grid,
            display_inline: true,
            grid_template_columns: grid_tracks([GridTrackSize::Px(30.0), GridTrackSize::Px(40.0)]),
            ..block_style()
        },
    );
    b.elem(
        inline_grid,
        "div",
        ComputedStyle {
            height: Dimension::Px(10.0),
            ..block_style()
        },
    );
    b.elem(
        inline_grid,
        "div",
        ComputedStyle {
            height: Dimension::Px(10.0),
            ..block_style()
        },
    );

    let (tree, _dl) = layout_and_build_display_list(&b.doc, &b.styles, &font, 800, 600, &limits)
        .expect("grid layout succeeds");

    let r1 = tree.find_by_node(g1).unwrap().geometry.border_rect;
    let r2 = tree.find_by_node(g2).unwrap().geometry.border_rect;
    let r3 = tree.find_by_node(g3).unwrap().geometry.border_rect;
    let r4 = tree.find_by_node(g4).unwrap().geometry.border_rect;
    let r5 = tree.find_by_node(g5).unwrap().geometry.border_rect;
    let r_abs = tree.find_by_node(g_abs).unwrap().geometry.border_rect;
    let r_span = tree.find_by_node(g_span).unwrap().geometry.border_rect;

    assert!(approx_eq(r1.x, 0.0) && approx_eq(r1.width, 60.0));
    assert!(approx_eq(r2.x, 70.0) && approx_eq(r2.width, 110.0));
    assert!(approx_eq(r3.x, 190.0) && approx_eq(r3.width, 80.0));
    assert!(approx_eq(r4.x, 280.0) && approx_eq(r4.width, 50.0));
    assert!(approx_eq(r5.x, 340.0) && approx_eq(r5.width, 100.0));
    // AlignItems::Center in 30px tall row 0 -> r1 (20px) sits at y = 5.0
    assert!(approx_eq(r1.y, 5.0));
    assert!(approx_eq(r2.y, 0.0));
    // Row 1 is at y = 30 + 8 = 38, height = 40, centered 20px item sits at 38 + 10 = 48
    assert!(approx_eq(r_span.x, 0.0));
    assert!(approx_eq(r_span.width, 180.0));
    assert!(approx_eq(r_span.y, 48.0));
    // Absolute child positioned relative to grid (if grid wasn't positioned, wait: grid is static so ICB 800!)
    assert!(approx_eq(r_abs.x, 800.0 - 14.0));

    let sg_rect = tree.find_by_node(span_grid).unwrap().geometry.border_rect;
    let rs1 = tree.find_by_node(sg1).unwrap().geometry.border_rect;
    let rs2 = tree.find_by_node(sg2).unwrap().geometry.border_rect;
    let rs3 = tree.find_by_node(sg3).unwrap().geometry.border_rect;
    assert!(approx_eq(rs1.x, 0.0));
    assert!(approx_eq(rs2.x, 100.0));
    assert!(approx_eq(rs3.x, 0.0));
    assert!(approx_eq(rs3.y - sg_rect.y, 50.0));

    let rng1 = tree.find_by_node(ng1).unwrap().geometry.border_rect;
    let rng2 = tree.find_by_node(ng2).unwrap().geometry.border_rect;
    assert!(approx_eq(rng1.width, 150.0));
    assert!(approx_eq(rng2.x, 150.0));
    assert!(approx_eq(rng2.width, 150.0));

    let rig = tree.find_by_node(inline_grid).unwrap().geometry.border_rect;
    assert!(approx_eq(rig.width, 70.0));
}

#[test]
fn grid_enforces_max_grid_tracks_with_medium_error_and_safe_fallback() {
    let log_scope = ScopedThreadLogDir::new_temp("layout_grid_track_limits");
    let font = Font::builtin_test_font();

    // 1. Breach max_grid_tracks with excessive template columns and huge grid_row_span
    {
        let limits = ResourceLimits {
            max_grid_tracks: 4,
            ..ResourceLimits::strict_for_tests()
        };
        let mut b = TestBuilder::new(limits);
        let root = b.root();
        let grid = b.elem(
            root,
            "div",
            ComputedStyle {
                display: Display::Grid,
                width: Dimension::Px(400.0),
                grid_template_columns: vec![GridTrackSize::Fr(1.0).into(); 10],
                ..block_style()
            },
        );
        let big_span = b.elem(
            grid,
            "div",
            ComputedStyle {
                grid_row: lumen_css::GridPlacement::span(65_535),
                height: Dimension::Px(20.0),
                ..block_style()
            },
        );

        let (tree, _dl) =
            layout_and_build_display_list(&b.doc, &b.styles, &font, 500, 500, &limits)
                .expect("grid track limit falls back gracefully");
        let item_rect = tree.find_by_node(big_span).unwrap().geometry.border_rect;
        // Clamped to 4 columns of 100px each -> item sits in first 100px column
        assert!(approx_eq(item_rect.width, 100.0));
    }

    // 2. Zero grid tracks budget falls back without panicking
    {
        let zero_limits = ResourceLimits {
            max_grid_tracks: 0,
            ..ResourceLimits::strict_for_tests()
        };
        let mut b = TestBuilder::new(zero_limits);
        let root = b.root();
        let grid = b.elem(
            root,
            "div",
            ComputedStyle {
                display: Display::Grid,
                width: Dimension::Px(200.0),
                ..block_style()
            },
        );
        b.elem(
            grid,
            "div",
            ComputedStyle {
                height: Dimension::Px(20.0),
                ..block_style()
            },
        );
        let (tree, _dl) =
            layout_and_build_display_list(&b.doc, &b.styles, &font, 300, 300, &zero_limits)
                .expect("zero max_grid_tracks does not panic");
        assert!(tree.find_by_node(grid).is_some());
    }

    let medium_log =
        fs::read_to_string(log_scope.path().join("medium.jsonl")).expect("medium log written");
    assert!(medium_log.contains("GRID_TRACKS"));
}

#[test]
fn table_layout_rows_groups_colspan_uniform_columns_and_row_sync() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    // 1. Explicit width table (300px) with <thead>, <tbody>, <tfoot>, colspan, and row height sync
    let table = b.elem(
        root,
        "table",
        ComputedStyle {
            display: Display::Table,
            width: Dimension::Px(300.0),
            ..block_style()
        },
    );
    let thead = b.elem(table, "thead", ComputedStyle::default());
    let head_row = b.elem(
        thead,
        "tr",
        ComputedStyle {
            display: Display::TableRow,
            ..ComputedStyle::default()
        },
    );
    let th_span = b.elem_attrs(
        head_row,
        "th",
        &[("colspan", "2")],
        ComputedStyle {
            display: Display::TableCell,
            height: Dimension::Px(24.0),
            ..ComputedStyle::default()
        },
    );
    b.text(th_span, "Header");

    let tbody = b.elem(table, "tbody", ComputedStyle::default());
    let body_row = b.elem(
        tbody,
        "tr",
        ComputedStyle {
            display: Display::TableRow,
            ..ComputedStyle::default()
        },
    );
    let td1 = b.elem(
        body_row,
        "td",
        ComputedStyle {
            display: Display::TableCell,
            width: Dimension::Px(100.0),
            height: Dimension::Px(60.0),
            ..ComputedStyle::default()
        },
    );
    let td2 = b.elem(
        body_row,
        "td",
        ComputedStyle {
            display: Display::TableCell,
            height: Dimension::Px(20.0),
            ..ComputedStyle::default()
        },
    );

    let tfoot = b.elem(table, "tfoot", ComputedStyle::default());
    let foot_row = b.elem(
        tfoot,
        "tr",
        ComputedStyle {
            display: Display::TableRow,
            ..ComputedStyle::default()
        },
    );
    // Outrageous colspan must be capped safely!
    let td_foot = b.elem_attrs(
        foot_row,
        "td",
        &[("colspan", "999999")],
        ComputedStyle {
            display: Display::TableCell,
            height: Dimension::Px(20.0),
            ..ComputedStyle::default()
        },
    );

    // 2. Auto-width table with implicit direct TableCell children (no <tr>)
    let auto_table = b.elem(
        root,
        "table",
        ComputedStyle {
            display: Display::Table,
            ..block_style()
        },
    );
    let ac1 = b.elem(
        auto_table,
        "td",
        ComputedStyle {
            display: Display::TableCell,
            width: Dimension::Px(70.0),
            height: Dimension::Px(20.0),
            ..ComputedStyle::default()
        },
    );
    let ac2 = b.elem(
        auto_table,
        "td",
        ComputedStyle {
            display: Display::TableCell,
            width: Dimension::Px(90.0),
            height: Dimension::Px(20.0),
            ..ComputedStyle::default()
        },
    );

    // 3. Stray TableRow/TableCell outside Table falls back gracefully
    let stray_cell = b.elem(
        root,
        "div",
        ComputedStyle {
            display: Display::TableCell,
            width: Dimension::Px(50.0),
            height: Dimension::Px(15.0),
            ..ComputedStyle::default()
        },
    );

    let (tree, _dl) = layout_and_build_display_list(&b.doc, &b.styles, &font, 800, 600, &limits)
        .expect("table layout succeeds");

    let t_rect = tree.find_by_node(table).unwrap().geometry.border_rect;
    assert!(approx_eq(t_rect.width, 300.0));
    assert!(approx_eq(t_rect.height, 24.0 + 60.0 + 20.0));

    let th_rect = tree.find_by_node(th_span).unwrap().geometry.border_rect;
    assert!(approx_eq(th_rect.width, 300.0));

    let td1_rect = tree.find_by_node(td1).unwrap().geometry.border_rect;
    let td2_rect = tree.find_by_node(td2).unwrap().geometry.border_rect;
    // td1 fixed at 100px, td2 absorbs remaining 200px; both share row height 60px!
    assert!(approx_eq(td1_rect.width, 100.0));
    assert!(approx_eq(td2_rect.x, 100.0));
    assert!(approx_eq(td2_rect.width, 200.0));
    assert!(approx_eq(td1_rect.height, 60.0));
    assert!(approx_eq(td2_rect.height, 60.0));

    let foot_rect = tree.find_by_node(td_foot).unwrap().geometry.border_rect;
    assert!(approx_eq(foot_rect.width, 300.0));

    let at_rect = tree.find_by_node(auto_table).unwrap().geometry.border_rect;
    let ac1_rect = tree.find_by_node(ac1).unwrap().geometry.border_rect;
    let ac2_rect = tree.find_by_node(ac2).unwrap().geometry.border_rect;
    assert!(approx_eq(at_rect.width, 160.0));
    assert!(approx_eq(ac1_rect.width, 70.0));
    assert!(approx_eq(ac2_rect.x, 70.0));
    assert!(approx_eq(ac2_rect.width, 90.0));

    assert!(tree.find_by_node(stray_cell).is_some());
}

#[test]
fn positioning_relative_absolute_fixed_overflow_scroll_and_z_index() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    let page = b.elem(
        root,
        "div",
        ComputedStyle {
            width: Dimension::Px(400.0),
            ..block_style()
        },
    );

    // 1. Relative box preserves flow space for next sibling, shifts itself + child
    let rel_box = b.elem(
        page,
        "div",
        ComputedStyle {
            box_sizing: BoxSizing::BorderBox,
            position: Position::Relative,
            left: Dimension::Px(15.0),
            top: Dimension::Px(10.0),
            width: Dimension::Px(200.0),
            height: Dimension::Px(100.0),
            padding: Edges::all(5.0),
            ..block_style()
        },
    );
    let rel_child = b.elem(
        rel_box,
        "div",
        ComputedStyle {
            width: Dimension::Px(40.0),
            height: Dimension::Px(20.0),
            ..block_style()
        },
    );
    // Static intermediate wrapper inside rel_box containing an Absolute badge
    let static_wrap = b.elem(rel_box, "div", block_style());
    let abs_badge = b.elem(
        static_wrap,
        "div",
        ComputedStyle {
            position: Position::Absolute,
            right: Dimension::Px(5.0),
            bottom: Dimension::Px(5.0),
            width: Dimension::Px(30.0),
            height: Dimension::Px(15.0),
            ..block_style()
        },
    );

    // Next sibling after rel_box must start at y = 100 (NOT 110)
    let after_rel = b.elem(
        page,
        "div",
        ComputedStyle {
            width: Dimension::Px(200.0),
            height: Dimension::Px(40.0),
            ..block_style()
        },
    );

    // 2. Z-index overlapping boxes inside positioned container
    let stack_parent = b.elem(
        page,
        "div",
        ComputedStyle {
            position: Position::Relative,
            width: Dimension::Px(200.0),
            height: Dimension::Px(100.0),
            ..block_style()
        },
    );
    let z_top = b.elem(
        stack_parent,
        "div",
        ComputedStyle {
            position: Position::Absolute,
            left: Dimension::Px(10.0),
            top: Dimension::Px(10.0),
            width: Dimension::Px(80.0),
            height: Dimension::Px(80.0),
            z_index: 10,
            background_color: ColorRgba::rgb(255, 0, 0),
            ..block_style()
        },
    );
    let _z_mid = b.elem(
        stack_parent,
        "div",
        ComputedStyle {
            position: Position::Absolute,
            left: Dimension::Px(10.0),
            top: Dimension::Px(10.0),
            width: Dimension::Px(80.0),
            height: Dimension::Px(80.0),
            z_index: 2,
            background_color: ColorRgba::rgb(0, 255, 0),
            ..block_style()
        },
    );
    let _z_back = b.elem(
        stack_parent,
        "div",
        ComputedStyle {
            position: Position::Absolute,
            left: Dimension::Px(10.0),
            top: Dimension::Px(10.0),
            width: Dimension::Px(80.0),
            height: Dimension::Px(80.0),
            z_index: -1,
            background_color: ColorRgba::rgb(0, 0, 255),
            ..block_style()
        },
    );

    // 3. Overflow::Scroll container with scrolled child
    let scroller = b.elem(
        page,
        "div",
        ComputedStyle {
            overflow: Overflow::Scroll,
            width: Dimension::Px(150.0),
            height: Dimension::Px(50.0),
            ..block_style()
        },
    );
    let scroll_item_top = b.elem(
        scroller,
        "div",
        ComputedStyle {
            height: Dimension::Px(50.0),
            background_color: ColorRgba::rgb(11, 22, 33),
            ..block_style()
        },
    );
    let scroll_item_bot = b.elem(
        scroller,
        "div",
        ComputedStyle {
            height: Dimension::Px(50.0),
            background_color: ColorRgba::rgb(44, 55, 66),
            ..block_style()
        },
    );

    // 4. Fixed header pinned to viewport
    let fixed_hdr = b.elem(
        page,
        "header",
        ComputedStyle {
            position: Position::Fixed,
            top: Dimension::Px(0.0),
            left: Dimension::Px(0.0),
            width: Dimension::Px(400.0),
            height: Dimension::Px(30.0),
            z_index: 50,
            background_color: ColorRgba::rgb(250, 250, 250),
            ..block_style()
        },
    );
    let fixed_link = b.elem_attrs(
        fixed_hdr,
        "a",
        &[("href", "https://fixed.example")],
        ComputedStyle::default(),
    );
    b.text(fixed_link, "Nav");

    let mut state = LayoutInteractionState::default();
    state.scroll_offsets.insert(
        scroller,
        ViewportScroll {
            scroll_x: 0.0,
            scroll_y: 50.0,
        },
    );

    let (tree, dl) = layout_with_state(
        &b.doc,
        &b.styles,
        &font,
        &HashMap::new(),
        400,
        300,
        ViewportScroll {
            scroll_x: 0.0,
            scroll_y: 200.0,
        },
        &state,
        &limits,
    )
    .expect("positioning layout succeeds");

    // Relative shift preserved flow space for `after_rel`
    let rel_rect = tree.find_by_node(rel_box).unwrap().geometry.border_rect;
    let rel_child_rect = tree.find_by_node(rel_child).unwrap().geometry.border_rect;
    let after_rect = tree.find_by_node(after_rel).unwrap().geometry.border_rect;
    assert!(approx_eq(rel_rect.x, 15.0));
    assert!(approx_eq(rel_rect.y, 10.0));
    assert!(approx_eq(rel_child_rect.x, 20.0)); // 15 + 5 padding
    assert!(approx_eq(rel_child_rect.y, 15.0)); // 10 + 5 padding
    assert!(approx_eq(after_rect.y, 100.0));

    // Absolute child inside static wrapper resolved against shifted `rel_box.padding_rect`!
    // rel_box.padding_rect = (15, 10, 200, 100) -> right:5, bottom:5 -> x=15+200-30-5=180, y=10+100-15-5=90
    let badge_rect = tree.find_by_node(abs_badge).unwrap().geometry.border_rect;
    assert!(approx_eq(badge_rect.x, 180.0));
    assert!(approx_eq(badge_rect.y, 90.0));

    // Z-index paint order: z_back (-1, blue) -> z_mid (2, green) -> z_top (10, red)
    let stack_rect = tree
        .find_by_node(stack_parent)
        .unwrap()
        .geometry
        .border_rect;
    let hit_stack = tree
        .hit_test(&b.doc, stack_rect.x + 20.0, stack_rect.y + 20.0)
        .expect("hits highest z_index");
    assert_eq!(hit_stack.node_id, z_top);

    // Verify DisplayList fill order matches z-index (-1, then 2, then 10) at scroll=0
    let (_tree0, dl0) = layout_with_state(
        &b.doc,
        &b.styles,
        &font,
        &HashMap::new(),
        400,
        400,
        ViewportScroll::default(),
        &state,
        &limits,
    )
    .expect("scroll 0 succeeds");
    let fill_colors: Vec<Color> = dl0
        .items
        .iter()
        .filter_map(|it| match it {
            DisplayItem::FillRect { color, .. } => Some(*color),
            _ => None,
        })
        .collect();
    let idx_blue = fill_colors
        .iter()
        .position(|&c| c == Color::rgba(0, 0, 255, 255))
        .unwrap();
    let idx_green = fill_colors
        .iter()
        .position(|&c| c == Color::rgba(0, 255, 0, 255))
        .unwrap();
    let idx_red = fill_colors
        .iter()
        .position(|&c| c == Color::rgba(255, 0, 0, 255))
        .unwrap();
    assert!(idx_blue < idx_green && idx_green < idx_red);

    // Overflow::Scroll shifted `scroll_item_bot` into view at scroller.y (240)
    let scroller_rect = tree.find_by_node(scroller).unwrap().geometry.border_rect;
    assert!(dl0.items.iter().any(|it| matches!(
        it,
        DisplayItem::FillRect { rect, color, .. }
            if *color == Color::rgba(44, 55, 66, 255) && approx_eq(rect.y, scroller_rect.y)
    )));
    // Clipped top item must NOT be hit inside scroller at scroll_y = 50
    let hit_scrolled = tree
        .hit_test_viewport(
            &b.doc,
            ViewportScroll::default(),
            scroller_rect.x + 10.0,
            scroller_rect.y + 10.0,
        )
        .expect("hits scrolled second item");
    assert_eq!(hit_scrolled.node_id, scroll_item_bot);

    // Fixed header remains at y=0 in DisplayList even when page scroll_y = 200!
    assert!(dl.items.iter().any(|it| matches!(
        it,
        DisplayItem::FillRect { rect, color, .. }
            if *color == Color::rgba(250, 250, 250, 255) && approx_eq(rect.y, 0.0)
    )));
    // And hit_test_viewport at (5, 10) while scrolled by 200 hits the fixed link!
    let hit_fixed = tree
        .hit_test_viewport(
            &b.doc,
            ViewportScroll {
                scroll_x: 0.0,
                scroll_y: 200.0,
            },
            5.0,
            10.0,
        )
        .expect("hits fixed header link during scroll");
    assert_eq!(hit_fixed.link_node_id, Some(fixed_link));
    assert_eq!(
        hit_fixed.link_href.as_deref(),
        Some("https://fixed.example")
    );
    let _ = scroll_item_top;
}

#[test]
fn form_controls_intrinsic_sizing_state_overrides_and_focus_ring() {
    let log_scope = ScopedThreadLogDir::new_temp("layout_form_controls");
    let limits = ResourceLimits {
        max_form_text_bytes: 8,
        ..ResourceLimits::strict_for_tests()
    };
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    let form = b.elem(
        root,
        "div",
        ComputedStyle {
            width: Dimension::Px(400.0),
            ..block_style()
        },
    );

    let hidden = b.elem_attrs(
        form,
        "input",
        &[("type", "hidden"), ("value", "secret")],
        ComputedStyle::default(),
    );
    let cb = b.elem_attrs(
        form,
        "input",
        &[("type", "checkbox")],
        ComputedStyle::default(),
    );
    let text_in = b.elem_attrs(
        form,
        "input",
        &[("type", "text"), ("placeholder", "Type")],
        ComputedStyle::default(),
    );
    let ta = b.elem(form, "textarea", ComputedStyle::default());
    b.text(ta, "TooLongValueHere");
    let btn = b.elem(form, "button", ComputedStyle::default());
    b.text(btn, "Send");

    let mut state = LayoutInteractionState {
        focused_node: Some(text_in),
        ..Default::default()
    };
    state.checked_overrides.insert(cb, true);
    state.text_values.insert(text_in, "Hello".to_string());

    let (tree, dl) = layout_with_state(
        &b.doc,
        &b.styles,
        &font,
        &HashMap::new(),
        500,
        400,
        ViewportScroll::default(),
        &state,
        &limits,
    )
    .expect("form control layout succeeds");

    assert!(tree.find_by_node(hidden).is_none());

    let cb_rect = tree.find_by_node(cb).unwrap().geometry.border_rect;
    let in_rect = tree.find_by_node(text_in).unwrap().geometry.border_rect;
    let ta_rect = tree.find_by_node(ta).unwrap().geometry.border_rect;
    let btn_rect = tree.find_by_node(btn).unwrap().geometry.border_rect;

    assert!(approx_eq(cb_rect.width, 16.0) && approx_eq(cb_rect.height, 16.0));
    assert!(approx_eq(in_rect.width, 160.0) && approx_eq(in_rect.height, 26.0));
    assert!(approx_eq(ta_rect.width, 200.0) && approx_eq(ta_rect.height, 68.0));
    assert!(btn_rect.height >= 16.0);
    assert!(btn_rect.width >= font.measure_text("Send", 16.0));

    // Checkbox checked fill (#0284c7) emitted
    assert!(dl.items.iter().any(|it| matches!(
        it,
        DisplayItem::FillRect { color, .. } if *color == Color::rgba(2, 132, 199, 255)
    )));
    // Focus ring (#2563eb, 2px) emitted around focused `text_in`
    let expected_focus_rect = Rect::new(
        in_rect.x - 2.0,
        in_rect.y - 2.0,
        in_rect.width + 4.0,
        in_rect.height + 4.0,
    );
    assert!(dl.items.iter().any(|it| matches!(
        it,
        DisplayItem::StrokeBorder { rect, widths, color, .. }
            if *rect == expected_focus_rect
                && approx_eq(widths.top, 2.0)
                && *color == Color::rgba(37, 99, 235, 255)
    )));

    // Textarea value ("TooLongValueHere" -> clamped to 8 bytes "TooLongV")
    let rendered_chars: String = dl.glyphs.iter().map(|g| g.codepoint).collect();
    assert!(rendered_chars.contains("Hello"));
    assert!(rendered_chars.contains("TooLongV"));
    assert!(!rendered_chars.contains("ValueHere"));
    assert!(rendered_chars.contains("Send"));

    let medium_log =
        fs::read_to_string(log_scope.path().join("medium.jsonl")).expect("medium log written");
    assert!(medium_log.contains("FORM_TEXT_BYTES"));
}

#[test]
fn accessibility_tree_export_roles_state_and_node_limit_truncation() {
    let log_scope = ScopedThreadLogDir::new_temp("layout_a11y_limits");
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    let body = b.elem(root, "body", block_style());
    let h1 = b.elem(body, "h1", block_style());
    b.text(h1, "Dashboard");
    let p = b.elem(body, "p", block_style());
    let link = b.elem_attrs(
        p,
        "a",
        &[("href", "https://lumen.dev")],
        ComputedStyle::default(),
    );
    b.text(link, "Docs");
    let img = b.elem_attrs(
        body,
        "img",
        &[("src", "missing.png"), ("alt", "Logo")],
        ComputedStyle {
            display: Display::InlineBlock,
            width: Dimension::Px(32.0),
            height: Dimension::Px(32.0),
            ..ComputedStyle::default()
        },
    );
    let lbl = b.elem_attrs(body, "label", &[("for", "user")], ComputedStyle::default());
    b.text(lbl, "Username");
    let input = b.elem_attrs(
        body,
        "input",
        &[("id", "user"), ("type", "text")],
        ComputedStyle::default(),
    );
    let cb = b.elem_attrs(
        body,
        "input",
        &[("type", "checkbox"), ("checked", "")],
        ComputedStyle::default(),
    );
    let btn = b.elem(body, "button", ComputedStyle::default());
    b.text(btn, "Save");
    let tbl = b.elem(
        body,
        "table",
        ComputedStyle {
            display: Display::Table,
            ..block_style()
        },
    );
    let tr = b.elem(
        tbl,
        "tr",
        ComputedStyle {
            display: Display::TableRow,
            ..ComputedStyle::default()
        },
    );
    let td = b.elem(
        tr,
        "td",
        ComputedStyle {
            display: Display::TableCell,
            ..ComputedStyle::default()
        },
    );
    b.text(td, "Cell 1");

    let mut state = LayoutInteractionState {
        focused_node: Some(input),
        ..Default::default()
    };
    state.text_values.insert(input, "alice".to_string());

    let (tree, _dl) = layout_with_state(
        &b.doc,
        &b.styles,
        &font,
        &HashMap::new(),
        800,
        600,
        ViewportScroll::default(),
        &state,
        &limits,
    )
    .expect("layout succeeds");

    let a11y = build_accessibility_tree(&b.doc, &tree, &state, &limits);
    let root_idx = a11y.root.expect("a11y root exists");
    assert_eq!(a11y.nodes[root_idx].role, AccessibilityRole::Document);

    let find_role = |nid: NodeId| a11y.nodes.iter().find(|n| n.node_id == nid).unwrap();
    assert_eq!(find_role(body).role, AccessibilityRole::Generic);
    assert_eq!(find_role(h1).role, AccessibilityRole::Heading);
    assert_eq!(find_role(h1).name, "Dashboard");
    assert_eq!(find_role(p).role, AccessibilityRole::Paragraph);
    assert_eq!(find_role(link).role, AccessibilityRole::Link);
    assert_eq!(find_role(link).name, "Docs");
    assert_eq!(find_role(img).role, AccessibilityRole::Image);
    assert_eq!(find_role(img).name, "Logo");

    let in_a11y = find_role(input);
    assert_eq!(in_a11y.role, AccessibilityRole::TextInput);
    assert_eq!(in_a11y.name, "Username");
    assert_eq!(in_a11y.value.as_deref(), Some("alice"));
    assert!(in_a11y.focused);
    assert_eq!(
        in_a11y.bounds,
        tree.find_by_node(input).unwrap().geometry.border_rect
    );

    let cb_a11y = find_role(cb);
    assert_eq!(cb_a11y.role, AccessibilityRole::Checkbox);
    assert_eq!(cb_a11y.checked, Some(true));

    let btn_a11y = find_role(btn);
    assert_eq!(btn_a11y.role, AccessibilityRole::Button);
    assert_eq!(btn_a11y.name, "Save");

    assert_eq!(find_role(tbl).role, AccessibilityRole::Table);
    assert_eq!(find_role(tr).role, AccessibilityRole::Row);
    assert_eq!(find_role(td).role, AccessibilityRole::Cell);
    assert_eq!(find_role(td).name, "Cell 1");

    // Verify max_accessibility_nodes limit truncation & Medium log
    let tight_limits = ResourceLimits {
        max_accessibility_nodes: 4,
        ..limits
    };
    let truncated = build_accessibility_tree(&b.doc, &tree, &state, &tight_limits);
    assert_eq!(truncated.nodes.len(), 4);

    let zero_limits = ResourceLimits {
        max_accessibility_nodes: 0,
        ..limits
    };
    let empty_a11y = build_accessibility_tree(&b.doc, &tree, &state, &zero_limits);
    assert!(empty_a11y.nodes.is_empty());
    assert_eq!(empty_a11y.root, None);

    let medium_log =
        fs::read_to_string(log_scope.path().join("medium.jsonl")).expect("medium log written");
    assert!(medium_log.contains("ACCESSIBILITY_NODES"));
}

#[test]
fn grid_rows_fr_justify_content_and_positioned_grid_container() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    // Grid with Position::Relative, fixed column tracks < container width centered via JustifyContent::Center,
    // and row tracks Fr(1.0) / Fr(2.0) in 310px height with 10px row_gap -> 100px / 200px rows.
    let grid = b.elem(
        root,
        "div",
        ComputedStyle {
            display: Display::Grid,
            position: Position::Relative,
            width: Dimension::Px(300.0),
            height: Dimension::Px(310.0),
            row_gap: 10.0,
            justify_content: JustifyContent::Center,
            grid_template_columns: grid_tracks([GridTrackSize::Px(80.0), GridTrackSize::Px(80.0)]),
            grid_template_rows: grid_tracks([GridTrackSize::Fr(1.0), GridTrackSize::Fr(2.0)]),
            ..block_style()
        },
    );
    let c1 = b.elem(grid, "div", block_style());
    let c2 = b.elem(grid, "div", block_style());
    let c3 = b.elem(grid, "div", block_style());
    let abs_in_grid = b.elem(
        grid,
        "div",
        ComputedStyle {
            position: Position::Absolute,
            bottom: Dimension::Px(10.0),
            right: Dimension::Px(10.0),
            width: Dimension::Px(20.0),
            height: Dimension::Px(20.0),
            ..block_style()
        },
    );

    let (tree, _dl) = layout_and_build_display_list(&b.doc, &b.styles, &font, 500, 500, &limits)
        .expect("grid layout succeeds");

    let r1 = tree.find_by_node(c1).unwrap().geometry.border_rect;
    let r2 = tree.find_by_node(c2).unwrap().geometry.border_rect;
    let r3 = tree.find_by_node(c3).unwrap().geometry.border_rect;
    let r_abs = tree.find_by_node(abs_in_grid).unwrap().geometry.border_rect;

    // 160px of tracks centered in 300px -> starts at x = 70
    assert!(approx_eq(r1.x, 70.0) && approx_eq(r1.height, 100.0));
    assert!(approx_eq(r2.x, 150.0) && approx_eq(r2.height, 100.0));
    assert!(approx_eq(r3.y, 110.0) && approx_eq(r3.height, 200.0));
    // Absolute child resolves against positioned grid's padding_rect (0, 0, 300, 310)
    assert!(approx_eq(r_abs.x, 270.0) && approx_eq(r_abs.y, 280.0));
}

#[test]
fn sticky_negative_offsets_stacking_context_isolation_and_overflow_auto() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    let page = b.elem(
        root,
        "div",
        ComputedStyle {
            width: Dimension::Px(300.0),
            ..block_style()
        },
    );

    // 1. Sticky element with right/bottom insets + nested Fixed child (must stay viewport-pinned!)
    let sticky = b.elem(
        page,
        "div",
        ComputedStyle {
            position: Position::Sticky,
            right: Dimension::Px(12.0),
            bottom: Dimension::Px(8.0),
            width: Dimension::Px(100.0),
            height: Dimension::Px(40.0),
            ..block_style()
        },
    );
    let fixed_inside = b.elem(
        sticky,
        "div",
        ComputedStyle {
            position: Position::Fixed,
            top: Dimension::Px(5.0),
            left: Dimension::Px(5.0),
            width: Dimension::Px(25.0),
            height: Dimension::Px(25.0),
            ..block_style()
        },
    );

    // 2. Stacking context isolation: parent_a (z=1) has child (z=999), parent_b (z=2) must win!
    let sc_wrap = b.elem(
        page,
        "div",
        ComputedStyle {
            position: Position::Relative,
            width: Dimension::Px(100.0),
            height: Dimension::Px(100.0),
            ..block_style()
        },
    );
    let parent_a = b.elem(
        sc_wrap,
        "div",
        ComputedStyle {
            position: Position::Absolute,
            top: Dimension::Px(0.0),
            left: Dimension::Px(0.0),
            width: Dimension::Px(80.0),
            height: Dimension::Px(80.0),
            z_index: 1,
            ..block_style()
        },
    );
    let _child_high_z = b.elem(
        parent_a,
        "div",
        ComputedStyle {
            position: Position::Absolute,
            top: Dimension::Px(0.0),
            left: Dimension::Px(0.0),
            width: Dimension::Px(80.0),
            height: Dimension::Px(80.0),
            z_index: 999,
            ..block_style()
        },
    );
    let parent_b = b.elem(
        sc_wrap,
        "div",
        ComputedStyle {
            position: Position::Absolute,
            top: Dimension::Px(0.0),
            left: Dimension::Px(0.0),
            width: Dimension::Px(80.0),
            height: Dimension::Px(80.0),
            z_index: 2,
            ..block_style()
        },
    );

    // 3. Overflow::Auto clips and scrolls via state.scroll_offsets
    let auto_scroller = b.elem(
        page,
        "div",
        ComputedStyle {
            overflow: Overflow::Auto,
            width: Dimension::Px(120.0),
            height: Dimension::Px(40.0),
            ..block_style()
        },
    );
    b.elem(
        auto_scroller,
        "div",
        ComputedStyle {
            height: Dimension::Px(40.0),
            ..block_style()
        },
    );
    let item2 = b.elem(
        auto_scroller,
        "div",
        ComputedStyle {
            height: Dimension::Px(40.0),
            background_color: ColorRgba::rgb(90, 80, 70),
            ..block_style()
        },
    );

    let mut state = LayoutInteractionState::default();
    state.scroll_offsets.insert(
        auto_scroller,
        ViewportScroll {
            scroll_x: 0.0,
            scroll_y: 40.0,
        },
    );

    let (tree, dl) = layout_with_state(
        &b.doc,
        &b.styles,
        &font,
        &HashMap::new(),
        400,
        400,
        ViewportScroll::default(),
        &state,
        &limits,
    )
    .expect("layout succeeds");

    let sticky_r = tree.find_by_node(sticky).unwrap().geometry.border_rect;
    let fixed_r = tree
        .find_by_node(fixed_inside)
        .unwrap()
        .geometry
        .border_rect;
    // The sticky box is already 12px from the right and 8px from the bottom of the viewport,
    // so it keeps its place in the flow, unlike a relative box.
    assert!(approx_eq(sticky_r.x, 0.0));
    assert!(approx_eq(sticky_r.y, 0.0));
    assert!(approx_eq(fixed_r.x, 5.0) && approx_eq(fixed_r.y, 5.0));

    let sc_r = tree.find_by_node(sc_wrap).unwrap().geometry.border_rect;
    let hit = tree
        .hit_test(&b.doc, sc_r.x + 20.0, sc_r.y + 20.0)
        .expect("hits isolated stacking context parent_b");
    assert_eq!(hit.node_id, parent_b);

    let as_r = tree
        .find_by_node(auto_scroller)
        .unwrap()
        .geometry
        .border_rect;
    assert!(dl.items.iter().any(|it| matches!(
        it,
        DisplayItem::FillRect { rect, color, .. }
            if *color == Color::rgba(90, 80, 70, 255) && approx_eq(rect.y, as_r.y)
    )));
    let hit_item2 = tree
        .hit_test_viewport(
            &b.doc,
            ViewportScroll::default(),
            as_r.x + 10.0,
            as_r.y + 10.0,
        )
        .expect("hits scrolled item2");
    assert_eq!(hit_item2.node_id, item2);
}

#[test]
fn form_password_mask_submit_button_and_fragment_a11y() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    // Multiple root elements -> Fragment anonymous root box
    let pwd = b.elem_attrs(
        root,
        "input",
        &[("type", "password"), ("value", "abc")],
        ComputedStyle::default(),
    );
    let submit = b.elem_attrs(
        root,
        "input",
        &[("type", "submit"), ("value", "Go")],
        ComputedStyle::default(),
    );
    let link = b.elem_attrs(
        root,
        "a",
        &[("href", "https://example.org")],
        ComputedStyle::default(),
    );
    b.text(link, "Home");

    let state = LayoutInteractionState {
        focused_node: Some(link),
        ..Default::default()
    };

    let (tree, dl) = layout_with_state(
        &b.doc,
        &b.styles,
        &font,
        &HashMap::new(),
        400,
        300,
        ViewportScroll::default(),
        &state,
        &limits,
    )
    .expect("fragment form layout succeeds");

    let chars: String = dl.glyphs.iter().map(|g| g.codepoint).collect();
    assert!(chars.contains("***"));
    assert!(!chars.contains("abc"));
    assert!(chars.contains("Go"));
    assert!(chars.contains("Home"));

    // Focused inline <a> link emits 2px focus ring
    assert!(dl.items.iter().any(|it| matches!(
        it,
        DisplayItem::StrokeBorder { widths, color, .. }
            if approx_eq(widths.top, 2.0) && *color == Color::rgba(37, 99, 235, 255)
    )));

    let a11y = build_accessibility_tree(&b.doc, &tree, &state, &limits);
    let a11y_root = a11y.root.expect("a11y root");
    assert_eq!(a11y.nodes[a11y_root].role, AccessibilityRole::Document);
    // Anonymous fragment box flattened cleanly -> Document directly owns pwd, submit, link
    assert!(a11y.nodes[a11y_root].children.len() >= 3);
    assert!(a11y
        .nodes
        .iter()
        .any(|n| n.node_id == pwd && n.role == AccessibilityRole::TextInput));
    assert!(a11y
        .nodes
        .iter()
        .any(|n| n.node_id == submit && n.role == AccessibilityRole::Button && n.name == "Go"));
    assert!(a11y
        .nodes
        .iter()
        .any(|n| n.node_id == link && n.role == AccessibilityRole::Link && n.focused));
}

fn rgba_pixel_at(pixels: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let idx = ((y as usize) * (width as usize) + (x as usize)) * 4;
    [
        pixels[idx],
        pixels[idx + 1],
        pixels[idx + 2],
        pixels[idx + 3],
    ]
}

#[test]
fn svg_intrinsic_dimensions_and_replaced_layout() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    let body = b.elem(root, "body", block_style());
    let svg_attrs = b.elem_attrs(
        body,
        "svg",
        &[("width", "120"), ("height", "80")],
        ComputedStyle::default(),
    );
    let inner_rect = b.elem_attrs(
        svg_attrs,
        "rect",
        &[("width", "10"), ("height", "10")],
        ComputedStyle::default(),
    );
    let svg_viewbox = b.elem_attrs(
        body,
        "svg",
        &[("viewBox", "0 0 200 100")],
        ComputedStyle::default(),
    );
    let svg_default = b.elem(body, "svg", ComputedStyle::default());
    let svg_bad_vb = b.elem_attrs(
        body,
        "svg",
        &[("viewBox", "0 0 -10 50")],
        ComputedStyle::default(),
    );

    assert_eq!(
        crate::tree::svg_intrinsic_dimensions(&b.doc, svg_attrs),
        (120, 80)
    );
    assert_eq!(
        crate::tree::svg_intrinsic_dimensions(&b.doc, svg_viewbox),
        (200, 100)
    );
    assert_eq!(
        crate::tree::svg_intrinsic_dimensions(&b.doc, svg_default),
        (300, 150)
    );
    assert_eq!(
        crate::tree::svg_intrinsic_dimensions(&b.doc, svg_bad_vb),
        (300, 150)
    );

    let (tree, dl) = layout_and_build_display_list(&b.doc, &b.styles, &font, 800, 800, &limits)
        .expect("svg layout succeeds");

    // Internal SVG shape elements must NOT be laid out as separate CSS layout boxes.
    assert!(tree.find_by_node(inner_rect).is_none());

    let r_attrs = tree.find_by_node(svg_attrs).unwrap().geometry.content_rect;
    let r_vb = tree
        .find_by_node(svg_viewbox)
        .unwrap()
        .geometry
        .content_rect;
    let r_def = tree
        .find_by_node(svg_default)
        .unwrap()
        .geometry
        .content_rect;
    assert!(approx_eq(r_attrs.width, 120.0) && approx_eq(r_attrs.height, 80.0));
    assert!(approx_eq(r_vb.width, 200.0) && approx_eq(r_vb.height, 100.0));
    assert!(approx_eq(r_def.width, 300.0) && approx_eq(r_def.height, 150.0));

    let image_items: Vec<(u32, u32)> = dl
        .items
        .iter()
        .filter_map(|it| match it {
            DisplayItem::DrawImage { width, height, .. } => Some((*width, *height)),
            _ => None,
        })
        .collect();
    assert_eq!(
        image_items,
        vec![(120, 80), (200, 100), (300, 150), (300, 150)]
    );
}

#[test]
fn svg_rasterizes_shapes_inheritance_viewbox_and_paths() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    let svg = b.elem_attrs(
        root,
        "svg",
        &[("width", "100"), ("height", "80"), ("viewBox", "0 0 50 40")],
        block_style(),
    );

    // Non-rendered <defs> must be ignored.
    let defs = b.elem(svg, "defs", ComputedStyle::default());
    b.elem_attrs(
        defs,
        "rect",
        &[
            ("x", "0"),
            ("y", "0"),
            ("width", "50"),
            ("height", "40"),
            ("fill", "black"),
        ],
        ComputedStyle::default(),
    );

    // Inherited fill + opacity from <g> onto <rect>
    let grp = b.elem_attrs(
        svg,
        "g",
        &[("fill", "rgb(255, 0, 0)"), ("opacity", "0.5")],
        ComputedStyle::default(),
    );
    b.elem_attrs(
        grp,
        "rect",
        &[("x", "0"), ("y", "0"), ("width", "10"), ("height", "10")],
        ComputedStyle::default(),
    );

    // <circle>
    b.elem_attrs(
        svg,
        "circle",
        &[("cx", "20"), ("cy", "10"), ("r", "5"), ("fill", "#00ff00")],
        ComputedStyle::default(),
    );

    // <line>
    b.elem_attrs(
        svg,
        "line",
        &[
            ("x1", "0"),
            ("y1", "25"),
            ("x2", "20"),
            ("y2", "25"),
            ("stroke", "rgb(0, 0, 255)"),
            ("stroke-width", "2"),
        ],
        ComputedStyle::default(),
    );

    // <polygon>
    b.elem_attrs(
        svg,
        "polygon",
        &[("points", "30,0 40,0 40,10"), ("fill", "rgb(255, 255, 0)")],
        ComputedStyle::default(),
    );

    // <polyline>
    b.elem_attrs(
        svg,
        "polyline",
        &[
            ("points", "0,35 10,35"),
            ("fill", "none"),
            ("stroke", "#ff00ff"),
            ("stroke-width", "2"),
        ],
        ComputedStyle::default(),
    );

    // <path> with M, H, V, Z and transparent stroke/none check
    b.elem_attrs(
        svg,
        "path",
        &[("d", "M30 20H40V30H30Z"), ("fill", "rgb(0, 255, 255)")],
        ComputedStyle::default(),
    );

    // <path> with compact negative numbers (-10-5) and implicit repeated relative l
    b.elem_attrs(
        svg,
        "path",
        &[("d", "M30 35l-10-5 10 0z"), ("fill", "rgb(128, 64, 32)")],
        ComputedStyle::default(),
    );

    // <path> with explicit L, relative m/h/v, and fill="transparent"
    b.elem_attrs(
        svg,
        "path",
        &[
            ("d", "M 42 2 L 48 2 L 48 8 L 42 8 Z"),
            ("fill", "rgb(10, 200, 100)"),
        ],
        ComputedStyle::default(),
    );
    b.elem_attrs(
        svg,
        "rect",
        &[
            ("x", "42"),
            ("y", "2"),
            ("width", "6"),
            ("height", "6"),
            ("fill", "transparent"),
        ],
        ComputedStyle::default(),
    );

    let (_tree, dl) = layout_and_build_display_list(&b.doc, &b.styles, &font, 200, 200, &limits)
        .expect("svg rasterization succeeds");

    let (img_w, img_h, pixels) = dl
        .items
        .iter()
        .find_map(|it| match it {
            DisplayItem::DrawImage {
                width,
                height,
                rgba_pixels,
                ..
            } => Some((*width, *height, rgba_pixels)),
            _ => None,
        })
        .expect("DrawImage emitted for <svg>");

    assert_eq!((img_w, img_h), (100, 80));
    assert_eq!(rgba_pixel_at(pixels, img_w, 10, 10), [255, 0, 0, 128]);
    assert_eq!(rgba_pixel_at(pixels, img_w, 40, 20), [0, 255, 0, 255]);
    assert_eq!(rgba_pixel_at(pixels, img_w, 20, 50), [0, 0, 255, 255]);
    assert_eq!(rgba_pixel_at(pixels, img_w, 75, 5), [255, 255, 0, 255]);
    assert_eq!(rgba_pixel_at(pixels, img_w, 10, 70), [255, 0, 255, 255]);
    assert_eq!(rgba_pixel_at(pixels, img_w, 70, 50), [0, 255, 255, 255]);
    assert_eq!(rgba_pixel_at(pixels, img_w, 55, 62), [128, 64, 32, 255]);
    assert_eq!(rgba_pixel_at(pixels, img_w, 90, 10), [10, 200, 100, 255]);
    // Unpainted area stays transparent
    assert_eq!(rgba_pixel_at(pixels, img_w, 95, 75), [0, 0, 0, 0]);
}

#[test]
fn svg_limits_elements_segments_and_oversized_dimensions_log_medium() {
    let log_scope = ScopedThreadLogDir::new_temp("layout_svg_limits");
    let font = Font::builtin_test_font();

    // 1. max_svg_elements exceeded
    let limits_elem = ResourceLimits {
        max_svg_elements: 1,
        ..ResourceLimits::strict_for_tests()
    };
    let mut b1 = TestBuilder::new(limits_elem);
    let body1 = b1.elem(b1.root(), "body", block_style());
    for _ in 0..2 {
        let s = b1.elem_attrs(
            body1,
            "svg",
            &[("width", "20"), ("height", "20")],
            ComputedStyle::default(),
        );
        b1.elem_attrs(
            s,
            "rect",
            &[("width", "20"), ("height", "20"), ("fill", "red")],
            ComputedStyle::default(),
        );
    }
    let (_t1, dl1) =
        layout_and_build_display_list(&b1.doc, &b1.styles, &font, 200, 200, &limits_elem)
            .expect("svg element limit degrades cleanly");
    let svg_draw_count = dl1
        .items
        .iter()
        .filter(|it| matches!(it, DisplayItem::DrawImage { .. }))
        .count();
    assert_eq!(svg_draw_count, 1);

    // 2. max_svg_path_segments exceeded
    let limits_seg = ResourceLimits {
        max_svg_path_segments: 2,
        ..ResourceLimits::strict_for_tests()
    };
    let mut b2 = TestBuilder::new(limits_seg);
    let svg2 = b2.elem_attrs(
        b2.root(),
        "svg",
        &[("width", "40"), ("height", "40")],
        block_style(),
    );
    b2.elem_attrs(
        svg2,
        "path",
        &[("d", "M 0 0 L 20 0 L 20 20 L 0 20 Z"), ("fill", "blue")],
        ComputedStyle::default(),
    );
    let (_t2, dl2) =
        layout_and_build_display_list(&b2.doc, &b2.styles, &font, 200, 200, &limits_seg)
            .expect("svg segment limit degrades cleanly");
    assert!(dl2
        .items
        .iter()
        .any(|it| matches!(it, DisplayItem::DrawImage { .. })));

    // 3. Oversized SVG rejected cleanly by validate_image_dimensions
    let limits_dim = ResourceLimits {
        max_image_width: 64,
        ..ResourceLimits::strict_for_tests()
    };
    let mut b3 = TestBuilder::new(limits_dim);
    b3.elem_attrs(
        b3.root(),
        "svg",
        &[("width", "128"), ("height", "32")],
        block_style(),
    );
    let (_t3, dl3) =
        layout_and_build_display_list(&b3.doc, &b3.styles, &font, 200, 200, &limits_dim)
            .expect("oversized svg degrades cleanly");
    assert!(!dl3
        .items
        .iter()
        .any(|it| matches!(it, DisplayItem::DrawImage { .. })));

    let medium_log =
        fs::read_to_string(log_scope.path().join("medium.jsonl")).expect("medium log written");
    assert!(medium_log.contains("SVG_ELEMENTS"));
    assert!(medium_log.contains("SVG_PATH_SEGMENTS"));
    assert!(medium_log.contains("IMAGE_WIDTH"));
}

#[test]
fn css_transform_2d_updates_box_geometry_and_shifts_child_subtrees() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    let transformed = b.elem(
        root,
        "div",
        ComputedStyle {
            width: Dimension::Px(100.0),
            height: Dimension::Px(50.0),
            padding: Edges::all(5.0),
            border_width: Edges::all(5.0),
            background_color: ColorRgba::rgb(10, 20, 30),
            transform: lumen_css::CssTransform2D {
                translate_x: 20.0,
                translate_y: 10.0,
                scale_x: 2.0,
                scale_y: 1.5,
                ..lumen_css::CssTransform2D::IDENTITY
            },
            ..block_style()
        },
    );
    let child = b.elem(
        transformed,
        "div",
        ComputedStyle {
            width: Dimension::Px(20.0),
            height: Dimension::Px(10.0),
            background_color: ColorRgba::rgb(200, 100, 50),
            ..block_style()
        },
    );
    let fixed_child = b.elem(
        transformed,
        "div",
        ComputedStyle {
            position: Position::Fixed,
            top: Dimension::Px(5.0),
            left: Dimension::Px(5.0),
            width: Dimension::Px(10.0),
            height: Dimension::Px(10.0),
            ..block_style()
        },
    );

    let (tree, dl) = layout_and_build_display_list(&b.doc, &b.styles, &font, 400, 400, &limits)
        .expect("transform layout succeeds");

    let parent_geom = tree.find_by_node(transformed).unwrap().geometry;
    // Original border_rect: (0, 0, 120, 70), padding_rect: (5, 5, 110, 60), content_rect: (10, 10, 100, 50)
    // Scaled (2, 1.5) around (0, 0) + translated (20, 10):
    assert!(approx_eq(parent_geom.border_rect.x, 20.0));
    assert!(approx_eq(parent_geom.border_rect.y, 10.0));
    assert!(approx_eq(parent_geom.border_rect.width, 240.0));
    assert!(approx_eq(parent_geom.border_rect.height, 105.0));

    assert!(approx_eq(parent_geom.padding_rect.x, 30.0));
    assert!(approx_eq(parent_geom.padding_rect.y, 17.5));
    assert!(approx_eq(parent_geom.padding_rect.width, 220.0));
    assert!(approx_eq(parent_geom.padding_rect.height, 90.0));

    assert!(approx_eq(parent_geom.content_rect.x, 40.0));
    assert!(approx_eq(parent_geom.content_rect.y, 25.0));
    assert!(approx_eq(parent_geom.content_rect.width, 200.0));
    assert!(approx_eq(parent_geom.content_rect.height, 75.0));

    // Normal child subtree shifted by (+20, +10) from original (10, 10) -> (30, 20)
    let child_border = tree.find_by_node(child).unwrap().geometry.border_rect;
    assert!(approx_eq(child_border.x, 30.0));
    assert!(approx_eq(child_border.y, 20.0));

    // Fixed child stays viewport-pinned at (5, 5)
    let fixed_border = tree.find_by_node(fixed_child).unwrap().geometry.border_rect;
    assert!(approx_eq(fixed_border.x, 5.0));
    assert!(approx_eq(fixed_border.y, 5.0));

    // Hit-test & DisplayList match transformed geometry
    let hit = tree
        .hit_test(&b.doc, 250.0, 110.0)
        .expect("hits transformed parent box");
    assert_eq!(hit.node_id, transformed);
    assert!(tree.content_width >= 260.0 && tree.content_height >= 115.0);
    assert!(dl.items.iter().any(|it| matches!(
        it,
        DisplayItem::FillRect { rect, color, .. }
            if *color == Color::rgba(10, 20, 30, 255)
                && approx_eq(rect.x, 20.0)
                && approx_eq(rect.y, 10.0)
                && approx_eq(rect.width, 240.0)
                && approx_eq(rect.height, 105.0)
    )));
}

#[test]
fn box_shadow_sharp_offset_spread_radii_and_paint_order() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    let html = b.elem(root, "html", block_style());
    // Body matching canvas_bg with box-shadow must NOT skip its own FillRect.
    let body = b.elem(
        html,
        "body",
        ComputedStyle {
            background_color: ColorRgba::WHITE,
            box_shadow: Some(BoxShadowSpec {
                offset_x: 0.0,
                offset_y: 2.0,
                blur_radius: 0.0,
                spread_radius: 0.0,
                color: ColorRgba::rgba(0, 0, 0, 128),
                inset: false,
            }),
            ..block_style()
        },
    );

    let card = b.elem(
        body,
        "div",
        ComputedStyle {
            margin: AutoEdges {
                top: Dimension::Px(30.0),
                right: Dimension::Px(0.0),
                bottom: Dimension::Px(0.0),
                left: Dimension::Px(20.0),
            },
            width: Dimension::Px(100.0),
            height: Dimension::Px(50.0),
            background_color: ColorRgba::rgb(255, 0, 0),
            border_radius: CornerRadii {
                top_left: 4.0,
                top_right: 0.0,
                bottom_right: 8.0,
                bottom_left: 0.0,
            },
            transform: CssTransform2D {
                translate_x: 10.0,
                translate_y: 5.0,
                scale_x: 1.0,
                scale_y: 1.0,
                ..CssTransform2D::IDENTITY
            },
            box_shadow: Some(BoxShadowSpec {
                offset_x: 6.0,
                offset_y: -4.0,
                blur_radius: 0.0,
                spread_radius: 5.0,
                color: ColorRgba::rgba(10, 20, 30, 200),
                inset: false,
            }),
            ..block_style()
        },
    );

    // Inset and transparent shadows must not emit outer FillRects.
    let _inset = b.elem(
        body,
        "div",
        ComputedStyle {
            width: Dimension::Px(40.0),
            height: Dimension::Px(20.0),
            box_shadow: Some(BoxShadowSpec {
                offset_x: 2.0,
                offset_y: 2.0,
                blur_radius: 0.0,
                spread_radius: 2.0,
                color: ColorRgba::rgba(40, 50, 60, 255),
                inset: true,
            }),
            ..block_style()
        },
    );
    let _transparent = b.elem(
        body,
        "div",
        ComputedStyle {
            width: Dimension::Px(40.0),
            height: Dimension::Px(20.0),
            box_shadow: Some(BoxShadowSpec {
                offset_x: 2.0,
                offset_y: 2.0,
                blur_radius: 0.0,
                spread_radius: 2.0,
                color: ColorRgba::rgba(70, 80, 90, 0),
                inset: false,
            }),
            ..block_style()
        },
    );

    let scroll = ViewportScroll {
        scroll_x: 5.0,
        scroll_y: 2.0,
    };
    let (tree, dl) = layout_with_images_and_scroll(
        &b.doc,
        &b.styles,
        &font,
        &HashMap::new(),
        400,
        400,
        scroll,
        &limits,
    )
    .expect("sharp box-shadow layout succeeds");

    let card_r = tree.find_by_node(card).unwrap().geometry.border_rect;
    assert!(approx_eq(card_r.x, 30.0));
    assert!(approx_eq(card_r.y, 35.0));

    // The rounded shadow sticks out of the box on only some sides, so it is
    // rasterized with the border box knocked out.
    let shadow_pos = dl
        .items
        .iter()
        .position(|it| matches!(it, DisplayItem::DrawImage { .. }))
        .expect("sharp rounded box-shadow image emitted");
    let bg_pos = dl
        .items
        .iter()
        .position(|it| {
            matches!(
                it,
                DisplayItem::FillRect { color, .. } if *color == Color::rgba(255, 0, 0, 255)
            )
        })
        .expect("card background FillRect emitted");
    assert!(
        shadow_pos < bg_pos,
        "box-shadow must be painted before background fill"
    );

    match &dl.items[shadow_pos] {
        DisplayItem::DrawImage {
            rect,
            width,
            rgba_pixels,
            ..
        } => {
            // Shadow rect: (30 - 5) + 6 - 5 = 26.0, (35 - 2) - 4 - 5 = 24.0, 110 x 60,
            // plus one pixel of antialiasing on each side.
            assert!(approx_eq(rect.x, 25.0));
            assert!(approx_eq(rect.y, 23.0));
            assert!(approx_eq(rect.width, 112.0));
            assert!(approx_eq(rect.height, 62.0));
            let alpha = |page_x: u32, page_y: u32| {
                rgba_pixel_at(rgba_pixels, *width, page_x - 25, page_y - 23)[3]
            };
            // Above the box, inside the shadow.
            assert_eq!(alpha(75, 28), 200);
            // Under the box: knocked out.
            assert_eq!(alpha(80, 60), 0);
            // Outside the 9px rounded top-left corner of the shadow.
            assert_eq!(alpha(26, 24), 0);
            // The square top-right corner is filled.
            assert_eq!(alpha(135, 24), 200);
        }
        other => panic!("unexpected display item: {other:?}"),
    }

    // Body background FillRect was NOT omitted because body has box_shadow.
    assert!(dl.items.iter().any(|it| matches!(
        it,
        DisplayItem::FillRect { color, .. } if *color == Color::WHITE
    )));
    assert!(!dl.items.iter().any(|it| matches!(
        it,
        DisplayItem::FillRect { color, .. }
            if *color == Color::rgba(40, 50, 60, 255) || *color == Color::rgba(70, 80, 90, 0)
    )));
}

#[test]
fn tall_shadow_keeps_original_edges_when_scrolled_and_limits_visible_buffer() {
    let logs = ScopedThreadLogDir::new_temp("shadow_viewport");
    let limits = ResourceLimits {
        max_image_height: 100,
        ..ResourceLimits::strict_for_tests()
    };
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    b.elem(
        b.root(),
        "div",
        ComputedStyle {
            width: Dimension::Px(50.0),
            height: Dimension::Px(5000.0),
            box_shadow: Some(BoxShadowSpec {
                offset_x: 0.0,
                offset_y: 0.0,
                blur_radius: 10.0,
                spread_radius: 0.0,
                color: ColorRgba::rgba(10, 20, 30, 200),
                inset: false,
            }),
            ..block_style()
        },
    );
    for (scroll_y, last_row) in [(2000.0, 79), (4960.0, 49)] {
        let (_, list) = layout_with_images_and_scroll(
            &b.doc,
            &b.styles,
            &font,
            &HashMap::new(),
            100,
            80,
            ViewportScroll {
                scroll_x: 0.0,
                scroll_y,
            },
            &limits,
        )
        .unwrap();
        // The alpha the shadow gives a pixel of the viewport.
        let alpha = |x: u32, y: u32| {
            let mut found = None;
            for item in &list.items {
                let DisplayItem::DrawImage {
                    rect,
                    width,
                    height,
                    rgba_pixels,
                } = item
                else {
                    continue;
                };
                assert!(*height <= 100, "one buffer holds {height} rows");
                assert_eq!(rgba_pixels.len(), (width * height * 4) as usize);
                let row = y as f32 - rect.y;
                if row >= 0.0 && row < rect.height {
                    let column = (x as f32 - rect.x) as u32;
                    let value = rgba_pixel_at(rgba_pixels, *width, column, row as u32)[3];
                    assert_eq!(found.replace(value), None, "buffers overlap");
                }
            }
            found.expect("visible shadow")
        };
        // 2.5px right of the box.
        assert_eq!(alpha(52, 0), 113);
        // No shadow under the box itself.
        assert_eq!(alpha(15, 0), 0);
        if scroll_y == 2000.0 {
            assert_eq!(alpha(52, last_row), 113);
        } else {
            assert_eq!(alpha(15, last_row), 1);
        }
    }
    assert!(!logs.path().join("medium.jsonl").exists());
}

#[test]
fn box_shadow_blurred_soft_rgba_and_scroll_consistency() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();

    let card = b.elem(
        root,
        "div",
        ComputedStyle {
            margin: AutoEdges {
                top: Dimension::Px(50.0),
                right: Dimension::Px(0.0),
                bottom: Dimension::Px(0.0),
                left: Dimension::Px(50.0),
            },
            width: Dimension::Px(40.0),
            height: Dimension::Px(30.0),
            background_color: ColorRgba::rgb(250, 250, 250),
            border_radius: CornerRadii::all(6.0),
            box_shadow: Some(BoxShadowSpec {
                offset_x: 4.0,
                offset_y: 6.0,
                blur_radius: 10.0,
                spread_radius: 2.0,
                color: ColorRgba::rgba(20, 40, 80, 200),
                inset: false,
            }),
            ..block_style()
        },
    );

    let scroll = ViewportScroll {
        scroll_x: 10.0,
        scroll_y: 12.0,
    };
    let (_tree, dl) = layout_with_images_and_scroll(
        &b.doc,
        &b.styles,
        &font,
        &HashMap::new(),
        400,
        400,
        scroll,
        &limits,
    )
    .expect("blurred box-shadow layout succeeds");
    let _ = card;

    let img_pos = dl
        .items
        .iter()
        .position(|it| matches!(it, DisplayItem::DrawImage { .. }))
        .expect("blurred box-shadow DrawImage emitted");
    let bg_pos = dl
        .items
        .iter()
        .position(|it| {
            matches!(
                it,
                DisplayItem::FillRect { color, .. } if *color == Color::rgba(250, 250, 250, 255)
            )
        })
        .expect("card background FillRect emitted");
    assert!(img_pos < bg_pos);

    let (rect, width, height, pixels) = match &dl.items[img_pos] {
        DisplayItem::DrawImage {
            rect,
            width,
            height,
            rgba_pixels,
        } => (*rect, *width, *height, rgba_pixels),
        other => panic!("unexpected display item: {other:?}"),
    };
    // Spread rect in page space: (50 + 4 - 2, 50 + 6 - 2, 44, 34) = (52, 54, 44, 34).
    // Expanded by blur=10 -> (42, 44, 64, 54); minus scroll (10, 12) -> (32, 32, 64, 54).
    assert_eq!((width, height), (64, 54));
    assert!(approx_eq(rect.x, 32.0));
    assert!(approx_eq(rect.y, 32.0));
    assert!(approx_eq(rect.width, 64.0));
    assert!(approx_eq(rect.height, 54.0));

    // Inside the spread rect but outside the border box -> full shadow alpha
    assert_eq!(rgba_pixel_at(pixels, width, 50, 40), [20, 40, 80, 200]);
    // Under the border box -> knocked out
    assert_eq!(rgba_pixel_at(pixels, width, 32, 27)[3], 0);
    // Outside straight left edge at x=5.5 (distance = 10.0 - 5.5 = 4.5, falloff = 0.55)
    let edge_px = rgba_pixel_at(pixels, width, 5, 27);
    assert_eq!(&edge_px[0..3], &[20, 40, 80]);
    assert_eq!(edge_px[3], 61);
    // Far outer corner -> transparent
    assert_eq!(rgba_pixel_at(pixels, width, 0, 0)[3], 0);
}

#[test]
fn text_shadow_sharp_and_blurred_clusters() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();

    // 1. Sharp text-shadow
    {
        let mut b = TestBuilder::new(limits);
        let p = b.elem(
            b.root(),
            "p",
            ComputedStyle {
                color: ColorRgba::rgb(255, 255, 255),
                transform: CssTransform2D {
                    translate_x: 15.0,
                    translate_y: 20.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    ..CssTransform2D::IDENTITY
                },
                text_shadow: Some(TextShadowSpec {
                    offset_x: 3.0,
                    offset_y: 4.0,
                    blur_radius: 0.0,
                    color: ColorRgba::rgba(50, 60, 70, 220),
                }),
                ..block_style()
            },
        );
        b.text(p, "Hi");

        let (_tree, dl) =
            layout_and_build_display_list(&b.doc, &b.styles, &font, 400, 300, &limits)
                .expect("sharp text-shadow layout succeeds");

        let runs: Vec<(u32, u32, Color)> = dl
            .items
            .iter()
            .filter_map(|it| match it {
                DisplayItem::DrawGlyphRun {
                    glyph_start,
                    glyph_count,
                    color,
                } => Some((*glyph_start, *glyph_count, *color)),
                _ => None,
            })
            .collect();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].2, Color::rgba(50, 60, 70, 220));
        assert_eq!(runs[1].2, Color::rgba(255, 255, 255, 255));
        assert_eq!(runs[0].1, 2);
        assert_eq!(runs[1].1, 2);

        let shadow_g = &dl.glyphs[runs[0].0 as usize];
        let main_g = &dl.glyphs[runs[1].0 as usize];
        assert!(approx_eq(shadow_g.x - main_g.x, 3.0));
        assert!(approx_eq(shadow_g.y - main_g.y, 4.0));
    }

    // 2. Blurred text-shadow (5-tap soft cluster)
    {
        let mut b = TestBuilder::new(limits);
        let p = b.elem(
            b.root(),
            "p",
            ComputedStyle {
                color: ColorRgba::rgb(10, 10, 10),
                text_shadow: Some(TextShadowSpec {
                    offset_x: 2.0,
                    offset_y: 5.0,
                    blur_radius: 8.0,
                    color: ColorRgba::rgba(0, 0, 0, 210),
                }),
                ..block_style()
            },
        );
        b.text(p, "A");

        let (_tree, dl) =
            layout_and_build_display_list(&b.doc, &b.styles, &font, 400, 300, &limits)
                .expect("blurred text-shadow layout succeeds");

        let runs: Vec<(u32, u32, Color)> = dl
            .items
            .iter()
            .filter_map(|it| match it {
                DisplayItem::DrawGlyphRun {
                    glyph_start,
                    glyph_count,
                    color,
                } => Some((*glyph_start, *glyph_count, *color)),
                _ => None,
            })
            .collect();
        // 5 shadow taps + 1 main run
        assert_eq!(runs.len(), 6);
        let expected_tap_color = Color::rgba(0, 0, 0, 60);
        for run in &runs[..5] {
            assert_eq!(run.2, expected_tap_color);
            assert_eq!(run.1, 1);
        }
        assert_eq!(runs[5].2, Color::rgba(10, 10, 10, 255));

        let main_g = &dl.glyphs[runs[5].0 as usize];
        let tap_offsets: Vec<(f32, f32)> = runs[..5]
            .iter()
            .map(|r| {
                let g = &dl.glyphs[r.0 as usize];
                (g.x - main_g.x, g.y - main_g.y)
            })
            .collect();
        // r = (8.0 * 0.5).max(1.0) = 4.0 around (2.0, 5.0)
        let expected = [(2.0, 5.0), (-2.0, 5.0), (6.0, 5.0), (2.0, 1.0), (2.0, 9.0)];
        for ((ax, ay), (ex, ey)) in tap_offsets.iter().zip(expected.iter()) {
            assert!(approx_eq(*ax, *ex) && approx_eq(*ay, *ey));
        }
    }
}

#[test]
fn shadow_blur_limit_clamps_and_logs_medium_once_and_degrades_oversized() {
    let log_scope = ScopedThreadLogDir::new_temp("layout_shadow_blur_limit");
    let font = Font::builtin_test_font();
    let limits = ResourceLimits {
        max_shadow_blur_px: 12,
        max_image_width: 120,
        ..ResourceLimits::strict_for_tests()
    };

    let mut b = TestBuilder::new(limits);
    let body = b.elem(b.root(), "body", block_style());

    // 1. Box shadow exceeding max_shadow_blur_px (40 -> clamped to 12)
    b.elem(
        body,
        "div",
        ComputedStyle {
            width: Dimension::Px(40.0),
            height: Dimension::Px(20.0),
            box_shadow: Some(BoxShadowSpec {
                offset_x: 0.0,
                offset_y: 0.0,
                blur_radius: 40.0,
                spread_radius: 0.0,
                color: ColorRgba::rgba(0, 0, 0, 180),
                inset: false,
            }),
            ..block_style()
        },
    );

    // 2. Text shadow also exceeding max_shadow_blur_px (30 -> clamped to 12 -> r = 6.0)
    let p = b.elem(
        body,
        "p",
        ComputedStyle {
            color: ColorRgba::BLACK,
            text_shadow: Some(TextShadowSpec {
                offset_x: 0.0,
                offset_y: 0.0,
                blur_radius: 30.0,
                color: ColorRgba::rgba(100, 0, 0, 200),
            }),
            ..block_style()
        },
    );
    b.text(p, "X");

    // 3. Non-finite blur/offsets degrade cleanly without panicking
    b.elem(
        body,
        "div",
        ComputedStyle {
            width: Dimension::Px(20.0),
            height: Dimension::Px(10.0),
            box_shadow: Some(BoxShadowSpec {
                offset_x: f32::INFINITY,
                offset_y: f32::NAN,
                blur_radius: f32::NAN,
                spread_radius: f32::NEG_INFINITY,
                color: ColorRgba::rgba(0, 0, 0, 255),
                inset: false,
            }),
            ..block_style()
        },
    );

    // 4. Oversized blurred box-shadow rejected by validate_image_dimensions without panic
    b.elem(
        body,
        "div",
        ComputedStyle {
            width: Dimension::Px(150.0),
            height: Dimension::Px(10.0),
            box_shadow: Some(BoxShadowSpec {
                offset_x: 0.0,
                offset_y: 0.0,
                blur_radius: 4.0,
                spread_radius: 0.0,
                color: ColorRgba::rgba(0, 0, 0, 255),
                inset: false,
            }),
            ..block_style()
        },
    );

    let (_tree, dl) = layout_and_build_display_list(&b.doc, &b.styles, &font, 400, 400, &limits)
        .expect("shadow limits degrade cleanly");

    // Clamped box-shadow buffer size: (40 + 2*12, 20 + 2*12) = (64, 44). Oversized 158px skipped.
    let img_dims: Vec<(u32, u32)> = dl
        .items
        .iter()
        .filter_map(|it| match it {
            DisplayItem::DrawImage { width, height, .. } => Some((*width, *height)),
            _ => None,
        })
        .collect();
    assert_eq!(img_dims, vec![(64, 44)]);

    // Clamped text-shadow radius: r = (12 * 0.5).max(1.0) = 6.0
    let glyph_runs: Vec<u32> = dl
        .items
        .iter()
        .filter_map(|it| match it {
            DisplayItem::DrawGlyphRun { glyph_start, .. } => Some(*glyph_start),
            _ => None,
        })
        .collect();
    assert_eq!(glyph_runs.len(), 6);
    let main_g = &dl.glyphs[glyph_runs[5] as usize];
    let left_tap_g = &dl.glyphs[glyph_runs[1] as usize];
    assert!(approx_eq(main_g.x - left_tap_g.x, 6.0));

    let medium_log =
        fs::read_to_string(log_scope.path().join("medium.jsonl")).expect("medium log written");
    let blur_log_lines: Vec<&str> = medium_log
        .lines()
        .filter(|line| line.contains("SHADOW_BLUR_PX"))
        .collect();
    assert_eq!(
        blur_log_lines.len(),
        1,
        "SHADOW_BLUR_PX must be logged at most once per PaintCtx"
    );
    assert!(blur_log_lines[0].to_ascii_lowercase().contains("layout"));
    assert!(medium_log.contains("IMAGE_WIDTH"));
}

#[test]
fn pseudo_before_after_inline_and_block_and_web_font_registry_layout() {
    let limits = ResourceLimits::default();
    let default_font = Font::builtin_test_font();
    let mut registry = FontRegistry::new(default_font.clone());
    // Register builtin font bytes under a named web font family to exercise FontRegistry lookup
    // and separate FrameGlyphCache keys in paint.
    let mut b = TestBuilder::new(limits);
    let body = b.elem(b.doc.root(), "body", block_style());
    let p = b.elem(
        body,
        "p",
        ComputedStyle {
            font_family: Some("CustomWebFont".to_owned()),
            ..block_style()
        },
    );
    b.text(p, "Core");

    let card = b.elem(body, "div", block_style());

    let mut state = LayoutInteractionState::default();
    state.pseudo_styles.insert(
        (p, PseudoElement::Before),
        ComputedStyle {
            display: Display::Inline,
            content: Some("[".to_owned()),
            color: ColorRgba::rgba(220, 38, 38, 255),
            ..ComputedStyle::default()
        },
    );
    state.pseudo_styles.insert(
        (p, PseudoElement::After),
        ComputedStyle {
            display: Display::Inline,
            content: Some("]".to_owned()),
            color: ColorRgba::rgba(22, 163, 74, 255),
            ..ComputedStyle::default()
        },
    );
    state.pseudo_styles.insert(
        (card, PseudoElement::Before),
        ComputedStyle {
            display: Display::Block,
            content: Some("HDR".to_owned()),
            height: Dimension::Px(24.0),
            background_color: ColorRgba::rgba(30, 64, 175, 255),
            color: ColorRgba::rgba(255, 255, 255, 255),
            ..block_style()
        },
    );

    registry.register_font("CustomWebFont", default_font);
    let (tree, dl) = layout_with_state_and_fonts(
        &b.doc,
        &b.styles,
        &registry,
        &HashMap::new(),
        400,
        300,
        ViewportScroll::default(),
        &state,
        &limits,
    )
    .expect("pseudo + font registry layout succeeds");

    // Verify glyphs for '[', 'Core', ']', 'HDR' are all emitted and aligned cleanly.
    let rendered_chars: String = dl.glyphs.iter().map(|g| g.codepoint).collect();
    assert!(
        rendered_chars.contains("[Core]"),
        "expected inline ::before/::after around text, got {rendered_chars:?}"
    );
    assert!(
        rendered_chars.contains("HDR"),
        "expected block ::before text 'HDR', got {rendered_chars:?}"
    );
    let card_box = tree
        .boxes
        .iter()
        .find(|bx| bx.node_id == Some(card))
        .expect("card box present");
    assert!(
        card_box.geometry.content_rect.height >= 24.0,
        "block ::before height should expand container: {:?}",
        card_box.geometry
    );
}

#[test]
fn radial_gradient_rasterizes_centered_ellipse_stops_clips_and_validates_limits() {
    let log_scope = ScopedThreadLogDir::new_temp("layout_radial_gradient");
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let body = b.elem(b.root(), "body", block_style());

    let grad = RadialGradient {
        stops: vec![
            GradientStop {
                color: ColorRgba::rgba(255, 0, 0, 255),
                position: 0.0,
            },
            GradientStop {
                color: ColorRgba::rgba(0, 0, 255, 255),
                position: 1.0,
            },
        ],
    };

    let card = b.elem(
        body,
        "div",
        ComputedStyle {
            width: Dimension::Px(80.0),
            height: Dimension::Px(40.0),
            border_radius: CornerRadii::all(10.0),
            background_radial_gradient: Some(grad.clone()),
            ..block_style()
        },
    );

    let (tree, dl) = layout_and_build_display_list(&b.doc, &b.styles, &font, 200, 200, &limits)
        .expect("radial-gradient layout succeeds");
    let card_rect = tree.find_by_node(card).unwrap().geometry.border_rect;

    let mut found_clip = false;
    let mut found_img = false;
    let mut found_pop = false;
    for win in dl.items.windows(3) {
        if let [DisplayItem::PushClip { rect, radii }, DisplayItem::DrawImage {
            rect: img_rect,
            width,
            height,
            rgba_pixels,
        }, DisplayItem::PopClip] = win
        {
            if *rect == card_rect && *img_rect == card_rect {
                found_clip = approx_eq(radii.top_left, 10.0);
                found_img = *width == 80 && *height == 40;
                found_pop = true;
                let center_px = rgba_pixel_at(rgba_pixels, *width, 40, 20);
                let corner_px = rgba_pixel_at(rgba_pixels, *width, 0, 0);
                assert!(
                    center_px[0] > 230 && center_px[2] < 25,
                    "center pixel should be near red stop, got {center_px:?}"
                );
                assert_eq!(
                    corner_px,
                    [0, 0, 255, 255],
                    "corner pixel should clamp to blue stop"
                );
            }
        }
    }
    assert!(
        found_clip && found_img && found_pop,
        "expected PushClip -> DrawImage -> PopClip for rounded radial-gradient"
    );

    // Oversized gradient dimensions are rejected cleanly via validate_image_dimensions
    let tight_limits = ResourceLimits {
        max_image_width: 32,
        ..ResourceLimits::strict_for_tests()
    };
    let mut b2 = TestBuilder::new(tight_limits);
    let body2 = b2.elem(b2.root(), "body", block_style());
    b2.elem(
        body2,
        "div",
        ComputedStyle {
            width: Dimension::Px(64.0),
            height: Dimension::Px(32.0),
            background_radial_gradient: Some(grad),
            ..block_style()
        },
    );
    let (_t2, dl2) =
        layout_and_build_display_list(&b2.doc, &b2.styles, &font, 200, 200, &tight_limits)
            .expect("oversized radial-gradient degrades cleanly");
    assert!(!dl2
        .items
        .iter()
        .any(|it| matches!(it, DisplayItem::DrawImage { .. })));
    let medium_log =
        fs::read_to_string(log_scope.path().join("medium.jsonl")).expect("medium log written");
    assert!(medium_log.contains("IMAGE_WIDTH"));
}

#[test]
fn object_fit_fill_contain_cover_for_img_canvas_and_svg() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut images = HashMap::new();
    images.insert(
        "wide.png".to_owned(),
        solid_image(100, 50, [10, 200, 30, 255]),
    );

    let mut b = TestBuilder::new(limits);
    let body = b.elem(b.root(), "body", block_style());

    let img_fill = b.elem_attrs(
        body,
        "img",
        &[("src", "wide.png")],
        ComputedStyle {
            display: Display::Block,
            width: Dimension::Px(200.0),
            height: Dimension::Px(200.0),
            object_fit: ObjectFit::Fill,
            ..block_style()
        },
    );
    let img_contain = b.elem_attrs(
        body,
        "img",
        &[("src", "wide.png")],
        ComputedStyle {
            display: Display::Block,
            width: Dimension::Px(200.0),
            height: Dimension::Px(200.0),
            object_fit: ObjectFit::Contain,
            ..block_style()
        },
    );
    let img_cover = b.elem_attrs(
        body,
        "img",
        &[("src", "wide.png")],
        ComputedStyle {
            display: Display::Block,
            width: Dimension::Px(200.0),
            height: Dimension::Px(200.0),
            object_fit: ObjectFit::Cover,
            ..block_style()
        },
    );

    let canvas_cover = b.elem_attrs(
        body,
        "canvas",
        &[("width", "100"), ("height", "50")],
        ComputedStyle {
            display: Display::Block,
            width: Dimension::Px(200.0),
            height: Dimension::Px(200.0),
            object_fit: ObjectFit::Cover,
            ..block_style()
        },
    );
    b.doc
        .ensure_canvas_surface(canvas_cover)
        .expect("canvas surface created");

    let svg_contain = b.elem_attrs(
        body,
        "svg",
        &[
            ("width", "100"),
            ("height", "50"),
            ("viewBox", "0 0 100 50"),
        ],
        ComputedStyle {
            display: Display::Block,
            width: Dimension::Px(200.0),
            height: Dimension::Px(200.0),
            object_fit: ObjectFit::Contain,
            ..block_style()
        },
    );
    b.elem_attrs(
        svg_contain,
        "rect",
        &[
            ("x", "0"),
            ("y", "0"),
            ("width", "100"),
            ("height", "50"),
            ("fill", "#ff0000"),
        ],
        ComputedStyle::default(),
    );

    let svg_cover = b.elem_attrs(
        body,
        "svg",
        &[
            ("width", "100"),
            ("height", "50"),
            ("viewBox", "0 0 100 50"),
        ],
        ComputedStyle {
            display: Display::Block,
            width: Dimension::Px(200.0),
            height: Dimension::Px(200.0),
            object_fit: ObjectFit::Cover,
            ..block_style()
        },
    );
    b.elem_attrs(
        svg_cover,
        "rect",
        &[
            ("x", "0"),
            ("y", "0"),
            ("width", "100"),
            ("height", "50"),
            ("fill", "#0000ff"),
        ],
        ComputedStyle::default(),
    );

    let scroll = ViewportScroll {
        scroll_x: 10.0,
        scroll_y: 25.0,
    };
    let (tree, dl) = layout_with_images_and_scroll(
        &b.doc, &b.styles, &font, &images, 600, 1400, scroll, &limits,
    )
    .expect("object-fit layout succeeds");

    let r_fill = tree.find_by_node(img_fill).unwrap().geometry.content_rect;
    let r_contain = tree
        .find_by_node(img_contain)
        .unwrap()
        .geometry
        .content_rect;
    let r_cover = tree.find_by_node(img_cover).unwrap().geometry.content_rect;
    let r_canvas = tree
        .find_by_node(canvas_cover)
        .unwrap()
        .geometry
        .content_rect;
    let r_svg_contain = tree
        .find_by_node(svg_contain)
        .unwrap()
        .geometry
        .content_rect;
    let r_svg_cover = tree.find_by_node(svg_cover).unwrap().geometry.content_rect;

    let trans = |r: Rect| {
        Rect::new(
            r.x - scroll.scroll_x,
            r.y - scroll.scroll_y,
            r.width,
            r.height,
        )
    };

    // 1. img fill -> exact content_rect
    assert!(dl.items.iter().any(|it| matches!(
        it,
        DisplayItem::DrawImage { rect, .. } if *rect == trans(r_fill)
    )));

    // 2. img contain -> centered 200x100 inside 200x200
    let expected_contain = Rect::new(
        r_contain.x - scroll.scroll_x,
        r_contain.y - scroll.scroll_y + 50.0,
        200.0,
        100.0,
    );
    assert!(dl.items.iter().any(|it| matches!(
        it,
        DisplayItem::DrawImage { rect, .. } if *rect == expected_contain
    )));

    // 3. img cover -> PushClip(content_rect, ZERO) -> DrawImage(400x200 centered) -> PopClip
    let expected_img_cover_draw = Rect::new(
        r_cover.x - scroll.scroll_x - 100.0,
        r_cover.y - scroll.scroll_y,
        400.0,
        200.0,
    );
    assert!(dl.items.windows(3).any(|w| matches!(
        w,
        [
            DisplayItem::PushClip { rect: clip_r, radii },
            DisplayItem::DrawImage { rect: draw_r, .. },
            DisplayItem::PopClip
        ] if *clip_r == trans(r_cover)
            && *radii == BorderRadii::ZERO
            && *draw_r == expected_img_cover_draw
    )));

    // 4. canvas cover -> PushClip(content_rect, ZERO) -> DrawImage(400x200 centered) -> PopClip
    let expected_canvas_draw = Rect::new(
        r_canvas.x - scroll.scroll_x - 100.0,
        r_canvas.y - scroll.scroll_y,
        400.0,
        200.0,
    );
    assert!(dl.items.windows(3).any(|w| matches!(
        w,
        [
            DisplayItem::PushClip { rect: clip_r, radii },
            DisplayItem::DrawImage { rect: draw_r, .. },
            DisplayItem::PopClip
        ] if *clip_r == trans(r_canvas)
            && *radii == BorderRadii::ZERO
            && *draw_r == expected_canvas_draw
    )));

    // 5. svg contain -> rasterized at 200x100 and drawn centered vertically
    let expected_svg_contain = Rect::new(
        r_svg_contain.x - scroll.scroll_x,
        r_svg_contain.y - scroll.scroll_y + 50.0,
        200.0,
        100.0,
    );
    assert!(dl.items.iter().any(|it| matches!(
        it,
        DisplayItem::DrawImage { rect, width: 200, height: 100, rgba_pixels }
            if *rect == expected_svg_contain
                && rgba_pixel_at(rgba_pixels, 200, 100, 50) == [255, 0, 0, 255]
    )));

    // 6. svg cover -> PushClip(content_rect, ZERO) -> DrawImage(400x200) -> PopClip
    let expected_svg_cover_draw = Rect::new(
        r_svg_cover.x - scroll.scroll_x - 100.0,
        r_svg_cover.y - scroll.scroll_y,
        400.0,
        200.0,
    );
    assert!(dl.items.windows(3).any(|w| matches!(
        w,
        [
            DisplayItem::PushClip { rect: clip_r, radii },
            DisplayItem::DrawImage { rect: draw_r, width: 400, height: 200, .. },
            DisplayItem::PopClip
        ] if *clip_r == trans(r_svg_cover)
            && *radii == BorderRadii::ZERO
            && *draw_r == expected_svg_cover_draw
    )));
}

#[test]
fn select_and_radio_sizing_state_painting_hittest_and_a11y() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let body = b.elem(b.root(), "body", block_style());

    let lbl_sel = b.elem_attrs(
        body,
        "label",
        &[("for", "country")],
        ComputedStyle::default(),
    );
    b.text(lbl_sel, "Country");

    // <select> using `selected` attribute fallback
    let sel_attr = b.elem_attrs(
        body,
        "select",
        &[("id", "country")],
        ComputedStyle::default(),
    );
    let o1 = b.elem(sel_attr, "option", ComputedStyle::default());
    b.text(o1, "One");
    let o2 = b.elem_attrs(
        sel_attr,
        "option",
        &[("selected", "")],
        ComputedStyle::default(),
    );
    b.text(o2, "Two");

    // <select> using state.select_values override matching option value + explicit size
    let sel_state = b.elem(
        body,
        "select",
        ComputedStyle {
            width: Dimension::Px(180.0),
            height: Dimension::Px(32.0),
            ..ComputedStyle::default()
        },
    );
    let oa = b.elem_attrs(
        sel_state,
        "option",
        &[("value", "a")],
        ComputedStyle::default(),
    );
    b.text(oa, "Alpha");
    let ob = b.elem_attrs(
        sel_state,
        "option",
        &[("value", "b")],
        ComputedStyle::default(),
    );
    b.text(ob, "Beta");

    // Empty <select>
    let sel_empty = b.elem(body, "select", ComputedStyle::default());

    // Radio buttons inside flex row (must not stretch)
    let row = b.elem(
        body,
        "div",
        ComputedStyle {
            display: Display::Flex,
            height: Dimension::Px(40.0),
            ..block_style()
        },
    );
    let lbl_rad = b.elem_attrs(row, "label", &[("for", "opt1")], ComputedStyle::default());
    b.text(lbl_rad, "Choice A");
    let radio_checked = b.elem_attrs(
        row,
        "input",
        &[("id", "opt1"), ("type", "radio"), ("checked", "")],
        ComputedStyle::default(),
    );
    let radio_override = b.elem_attrs(row, "input", &[("type", "radio")], ComputedStyle::default());

    let mut state = LayoutInteractionState {
        focused_node: Some(sel_attr),
        ..Default::default()
    };
    state.select_values.insert(sel_state, "b".to_owned());
    state.checked_overrides.insert(radio_override, true);

    let (tree, dl) = layout_with_state(
        &b.doc,
        &b.styles,
        &font,
        &HashMap::new(),
        600,
        400,
        ViewportScroll::default(),
        &state,
        &limits,
    )
    .expect("select and radio layout succeeds");

    // <option> children are not laid out as separate boxes
    assert!(tree.find_by_node(o1).is_none());
    assert!(tree.find_by_node(oa).is_none());

    let sel_attr_rect = tree.find_by_node(sel_attr).unwrap().geometry.border_rect;
    let sel_state_rect = tree.find_by_node(sel_state).unwrap().geometry.border_rect;
    let sel_empty_rect = tree.find_by_node(sel_empty).unwrap().geometry.border_rect;
    let r1_rect = tree
        .find_by_node(radio_checked)
        .unwrap()
        .geometry
        .border_rect;
    let r2_rect = tree
        .find_by_node(radio_override)
        .unwrap()
        .geometry
        .border_rect;

    assert!(sel_attr_rect.width >= 110.0 && sel_attr_rect.height >= 24.0);
    assert!(approx_eq(sel_state_rect.width, 180.0) && approx_eq(sel_state_rect.height, 32.0));
    assert!(sel_empty_rect.width >= 110.0 && sel_empty_rect.height >= 24.0);
    assert!(approx_eq(r1_rect.width, 14.0) && approx_eq(r1_rect.height, 14.0));
    assert!(approx_eq(r2_rect.width, 14.0) && approx_eq(r2_rect.height, 14.0));

    // Select renders active option text ("Two" and "Beta") and dropdown indicator bars
    let rendered_chars: String = dl.glyphs.iter().map(|g| g.codepoint).collect();
    assert!(rendered_chars.contains("Two"));
    assert!(rendered_chars.contains("Beta"));
    assert!(!rendered_chars.contains("One"));
    assert!(!rendered_chars.contains("Alpha"));

    let indicator_bars = dl
        .items
        .iter()
        .filter(|it| {
            matches!(
                it,
                DisplayItem::FillRect { rect, color, .. }
                    if *color == Color::rgba(71, 85, 105, 255) && approx_eq(rect.height, 1.5)
            )
        })
        .count();
    assert_eq!(indicator_bars, 9, "3 select boxes * 3 dropdown bars");

    // Radio renders circular border (radius = 7.0) and checked inner dot (radius = dot_side * 0.5)
    assert!(dl.items.iter().any(|it| matches!(
        it,
        DisplayItem::StrokeBorder { rect, radii, color, .. }
            if *rect == r1_rect
                && approx_eq(radii.top_left, 7.0)
                && *color == Color::rgba(100, 116, 139, 255)
    )));
    let checked_dots = dl
        .items
        .iter()
        .filter(|it| {
            matches!(
                it,
                DisplayItem::FillRect { rect, radii, color }
                    if *color == Color::rgba(2, 132, 199, 255)
                        && approx_eq(rect.width, rect.height)
                        && approx_eq(radii.top_left, rect.width * 0.5)
                        && rect.width < 14.0
            )
        })
        .count();
    assert_eq!(checked_dots, 2, "both checked radios emit inner circle dot");

    // Hit-testing resolves directly to <select> and <input type="radio">
    let sel_hit = tree
        .hit_test(&b.doc, sel_attr_rect.x + 10.0, sel_attr_rect.y + 10.0)
        .expect("select hit");
    assert_eq!(sel_hit.node_id, sel_attr);
    let radio_hit = tree
        .hit_test(&b.doc, r1_rect.x + 7.0, r1_rect.y + 7.0)
        .expect("radio hit");
    assert_eq!(radio_hit.node_id, radio_checked);

    // AccessibilityTree: ComboBox + Radio roles, values, checked state, and <label> names
    let a11y = build_accessibility_tree(&b.doc, &tree, &state, &limits);
    let sel_a11y = a11y.nodes.iter().find(|n| n.node_id == sel_attr).unwrap();
    assert_eq!(sel_a11y.role, AccessibilityRole::ComboBox);
    assert_eq!(sel_a11y.name, "Country");
    assert_eq!(sel_a11y.value.as_deref(), Some("Two"));
    assert!(sel_a11y.focused);

    let sel_state_a11y = a11y.nodes.iter().find(|n| n.node_id == sel_state).unwrap();
    assert_eq!(sel_state_a11y.role, AccessibilityRole::ComboBox);
    assert_eq!(sel_state_a11y.value.as_deref(), Some("Beta"));

    let sel_empty_a11y = a11y.nodes.iter().find(|n| n.node_id == sel_empty).unwrap();
    assert_eq!(sel_empty_a11y.role, AccessibilityRole::ComboBox);
    assert_eq!(sel_empty_a11y.value.as_deref(), Some(""));

    let radio_a11y = a11y
        .nodes
        .iter()
        .find(|n| n.node_id == radio_checked)
        .unwrap();
    assert_eq!(radio_a11y.role, AccessibilityRole::Radio);
    assert_eq!(radio_a11y.name, "Choice A");
    assert_eq!(radio_a11y.checked, Some(true));

    let radio2_a11y = a11y
        .nodes
        .iter()
        .find(|n| n.node_id == radio_override)
        .unwrap();
    assert_eq!(radio2_a11y.role, AccessibilityRole::Radio);
    assert_eq!(radio2_a11y.checked, Some(true));
}

#[test]
fn button_descendant_text_skips_style_and_script_elements() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let html = b.elem(b.root(), "html", block_style());
    let body = b.elem(html, "body", block_style());
    let btn = b.elem(body, "button", ComputedStyle::default());
    let style_el = b.elem(btn, "style", block_style());
    b.text(style_el, ".foo { display: none; }");
    let script_el = b.elem(btn, "script", block_style());
    b.text(script_el, "console.log('ignored');");
    b.text(btn, "Search");

    let state = LayoutInteractionState::default();
    let (tree, _dl) = layout_with_state(
        &b.doc,
        &b.styles,
        &font,
        &HashMap::new(),
        800,
        600,
        ViewportScroll::default(),
        &state,
        &limits,
    )
    .unwrap();
    let a11y = build_accessibility_tree(&b.doc, &tree, &state, &limits);
    let btn_node = a11y.nodes.iter().find(|n| n.node_id == btn).unwrap();
    assert_eq!(btn_node.name, "Search");
}

#[test]
fn visibility_hidden_preserves_layout_but_skips_painting_unless_overridden() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let body = b.elem(
        b.root(),
        "body",
        ComputedStyle {
            display: Display::Block,
            width: Dimension::Px(400.0),
            ..block_style()
        },
    );
    let hidden = b.elem(
        body,
        "div",
        ComputedStyle {
            display: Display::Block,
            visibility: lumen_css::Visibility::Hidden,
            width: Dimension::Px(100.0),
            height: Dimension::Px(40.0),
            background_color: ColorRgba::rgb(255, 0, 0),
            ..block_style()
        },
    );
    let shown_child = b.elem(
        hidden,
        "div",
        ComputedStyle {
            display: Display::Block,
            visibility: lumen_css::Visibility::Visible,
            width: Dimension::Px(50.0),
            height: Dimension::Px(20.0),
            background_color: ColorRgba::rgb(0, 255, 0),
            ..block_style()
        },
    );
    let after = b.elem(
        body,
        "div",
        ComputedStyle {
            display: Display::Block,
            width: Dimension::Px(80.0),
            height: Dimension::Px(20.0),
            background_color: ColorRgba::rgb(0, 0, 255),
            ..block_style()
        },
    );

    let state = LayoutInteractionState::default();
    let (tree, dl) = layout_with_state(
        &b.doc,
        &b.styles,
        &font,
        &HashMap::new(),
        800,
        600,
        ViewportScroll::default(),
        &state,
        &limits,
    )
    .unwrap();

    // `hidden` still occupies 40px of vertical space before `after`.
    assert_eq!(
        tree.boxes
            .iter()
            .find(|bx| bx.node_id == Some(after))
            .unwrap()
            .geometry
            .border_rect
            .y,
        40.0
    );
    assert!(tree.boxes.iter().any(|bx| bx.node_id == Some(shown_child)));

    // Red background of `hidden` is NOT painted; green child and blue sibling ARE painted.
    let fills: Vec<Color> = dl
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::FillRect { color, .. } => Some(*color),
            _ => None,
        })
        .collect();
    assert!(!fills.contains(&Color::rgba(255, 0, 0, 255)));
    assert!(fills.contains(&Color::rgba(0, 255, 0, 255)));
    assert!(fills.contains(&Color::rgba(0, 0, 255, 255)));
}

#[test]
fn hidden_flex_containers_hide_their_loose_text() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let body = b.elem(
        b.root(),
        "body",
        ComputedStyle {
            display: Display::Block,
            width: Dimension::Px(400.0),
            ..block_style()
        },
    );
    for (display, visibility, color) in [
        (
            Display::Flex,
            lumen_css::Visibility::Hidden,
            ColorRgba::rgb(255, 0, 0),
        ),
        (
            Display::Flex,
            lumen_css::Visibility::Visible,
            ColorRgba::rgb(0, 0, 255),
        ),
    ] {
        let container = b.elem(
            body,
            "div",
            ComputedStyle {
                display,
                visibility,
                color,
                ..block_style()
            },
        );
        b.text(container, "AB");
    }
    let state = LayoutInteractionState::default();
    let (_, dl) = layout_with_state(
        &b.doc,
        &b.styles,
        &font,
        &HashMap::new(),
        800,
        600,
        ViewportScroll::default(),
        &state,
        &limits,
    )
    .unwrap();
    let glyph_colors: Vec<Color> = dl
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::DrawGlyphRun { color, .. } => Some(*color),
            _ => None,
        })
        .collect();
    assert!(!glyph_colors.contains(&Color::rgba(255, 0, 0, 255)));
    assert!(glyph_colors.contains(&Color::rgba(0, 0, 255, 255)));
}

#[test]
fn percentage_translate_shifts_box_by_own_dimensions() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let body = b.elem(
        b.root(),
        "body",
        ComputedStyle {
            display: Display::Block,
            width: Dimension::Px(400.0),
            ..block_style()
        },
    );
    let card = b.elem(
        body,
        "div",
        ComputedStyle {
            display: Display::Block,
            width: Dimension::Px(120.0),
            height: Dimension::Px(60.0),
            transform: CssTransform2D {
                translate_x_pct: 1.0,
                translate_y_pct: -0.5,
                ..CssTransform2D::IDENTITY
            },
            ..block_style()
        },
    );
    let state = LayoutInteractionState::default();
    let (tree, _) = layout_with_state(
        &b.doc,
        &b.styles,
        &font,
        &HashMap::new(),
        800,
        600,
        ViewportScroll::default(),
        &state,
        &limits,
    )
    .unwrap();
    let rect = tree
        .boxes
        .iter()
        .find(|bx| bx.node_id == Some(card))
        .unwrap()
        .geometry
        .border_rect;
    assert!(
        (rect.x - 120.0).abs() < 1e-4,
        "expected x=120, got {}",
        rect.x
    );
    assert!(
        (rect.y - (-30.0)).abs() < 1e-4,
        "expected y=-30, got {}",
        rect.y
    );
}

#[test]
fn nested_lines_follow_float_edges_and_recover_full_width() {
    let _logs = ScopedThreadLogDir::new_temp("nested_float_lines");
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    for (side, width, align, first_x, last_x, first_y) in [
        (
            lumen_css::Float::Left,
            80.0,
            TextAlign::Left,
            80.0,
            0.0,
            0.0,
        ),
        (
            lumen_css::Float::Right,
            80.0,
            TextAlign::Right,
            60.0,
            140.0,
            0.0,
        ),
        (
            lumen_css::Float::Left,
            200.0,
            TextAlign::Left,
            0.0,
            0.0,
            20.0,
        ),
    ] {
        let mut b = TestBuilder::new(limits);
        let root = b.elem(
            b.root(),
            "body",
            ComputedStyle {
                width: Dimension::Px(200.0),
                ..block_style()
            },
        );
        b.elem(
            root,
            "aside",
            ComputedStyle {
                float: side,
                width: Dimension::Px(width),
                height: Dimension::Px(20.0),
                ..block_style()
            },
        );
        let section = b.elem(root, "section", block_style());
        let para = b.elem(
            section,
            "p",
            ComputedStyle {
                text_align: align,
                line_height: 20.0,
                ..block_style()
            },
        );
        let item = ComputedStyle {
            display: Display::InlineBlock,
            width: Dimension::Px(60.0),
            height: Dimension::Px(20.0),
            ..block_style()
        };
        let first = b.elem(para, "span", item.clone());
        b.elem(
            para,
            "br",
            ComputedStyle {
                line_height: 20.0,
                ..Default::default()
            },
        );
        let last = b.elem(para, "span", item);
        let (tree, _) = layout_with_state(
            &b.doc,
            &b.styles,
            &font,
            &HashMap::new(),
            200,
            200,
            ViewportScroll::default(),
            &LayoutInteractionState::default(),
            &limits,
        )
        .unwrap();
        let rect = |id| {
            tree.boxes
                .iter()
                .find(|bx| bx.node_id == Some(id))
                .unwrap()
                .geometry
                .border_rect
        };
        assert!(approx_eq(rect(first).x, first_x), "{:?}", rect(first));
        assert!(approx_eq(rect(first).y, first_y), "{:?}", rect(first));
        assert!(approx_eq(rect(last).x, last_x), "{:?}", rect(last));
        assert!(rect(last).y >= 20.0);
        assert!(approx_eq(rect(para).width, 200.0));
    }
}

#[test]
fn float_left_right_and_clear_both_position_siblings_correctly() {
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let body = b.elem(
        b.root(),
        "body",
        ComputedStyle {
            display: Display::Block,
            width: Dimension::Px(400.0),
            ..block_style()
        },
    );
    let f_left = b.elem(
        body,
        "div",
        ComputedStyle {
            display: Display::Block,
            float: lumen_css::Float::Left,
            width: Dimension::Px(100.0),
            height: Dimension::Px(40.0),
            ..block_style()
        },
    );
    let f_right = b.elem(
        body,
        "div",
        ComputedStyle {
            display: Display::Block,
            float: lumen_css::Float::Right,
            width: Dimension::Px(80.0),
            height: Dimension::Px(60.0),
            ..block_style()
        },
    );
    let cleared = b.elem(
        body,
        "div",
        ComputedStyle {
            display: Display::Block,
            clear: lumen_css::Clear::Both,
            width: Dimension::Px(200.0),
            height: Dimension::Px(20.0),
            ..block_style()
        },
    );

    let state = LayoutInteractionState::default();
    let (tree, _) = layout_with_state(
        &b.doc,
        &b.styles,
        &font,
        &HashMap::new(),
        800,
        600,
        ViewportScroll::default(),
        &state,
        &limits,
    )
    .unwrap();

    let l_rect = tree
        .boxes
        .iter()
        .find(|bx| bx.node_id == Some(f_left))
        .unwrap()
        .geometry
        .border_rect;
    let r_rect = tree
        .boxes
        .iter()
        .find(|bx| bx.node_id == Some(f_right))
        .unwrap()
        .geometry
        .border_rect;
    let c_rect = tree
        .boxes
        .iter()
        .find(|bx| bx.node_id == Some(cleared))
        .unwrap()
        .geometry
        .border_rect;

    assert_eq!(l_rect.x, 0.0);
    assert_eq!(l_rect.y, 0.0);
    assert_eq!(r_rect.x, 320.0);
    assert_eq!(r_rect.y, 0.0);
    assert_eq!(c_rect.y, 60.0);
}

#[test]
fn isolation_sticky_opacity_and_transform_trap_high_z_children() {
    let _logs = ScopedThreadLogDir::new_temp("layout_stacking_context_triggers");
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let cases = [
        (
            "isolation",
            ComputedStyle {
                position: Position::Relative,
                isolation: true,
                width: Dimension::Px(100.0),
                height: Dimension::Px(100.0),
                ..block_style()
            },
        ),
        (
            "sticky",
            ComputedStyle {
                position: Position::Sticky,
                top: Dimension::Px(0.0),
                width: Dimension::Px(100.0),
                height: Dimension::Px(100.0),
                ..block_style()
            },
        ),
        (
            "opacity",
            ComputedStyle {
                position: Position::Relative,
                opacity: 0.9,
                width: Dimension::Px(100.0),
                height: Dimension::Px(100.0),
                ..block_style()
            },
        ),
        (
            "transform",
            ComputedStyle {
                position: Position::Relative,
                transform: lumen_css::CssTransform2D {
                    translate_x: 1.0,
                    ..lumen_css::CssTransform2D::IDENTITY
                },
                width: Dimension::Px(100.0),
                height: Dimension::Px(100.0),
                ..block_style()
            },
        ),
    ];

    for (label, trap_style) in cases {
        let mut b = TestBuilder::new(limits);
        let root = b.root();
        let stage = b.elem(
            root,
            "div",
            ComputedStyle {
                position: Position::Relative,
                width: Dimension::Px(200.0),
                height: Dimension::Px(200.0),
                ..block_style()
            },
        );
        let trap = b.elem(stage, "div", trap_style);
        let _trapped_child = b.elem(
            trap,
            "div",
            ComputedStyle {
                position: Position::Absolute,
                left: Dimension::Px(0.0),
                top: Dimension::Px(0.0),
                width: Dimension::Px(100.0),
                height: Dimension::Px(100.0),
                z_index: 999,
                background_color: ColorRgba::rgb(255, 0, 0),
                ..block_style()
            },
        );
        let sibling_top = b.elem(
            stage,
            "div",
            ComputedStyle {
                position: Position::Absolute,
                left: Dimension::Px(0.0),
                top: Dimension::Px(0.0),
                width: Dimension::Px(100.0),
                height: Dimension::Px(100.0),
                z_index: 2,
                background_color: ColorRgba::rgb(0, 0, 255),
                ..block_style()
            },
        );

        let (tree, list) = layout_with_state(
            &b.doc,
            &b.styles,
            &font,
            &HashMap::new(),
            400,
            300,
            ViewportScroll::default(),
            &LayoutInteractionState::default(),
            &limits,
        )
        .expect("layout succeeds");
        let hit = tree
            .hit_test(&b.doc, 25.0, 25.0)
            .expect("must hit overlapping sibling");
        assert_eq!(
            hit.node_id, sibling_top,
            "{label}: sibling z-index: 2 must beat child z-index: 999 inside stacking context"
        );

        let fill_colors: Vec<Color> = list
            .items
            .iter()
            .filter_map(|it| match it {
                DisplayItem::FillRect { color, .. } => Some(*color),
                _ => None,
            })
            .collect();
        let red_pos = fill_colors
            .iter()
            .position(|c| *c == Color::rgba(255, 0, 0, 255))
            .expect("red trapped child painted");
        let blue_pos = fill_colors
            .iter()
            .position(|c| *c == Color::rgba(0, 0, 255, 255))
            .expect("blue sibling painted");
        assert!(
            red_pos < blue_pos,
            "{label}: red (trapped z=999) must paint before blue (z=2)"
        );
    }
}

#[test]
fn positioned_auto_z_paints_above_later_normal_flow_and_lets_high_z_escape() {
    let _logs = ScopedThreadLogDir::new_temp("layout_layer6_paint_order");
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let mut b = TestBuilder::new(limits);
    let root = b.root();
    let stage = b.elem(
        root,
        "div",
        ComputedStyle {
            position: Position::Relative,
            width: Dimension::Px(200.0),
            height: Dimension::Px(200.0),
            ..block_style()
        },
    );
    let pos_box = b.elem(
        stage,
        "div",
        ComputedStyle {
            position: Position::Relative,
            width: Dimension::Px(100.0),
            height: Dimension::Px(100.0),
            background_color: ColorRgba::rgb(0, 200, 0),
            ..block_style()
        },
    );
    let escaped_child = b.elem(
        pos_box,
        "div",
        ComputedStyle {
            position: Position::Absolute,
            left: Dimension::Px(60.0),
            top: Dimension::Px(0.0),
            width: Dimension::Px(40.0),
            height: Dimension::Px(40.0),
            z_index: 999,
            background_color: ColorRgba::rgb(255, 0, 0),
            ..block_style()
        },
    );
    let _normal_flow = b.elem(
        stage,
        "div",
        ComputedStyle {
            margin: AutoEdges {
                top: Dimension::Px(-80.0),
                ..AutoEdges::default()
            },
            width: Dimension::Px(100.0),
            height: Dimension::Px(80.0),
            background_color: ColorRgba::rgb(100, 100, 100),
            ..block_style()
        },
    );
    let _sibling_z2 = b.elem(
        stage,
        "div",
        ComputedStyle {
            position: Position::Absolute,
            left: Dimension::Px(60.0),
            top: Dimension::Px(0.0),
            width: Dimension::Px(40.0),
            height: Dimension::Px(40.0),
            z_index: 2,
            background_color: ColorRgba::rgb(0, 0, 255),
            ..block_style()
        },
    );

    let (tree, _list) = layout_with_state(
        &b.doc,
        &b.styles,
        &font,
        &HashMap::new(),
        400,
        300,
        ViewportScroll::default(),
        &LayoutInteractionState::default(),
        &limits,
    )
    .expect("layout succeeds");

    // Positioned box (layer 6) wins over later overlapping normal-flow block (layer 3).
    let hit_layer6 = tree
        .hit_test(&b.doc, 20.0, 50.0)
        .expect("hits positioned box over normal flow");
    assert_eq!(hit_layer6.node_id, pos_box);

    // High z-index child inside non-stacking positioned box still escapes above sibling z=2.
    let hit_escape = tree
        .hit_test(&b.doc, 75.0, 20.0)
        .expect("hits escaped high z child");
    assert_eq!(hit_escape.node_id, escaped_child);
}

#[test]
fn color_glyphs_are_painted_as_images_in_their_own_colors() {
    let limits = ResourceLimits::default();
    let default_font = Font::builtin_test_font();
    let mut registry = FontRegistry::new(default_font);
    let emoji = Font::from_ttf_bytes(&lumen_font::test_fonts::layered_emoji_font_bytes(), &limits)
        .expect("color test font loads");
    registry.register_font("Emoji", emoji);

    let mut b = TestBuilder::new(limits);
    let body = b.elem(b.doc.root(), "body", block_style());
    let style = |color| ComputedStyle {
        font_family: Some("Emoji".to_owned()),
        font_size: 10.0,
        color,
        ..block_style()
    };
    // Text nodes take the font family of their paragraph.
    for (text, color) in [
        ("AA", ColorRgba::rgba(0, 0, 255, 255)),
        ("A", ColorRgba::rgba(0, 0, 255, 0)),
    ] {
        let p = b.elem(body, "p", style(color));
        let node = b.text(p, text);
        b.styles[node.0 as usize].font_family = Some("Emoji".to_owned());
    }

    let (_tree, dl) = layout_with_state_and_fonts(
        &b.doc,
        &b.styles,
        &registry,
        &HashMap::new(),
        400,
        300,
        ViewportScroll::default(),
        &LayoutInteractionState::default(),
        &limits,
    )
    .expect("layout with a color font succeeds");

    assert!(
        !dl.glyphs.iter().any(|g| g.codepoint == 'A'),
        "color glyphs are not drawn as plain coverage"
    );
    let images: Vec<_> = dl
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::DrawImage {
                rect,
                width,
                height,
                rgba_pixels,
            } => Some((*rect, *width, *height, rgba_pixels.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(images.len(), 2, "transparent text draws no color glyph");
    let (first, width, height, pixels) = &images[0];
    assert_eq!((*width, *height), (8, 8));
    assert_eq!((first.width, first.height), (8.0, 8.0));
    assert_eq!(
        &pixels[..4],
        &[255, 0, 0, 255],
        "palette color at the corner"
    );
    let center = ((4 * 8 + 4) * 4) as usize;
    assert_eq!(
        &pixels[center..center + 4],
        &[0, 0, 255, 255],
        "text color inside"
    );
    assert!(
        images[1].0.x > first.x,
        "the second glyph follows the first"
    );
    assert_eq!(
        images[0].3.id(),
        images[1].3.id(),
        "one frame shares the pixels of a repeated color glyph"
    );
}
