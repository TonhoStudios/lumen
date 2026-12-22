use super::test_dom::MockDom;
use super::*;
use lumen_error::ScopedThreadLogDir;

#[test]
fn parses_basic_compound_and_combinator_selectors() {
    let star = parse_selector("*").expect("universal");
    assert_eq!(star.specificity(), Specificity::new(0, 0, 0));

    let tag = parse_selector("DIV").expect("tag");
    assert_eq!(tag.specificity(), Specificity::new(0, 0, 1));
    assert_eq!(tag.parts[0].compound.tag.as_deref(), Some("div"));

    let compound = parse_selector("div.card.primary#hero").expect("compound");
    assert_eq!(compound.specificity(), Specificity::new(1, 2, 1));

    let desc = parse_selector("ul li").expect("descendant");
    assert_eq!(desc.parts.len(), 2);
    assert_eq!(desc.parts[1].combinator, Some(Combinator::Descendant));
    assert_eq!(desc.specificity(), Specificity::new(0, 0, 2));

    let child = parse_selector("div>p.lead").expect("child");
    assert_eq!(child.parts.len(), 2);
    assert_eq!(child.parts[1].combinator, Some(Combinator::Child));
    assert_eq!(child.specificity(), Specificity::new(0, 1, 2));
}

#[test]
fn link_pseudo_classes_match_hyperlinks_and_visited_never_matches() {
    let mut dom = MockDom::new();
    let html = dom.add_element(0, "html", None, &[], None);
    let body = dom.add_element(html, "body", None, &[], None);
    let link = dom.add_element_with_attrs(body, "a", None, &[], &[("href", "/x")], None);
    let anchor = dom.add_element(body, "a", None, &[], None);
    let area = dom.add_element_with_attrs(body, "AREA", None, &[], &[("href", "")], None);
    let div = dom.add_element_with_attrs(body, "div", None, &[], &[("href", "/x")], None);

    let link_sel = parse_selector("a:link").expect(":link parses");
    assert_eq!(link_sel.specificity(), Specificity::new(0, 1, 1));
    assert!(link_sel.matches_view(&dom, link));
    assert!(!link_sel.matches_view(&dom, anchor));
    let any = parse_selector(":any-link").expect(":any-link parses");
    assert!(any.matches_view(&dom, area));
    assert!(!any.matches_view(&dom, div));
    assert!(!parse_selector("a:visited")
        .expect(":visited parses")
        .matches_view(&dom, link));
}

#[test]
fn rejects_invalid_selectors_without_panicking() {
    assert!(parse_selector("").is_none());
    assert!(parse_selector("> div").is_none());
    assert!(parse_selector("div >").is_none());
    assert!(parse_selector("div > > p").is_none());
    assert!(parse_selector("div.").is_none());
    assert!(parse_selector("div#").is_none());
    assert!(parse_selector("div*").is_none());
    assert!(parse_selector("div[attr").is_none());
}

#[test]
fn matches_selectors_and_nested_backtracking_combinators() {
    let mut dom = MockDom::new();
    let html = dom.add_element(0, "html", None, &[], None);
    let body = dom.add_element(html, "body", None, &[], None);
    let a = dom.add_element(body, "div", None, &["a"], None);
    let b_outer = dom.add_element(a, "div", None, &["b"], None);
    let b_inner = dom.add_element(b_outer, "div", Some("hero"), &["b", "card"], None);
    let p = dom.add_element(b_inner, "p", None, &["intro"], None);
    let text = dom.add_text(p);

    assert!(parse_selector(":root").unwrap().matches_view(&dom, html));
    assert!(!parse_selector(":root").unwrap().matches_view(&dom, body));
    assert!(parse_selector("div.card#hero")
        .unwrap()
        .matches_view(&dom, b_inner));
    assert!(parse_selector("body p.intro")
        .unwrap()
        .matches_view(&dom, p));
    assert!(!parse_selector("body > p.intro")
        .unwrap()
        .matches_view(&dom, p));
    assert!(parse_selector(".b > p.intro")
        .unwrap()
        .matches_view(&dom, p));
    // Backtracking check: inner `.b` parent is `.b` (not `.a`), outer `.b` parent IS `.a`.
    assert!(parse_selector(".a > .b p").unwrap().matches_view(&dom, p));
    // Hover does not match without active hover state; unsupported pseudo-classes never match.
    assert!(!parse_selector("p:hover").unwrap().matches_view(&dom, p));
    assert!(!parse_selector("p:nth-child(2)")
        .unwrap()
        .matches_view(&dom, p));
    assert!(!parse_selector("p::before").unwrap().matches_view(&dom, p));
    // Text nodes must never match element selectors.
    assert!(!parse_selector("*").unwrap().matches_view(&dom, text));
}

#[test]
fn failed_steps_skip_only_the_elements_that_cannot_match() {
    let mut dom = MockDom::new();
    let html = dom.add_element(0, "html", None, &[], None);
    let body = dom.add_element(html, "body", None, &[], None);
    // <div.a><div.b><div.x><div.b><p.c>, then <div.s> <div.t><span.u> as siblings.
    let a = dom.add_element(body, "div", None, &["a"], None);
    let b_outer = dom.add_element(a, "div", None, &["b"], None);
    let x = dom.add_element(b_outer, "div", None, &["x"], None);
    let b_inner = dom.add_element(x, "div", None, &["b"], None);
    let c = dom.add_element(b_inner, "p", None, &["c"], None);
    let s = dom.add_element(body, "div", None, &["s"], None);
    let _between = dom.add_element(body, "div", None, &["m"], None);
    let t = dom.add_element(body, "div", None, &["t"], None);
    let u = dom.add_element(t, "span", None, &["u"], None);
    let matches = |sel: &str, id: usize| parse_selector(sel).unwrap().matches_view(&dom, id);

    // The nearest `.b` has no `.a` parent; a farther one does.
    assert!(matches(".a > .b .c", c));
    assert!(matches(".a > .b > .x .c", c));
    assert!(!matches(".a > .x .c", c));
    assert!(matches("body > .a .x > .b > .c", c));
    assert!(!matches("body > .b .c", c));
    // Siblings, then ancestors of siblings.
    assert!(matches(".s ~ .t .u", u));
    assert!(matches(".a ~ .s ~ .t > .u", u));
    assert!(!matches(".s + .t .u", u));
    assert!(matches("body > .s ~ .t .u", u));
    assert!(!matches(".t ~ .s .u", u));
    assert!(!matches(".a .b ~ .t .u", u));
    assert!(matches(".s", s));
}

#[test]
fn descendant_chains_on_deep_trees_match_in_bounded_time() {
    // Every element of a deep chain has the classes of the selector but the last test fails:
    // matching that retried every ancestor would take time exponential in the parts.
    let mut dom = MockDom::new();
    let mut parent = dom.add_element(0, "html", None, &[], None);
    for _ in 0..400 {
        parent = dom.add_element(parent, "div", None, &["a"], None);
    }
    let selector = parse_selector(".z .a .a .a .a .a .a .a .a .a .a .a").unwrap();
    let started = std::time::Instant::now();
    assert!(!selector.matches_view(&dom, parent));
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    assert!(parse_selector("html .a .a .a .a .a .a .a .a .a .a .a")
        .unwrap()
        .matches_view(&dom, parent));
}

#[test]
fn parses_and_matches_sibling_combinators_ignoring_text_and_comments() {
    let mut dom = MockDom::new();
    let html = dom.add_element(0, "html", None, &[], None);
    let body = dom.add_element(html, "body", None, &[], None);
    let h1 = dom.add_element(body, "h1", None, &[], None);
    let _ws = dom.add_text_str(body, "  ");
    let _comment = dom.add_comment(body);
    let p1 = dom.add_element(body, "p", Some("first"), &["lead"], None);
    let span = dom.add_element(body, "span", None, &[], None);
    let p2 = dom.add_element(body, "p", Some("second"), &[], None);

    let adj = parse_selector("h1 + p").expect("adjacent sibling");
    assert_eq!(adj.parts[1].combinator, Some(Combinator::NextSibling));
    assert_eq!(adj.specificity(), Specificity::new(0, 0, 2));
    assert!(adj.matches_view(&dom, p1));
    assert!(!adj.matches_view(&dom, span));
    assert!(!adj.matches_view(&dom, p2));
    assert!(!adj.matches_view(&dom, h1));

    let sub = parse_selector("h1~p").expect("subsequent sibling");
    assert_eq!(sub.parts[1].combinator, Some(Combinator::SubsequentSibling));
    assert_eq!(sub.specificity(), Specificity::new(0, 0, 2));
    assert!(sub.matches_view(&dom, p1));
    assert!(sub.matches_view(&dom, p2));
    assert!(!sub.matches_view(&dom, span));

    // Reject malformed sibling combinators without panicking.
    assert!(parse_selector("+ p").is_none());
    assert!(parse_selector("~ p").is_none());
    assert!(parse_selector("h1 +").is_none());
    assert!(parse_selector("h1 ~").is_none());
    assert!(parse_selector("h1 + + p").is_none());
    assert!(parse_selector("h1 > ~ p").is_none());
}

#[test]
fn parses_and_matches_all_attribute_selectors_and_structural_pseudo_classes() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let root = doc.root();
    let html = doc.create_element("html", &[]).unwrap();
    let body = doc.create_element("body", &[]).unwrap();
    let container = doc.create_element("div", &[("id", "box")]).unwrap();
    let comment_only = doc
        .create_element("div", &[("class", "empty-box")])
        .unwrap();
    let cmt = doc.create_comment("ignored by :empty").unwrap();
    let empty_text = doc.create_text("").unwrap();
    let first_link = doc
        .create_element(
            "a",
            &[
                ("href", "https://example.com/docs/guide.pdf"),
                ("class", "btn primary"),
                ("data-role", "nav"),
                ("data-empty", ""),
                ("title", "hello \"world\""),
            ],
        )
        .unwrap();
    let between_text = doc.create_text(" spacer ").unwrap();
    let only_wrap = doc.create_element("section", &[]).unwrap();
    let only_btn = doc
        .create_element("button", &[("type", "submit"), ("disabled", "")])
        .unwrap();

    doc.append_child(root, html).unwrap();
    doc.append_child(html, body).unwrap();
    doc.append_child(body, container).unwrap();
    doc.append_child(container, comment_only).unwrap();
    doc.append_child(comment_only, cmt).unwrap();
    doc.append_child(comment_only, empty_text).unwrap();
    doc.append_child(container, first_link).unwrap();
    doc.append_child(container, between_text).unwrap();
    doc.append_child(container, only_wrap).unwrap();
    doc.append_child(only_wrap, only_btn).unwrap();

    // Attribute selectors and specificity.
    let s_presence = parse_selector("button[disabled]").unwrap();
    assert_eq!(s_presence.specificity(), Specificity::new(0, 1, 1));
    assert!(s_presence.matches(&doc, only_btn));
    assert!(!s_presence.matches(&doc, first_link));

    assert!(parse_selector("button[type=submit]")
        .unwrap()
        .matches(&doc, only_btn));
    assert!(parse_selector("a[DATA-ROLE='nav']")
        .unwrap()
        .matches(&doc, first_link));
    assert!(parse_selector("a[data-empty=\"\"]")
        .unwrap()
        .matches(&doc, first_link));
    assert!(parse_selector("a[title=\"hello \\\"world\\\"\"]")
        .unwrap()
        .matches(&doc, first_link));
    assert!(parse_selector("a[class~=btn]")
        .unwrap()
        .matches(&doc, first_link));
    assert!(!parse_selector("a[class~=bt]")
        .unwrap()
        .matches(&doc, first_link));
    assert!(!parse_selector("a[class~=\"\"]")
        .unwrap()
        .matches(&doc, first_link));
    assert!(!parse_selector("a[class~=\"btn primary\"]")
        .unwrap()
        .matches(&doc, first_link));
    assert!(parse_selector("a[href^=\"https://\"]")
        .unwrap()
        .matches(&doc, first_link));
    assert!(!parse_selector("a[href^=\"\"]")
        .unwrap()
        .matches(&doc, first_link));
    assert!(parse_selector("a[href$=\".pdf\"]")
        .unwrap()
        .matches(&doc, first_link));
    assert!(!parse_selector("a[href$=\"\"]")
        .unwrap()
        .matches(&doc, first_link));
    assert!(parse_selector("a[href*=example]")
        .unwrap()
        .matches(&doc, first_link));
    assert!(!parse_selector("a[href*=\"\"]")
        .unwrap()
        .matches(&doc, first_link));

    // `[attr|=val]` matches the value alone or followed by a dash.
    let dash_sel = parse_selector("a[href|=https]").expect("dash-match parses");
    assert_eq!(
        dash_sel.parts[0].compound.attributes[0].op,
        AttributeMatchOp::DashMatch
    );
    assert!(!dash_sel.matches(&doc, first_link));

    // Invalid attribute selectors.
    assert!(parse_selector("a[]").is_none());
    assert!(parse_selector("a[href=]").is_none());
    assert!(parse_selector("a[href=\"unclosed]").is_none());

    // Structural pseudo-classes & specificity.
    let first_sel = parse_selector("div:FIRST-CHILD").unwrap();
    assert_eq!(first_sel.specificity(), Specificity::new(0, 1, 1));
    assert!(first_sel.matches(&doc, comment_only));
    assert!(!parse_selector("html:first-child")
        .unwrap()
        .matches(&doc, html));

    assert!(parse_selector("section:Last-Child")
        .unwrap()
        .matches(&doc, only_wrap));
    assert!(!parse_selector("a:last-child")
        .unwrap()
        .matches(&doc, first_link));

    assert!(parse_selector("button:only-child")
        .unwrap()
        .matches(&doc, only_btn));
    assert!(!parse_selector("a:only-child")
        .unwrap()
        .matches(&doc, first_link));

    assert!(parse_selector("div:empty")
        .unwrap()
        .matches(&doc, comment_only));
    assert!(!parse_selector("div:empty")
        .unwrap()
        .matches(&doc, container));
    assert!(!parse_selector("section:empty")
        .unwrap()
        .matches(&doc, only_wrap));
}

#[test]
fn matches_interactive_pseudo_classes_with_interaction_state() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let root = doc.root();
    let html = doc.create_element("html", &[]).unwrap();
    let body = doc.create_element("body", &[]).unwrap();
    let card = doc.create_element("div", &[("class", "card")]).unwrap();
    let label = doc.create_element("span", &[]).unwrap();
    let label_text = doc.create_text("Click").unwrap();
    let cb_attr = doc
        .create_element("input", &[("type", "checkbox"), ("checked", "")])
        .unwrap();
    let cb_plain = doc
        .create_element("input", &[("type", "checkbox")])
        .unwrap();
    let disabled_btn = doc
        .create_element("button", &[("disabled", "disabled")])
        .unwrap();

    doc.append_child(root, html).unwrap();
    doc.append_child(html, body).unwrap();
    doc.append_child(body, card).unwrap();
    doc.append_child(card, label).unwrap();
    doc.append_child(label, label_text).unwrap();
    doc.append_child(body, cb_attr).unwrap();
    doc.append_child(body, cb_plain).unwrap();
    doc.append_child(body, disabled_btn).unwrap();

    let state = InteractionState {
        focused_node: Some(cb_plain),
        hovered_node: Some(label_text),
        active_node: Some(label_text),
        active_checked: vec![cb_plain],
        active_unchecked: vec![cb_attr],
        ..Default::default()
    };

    let focus_sel = parse_selector("input:FOCUS").unwrap();
    assert_eq!(focus_sel.specificity(), Specificity::new(0, 1, 1));
    assert!(focus_sel.matches_with_state(&doc, cb_plain, &state));
    assert!(!focus_sel.matches_with_state(&doc, cb_attr, &state));
    assert!(!focus_sel.matches(&doc, cb_plain));

    // Hover propagates from hovered text node to parent `span` and ancestor `.card`.
    let hover_span = parse_selector("span:hover").unwrap();
    let hover_card = parse_selector(".card:Hover").unwrap();
    let hover_btn = parse_selector("button:hover").unwrap();
    assert!(hover_span.matches_with_state(&doc, label, &state));
    assert!(hover_card.matches_with_state(&doc, card, &state));
    assert!(!hover_btn.matches_with_state(&doc, disabled_btn, &state));

    // `:checked` respects active_checked, active_unchecked, and HTML `checked` attribute.
    let checked_sel = parse_selector("input[type=\"checkbox\"]:checked").unwrap();
    assert_eq!(checked_sel.specificity(), Specificity::new(0, 2, 1));
    assert!(state.is_checked(&doc, cb_plain));
    assert!(!state.is_checked(&doc, cb_attr));
    assert!(!state.is_checked(&doc, label_text));
    assert!(checked_sel.matches_with_state(&doc, cb_plain, &state));
    assert!(!checked_sel.matches_with_state(&doc, cb_attr, &state));
    // With default state, `cb_attr` IS checked from HTML attribute and `cb_plain` is NOT.
    assert!(checked_sel.matches(&doc, cb_attr));
    assert!(!checked_sel.matches(&doc, cb_plain));

    // `:disabled` matches HTML `disabled` attribute.
    let disabled_sel = parse_selector("button:disabled").unwrap();
    assert!(disabled_sel.matches_with_state(&doc, disabled_btn, &state));
    assert!(!disabled_sel.matches_with_state(&doc, card, &state));

    // `:active` propagates from active text node to ancestor `.card`.
    let active_card = parse_selector(".card:active").unwrap();
    assert!(active_card.matches_with_state(&doc, card, &state));
    assert!(!active_card.matches_with_state(&doc, disabled_btn, &state));

    // `::before` / `::after` parse as pseudo-elements and do not match normal element cascade.
    let before_sel = parse_selector(".card::before").unwrap();
    assert_eq!(before_sel.pseudo_element, Some(PseudoElement::Before));
    assert_eq!(before_sel.specificity(), Specificity::new(0, 1, 1));
    assert!(!before_sel.matches_with_state(&doc, card, &state));
    assert!(before_sel.matches_element_ignoring_pseudo_view(&doc, card, &state));

    let after_sel = parse_selector("span:after").unwrap();
    assert_eq!(after_sel.pseudo_element, Some(PseudoElement::After));
    assert!(!after_sel.matches_with_state(&doc, label, &state));
    assert!(after_sel.matches_element_ignoring_pseudo_view(&doc, label, &state));
}

#[test]
fn enforces_max_selectors_per_rule_limit() {
    let _log_scope = ScopedThreadLogDir::new_temp("css_sel_limit");
    let limits = ResourceLimits {
        max_selectors_per_rule: 2,
        ..ResourceLimits::strict_for_tests()
    };
    assert!(parse_selector_list("a, b", &limits).is_ok());
    let err = parse_selector_list("a, b, c", &limits).expect_err("must reject 3rd selector");
    assert_eq!(err.tier, ErrorTier::Medium);
    assert_eq!(err.subsystem, Subsystem::Css);
    assert_eq!(err.code, "SELECTORS_PER_RULE");
}

#[test]
fn parses_and_matches_nth_child_variants() {
    let mut dom = MockDom::new();
    let html = dom.add_element(0, "html", None, &[], None);
    let list = dom.add_element(html, "ul", None, &[], None);
    let _comment = dom.add_comment(list);
    let _text = dom.add_text_str(list, "ignored");
    let li1 = dom.add_element(list, "li", None, &[], None);
    let _text2 = dom.add_text_str(list, "also ignored");
    let li2 = dom.add_element(list, "li", None, &[], None);
    let li3 = dom.add_element(list, "li", None, &[], None);
    let li4 = dom.add_element(list, "li", None, &[], None);
    let li5 = dom.add_element(list, "li", None, &[], None);

    let odd = parse_selector("li:nth-child(odd)").expect("odd");
    assert_eq!(odd.specificity(), Specificity::new(0, 1, 1));
    assert!(odd.matches_view(&dom, li1));
    assert!(!odd.matches_view(&dom, li2));
    assert!(odd.matches_view(&dom, li3));
    assert!(!odd.matches_view(&dom, li4));
    assert!(odd.matches_view(&dom, li5));

    let even = parse_selector("li:nth-child(even)").expect("even");
    assert!(!even.matches_view(&dom, li1));
    assert!(even.matches_view(&dom, li2));
    assert!(!even.matches_view(&dom, li3));
    assert!(even.matches_view(&dom, li4));

    let two_n_plus_1 = parse_selector("li:nth-child( 2n + 1 )").expect("2n+1");
    assert!(two_n_plus_1.matches_view(&dom, li1));
    assert!(!two_n_plus_1.matches_view(&dom, li2));
    assert!(two_n_plus_1.matches_view(&dom, li3));

    let neg_n_plus_2 = parse_selector("li:nth-child(-n+2)").expect("-n+2");
    assert!(neg_n_plus_2.matches_view(&dom, li1));
    assert!(neg_n_plus_2.matches_view(&dom, li2));
    assert!(!neg_n_plus_2.matches_view(&dom, li3));

    let exact_3 = parse_selector("li:nth-child(3)").expect("3");
    assert!(!exact_3.matches_view(&dom, li2));
    assert!(exact_3.matches_view(&dom, li3));
    assert!(!exact_3.matches_view(&dom, li4));

    let plus_n = parse_selector("li:nth-child(+n)").expect("+n");
    assert!(plus_n.matches_view(&dom, li1));
    assert!(plus_n.matches_view(&dom, li5));

    let neg_n = parse_selector("li:nth-child(-n)").expect("-n");
    assert!(!neg_n.matches_view(&dom, li1));

    let three_n_minus_1 = parse_selector("li:nth-child(3n - 1)").expect("3n-1");
    assert!(!three_n_minus_1.matches_view(&dom, li1));
    assert!(three_n_minus_1.matches_view(&dom, li2));
    assert!(three_n_minus_1.matches_view(&dom, li5));

    let zero_n_plus_4 = parse_selector("li:nth-child(0n+4)").expect("0n+4");
    assert!(zero_n_plus_4.matches_view(&dom, li4));
    assert!(!zero_n_plus_4.matches_view(&dom, li3));

    // Root element without element parent and text nodes never match :nth-child.
    assert!(!parse_selector("html:nth-child(1)")
        .unwrap()
        .matches_view(&dom, html));
    assert!(!parse_selector("*:nth-child(1)")
        .unwrap()
        .matches_view(&dom, _text));

    // Invalid An+B expressions are rejected cleanly.
    assert!(parse_selector("li:nth-child()").is_none());
    assert!(parse_selector("li:nth-child(2 n)").is_none());
    assert!(parse_selector("li:nth-child(2n 1)").is_none());
    assert!(parse_selector("li:nth-child(2n+-1)").is_none());
    assert!(parse_selector("li:nth-child(foo)").is_none());
}

#[test]
fn parses_and_matches_not_is_with_level4_specificity_and_nesting_limit() {
    let _log_scope = ScopedThreadLogDir::new_temp("css_not_is_limit");
    let mut dom = MockDom::new();
    let html = dom.add_element(0, "html", None, &[], None);
    let body = dom.add_element(html, "body", None, &[], None);
    let ul = dom.add_element(body, "ul", None, &[], None);
    let item_active = dom.add_element(ul, "li", Some("lead"), &["item", "active"], None);
    let item_muted = dom.add_element(ul, "li", None, &["item", "muted"], None);
    let heading = dom.add_element(body, "h2", None, &["title"], None);
    let link = dom.add_element_with_attrs(
        body,
        "a",
        None,
        &[],
        &[("title", "a,b"), ("href", "/x")],
        None,
    );

    // `:not(...)` matching and Level 4 specificity (takes max of inner, not +1 pseudo-class).
    let not_muted = parse_selector("li:not(.muted)").expect(":not(.muted)");
    assert_eq!(not_muted.specificity(), Specificity::new(0, 1, 1));
    assert!(not_muted.matches_view(&dom, item_active));
    assert!(!not_muted.matches_view(&dom, item_muted));

    let not_multi = parse_selector("li:not(#lead, .muted.extra, span)").expect(":not multi");
    assert_eq!(not_multi.specificity(), Specificity::new(1, 0, 1));
    assert!(!not_multi.matches_view(&dom, item_active));
    assert!(not_multi.matches_view(&dom, item_muted));

    // Quoted comma inside attribute selector inside `:not(...)`.
    let not_attr_comma = parse_selector("a:not([title=\"a,b\"])").expect(":not with quoted comma");
    assert!(!not_attr_comma.matches_view(&dom, link));

    // `:is(...)` matching and Level 4 specificity.
    let is_heading = parse_selector(":is(h1, h2.title, #lead)").expect(":is specificity");
    assert_eq!(is_heading.specificity(), Specificity::new(1, 0, 0));
    assert!(is_heading.matches_view(&dom, heading));
    assert!(is_heading.matches_view(&dom, item_active));
    assert!(!is_heading.matches_view(&dom, item_muted));

    let is_complex = parse_selector("li:is(ul > li.active, p)").expect(":is complex");
    assert_eq!(is_complex.specificity(), Specificity::new(0, 1, 3));
    assert!(is_complex.matches_view(&dom, item_active));
    assert!(!is_complex.matches_view(&dom, item_muted));

    // Empty `:is` specificity is (0, 0, 0) and matches nothing.
    let empty_is = parse_selector(":is(???)").expect("forgiving empty :is");
    assert_eq!(empty_is.specificity(), Specificity::ZERO);
    assert!(!empty_is.matches_view(&dom, heading));

    // Invalid `:not()` / `:not(a, )` / `:not(::before)` return None.
    assert!(parse_selector(":not()").is_none());
    assert!(parse_selector(":is()").is_none());
    assert!(parse_selector(":not(div, )").is_none());
    assert!(parse_selector(":not(::before)").is_none());

    // Interactive state inside `:not(...)` / `:is(...)`.
    let focus_state = InteractionState {
        focused_node: Some(NodeId(item_active as u32)),
        ..InteractionState::default()
    };
    let not_focus = parse_selector("li:not(:focus)").expect(":not(:focus)");
    assert!(!not_focus.matches_view_with_state(&dom, item_active, &focus_state));
    assert!(not_focus.matches_view_with_state(&dom, item_muted, &focus_state));

    // Enforce `max_selector_nesting_depth`.
    let limits = ResourceLimits {
        max_selector_nesting_depth: 2,
        ..ResourceLimits::strict_for_tests()
    };
    assert!(parse_selector_list("div:not(:is(.a, .b))", &limits).is_ok());
    assert!(parse_selector_list("div:not(.a):is(.b)", &limits).is_ok());
    let err = parse_selector_list("div:not(:is(:not(.a)))", &limits)
        .expect_err("depth 3 must exceed max_selector_nesting_depth=2");
    assert_eq!(err.tier, ErrorTier::Medium);
    assert_eq!(err.subsystem, Subsystem::Css);
    assert_eq!(err.code, "SELECTOR_NESTING_DEPTH");

    // `:not(...)` with an unknown pseudo-class must be rejected, never inverted into a match,
    // and one invalid selector drops the whole rule.
    assert!(parse_selector("div:not(:no-such-state)").is_none());
    assert!(parse_selector_list("div:not(:no-such-state), h2", &limits)
        .unwrap()
        .is_empty());
}

/// `<ul><li class="a md:flex"/><li/><p lang="pt-BR" data-Kind="Big"><b/></p><li/></ul>`
fn small_list() -> (MockDom, [usize; 6]) {
    let mut dom = MockDom::new();
    let html = dom.add_element(0, "html", None, &[], None);
    let ul = dom.add_element(html, "ul", None, &[], None);
    let first = dom.add_element(ul, "li", None, &["a", "md:flex"], None);
    let second = dom.add_element(ul, "li", None, &[], None);
    let attrs = [("lang", "pt-BR"), ("data-kind", "Big")];
    let p = dom.add_element_with_attrs(ul, "p", None, &[], &attrs, None);
    let b = dom.add_element(p, "b", None, &[], None);
    let last = dom.add_element(ul, "li", None, &["w-1/2", "1st"], None);
    (dom, [ul, first, second, p, b, last])
}

#[test]
fn structural_pseudo_classes_count_types_from_either_end_and_filtered_siblings() {
    let (dom, [ul, first, second, p, b, last]) = small_list();
    let picked = |selector: &str| -> Vec<usize> {
        let selector = parse_selector(selector).unwrap_or_else(|| panic!("{selector}"));
        [ul, first, second, p, b, last]
            .into_iter()
            .filter(|&id| selector.matches_view(&dom, id))
            .collect()
    };
    assert_eq!(picked("li:first-of-type"), [first]);
    assert_eq!(picked("li:last-of-type"), [last]);
    assert_eq!(picked("li:nth-of-type(2n+1)"), [first, last]);
    assert_eq!(picked("li:nth-last-of-type(2)"), [second]);
    assert_eq!(picked("ul > :nth-last-child(-n+2)"), [p, last]);
    assert_eq!(picked("ul > :only-of-type"), [p]);
    assert_eq!(picked(":nth-child(2 of li:not(.a))"), [last]);
    assert!(parse_selector(":nth-of-type(2 of li)").is_none());
}

#[test]
fn has_looks_below_and_after_the_element_it_is_on() {
    let (dom, [ul, first, second, p, b, last]) = small_list();
    let matches = |selector: &str, id| parse_selector(selector).unwrap().matches_view(&dom, id);
    assert!(matches("ul:has(b)", ul) && matches(":has(> b)", p));
    assert!(!matches("ul:has(> b)", ul));
    assert!(matches("li:has(+ p)", second) && !matches("li:has(+ p)", first));
    assert!(matches("li:has(~ p b)", first) && !matches("li:has(~ p b)", last));
    assert!(!matches("ul:not(:has(b))", ul) && !matches(":has(*)", b));
    // The ancestors a relative selector names are below the element, never above it.
    assert!(!matches("p:has(ul b)", p) && matches("ul:has(p b)", ul));
    let has = parse_selector("ul:has(#x, b)").unwrap();
    assert_eq!(has.specificity(), Specificity::new(1, 0, 1));
}

#[test]
fn where_adds_no_specificity_and_forgives_what_it_does_not_know() {
    let (dom, [_, first, ..]) = small_list();
    let selector = parse_selector(":where(li.a, :no-such-state)").unwrap();
    assert!(selector.matches_view(&dom, first));
    assert_eq!(selector.specificity(), Specificity::ZERO);
}

#[test]
fn escaped_names_and_attribute_flags_match_the_text_they_stand_for() {
    let (dom, [_, first, _, p, _, last]) = small_list();
    let matches = |selector: &str, id| parse_selector(selector).unwrap().matches_view(&dom, id);
    assert!(matches(r".md\:flex", first) && !matches(".md", first));
    assert!(matches(r".w-1\/2", last) && matches(r".\31 st", last) && matches(r".\000031st", last));
    assert!(matches("[data-kind=big i]", p) && !matches("[data-kind='big']", p));
    assert!(matches("[data-kind='Big' s]", p));
    assert!(matches("[lang|=PT]", p) && matches("*|p", p) && matches("svg|*", p));
    assert!(matches(":lang(pt)", p) && !matches(":lang(p)", p));
    assert!(parse_selector(".\\").is_none() && parse_selector(".a\\\n").is_none());
}

#[test]
fn states_of_form_controls_and_focus_inside_an_element() {
    let mut dom = MockDom::new();
    let html = dom.add_element(0, "html", None, &[], None);
    let set = dom.add_element_with_attrs(html, "fieldset", None, &[], &[("disabled", "")], None);
    let inside = dom.add_element(set, "input", None, &[], None);
    let attrs = [("required", ""), ("placeholder", "Name")];
    let field = dom.add_element_with_attrs(html, "input", None, &[], &attrs, None);
    let matches = |selector: &str, id| parse_selector(selector).unwrap().matches_view(&dom, id);
    assert!(matches(":disabled", inside) && !matches(":enabled", inside));
    assert!(matches(
        ":enabled:required:invalid:placeholder-shown:read-write",
        field
    ));
    assert!(!matches(":visited", field) && matches(":not(:fullscreen):defined", field));
    let focused = InteractionState {
        focused_node: Some(NodeId(field as u32)),
        ..InteractionState::default()
    };
    let within = parse_selector(":focus-within").unwrap();
    assert!(within.matches_view_with_state(&dom, html, &focused));
    assert!(!within.matches_view_with_state(&dom, set, &focused));
}

#[test]
fn part_states_belong_to_the_part() {
    let hover = parse_selector("x-tabs::part(tab):hover").expect("part state");
    let compound = &hover.parts[0].compound;
    assert!(!compound.unmatchable);
    assert_eq!(compound.tag.as_deref(), Some("x-tabs"));
    assert!(compound.pseudo_classes.is_empty(), "the host has no state");
    assert_eq!(
        compound
            .part_states
            .as_ref()
            .map(|s| s.pseudo_classes.len()),
        Some(1)
    );
    // Host tag, `::part()` and `:hover`.
    assert_eq!(hover.specificity(), Specificity::new(0, 1, 2));
    let structural = parse_selector("x-tabs::part(tab):first-child").expect("parsed");
    assert!(structural.parts[0].compound.unmatchable);
    assert_eq!(
        exported(" a , b: c ,bad name: d, e:", &["a", "b", "e"]),
        ["a", "c"]
    );
}

fn exported(map: &str, names: &[&str]) -> Vec<String> {
    let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
    super::matching::exported_names_for_tests(map, &names)
}
