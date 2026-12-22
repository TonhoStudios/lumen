//! Styles computed again for what changed since the last computation: the interaction state
//! (`:hover`, `:focus`, `:active`, `:checked`) and the document (attributes and children that
//! scripts changed, as [`DomChanges`] records them).
//!
//! The elements whose own matching may have changed are computed again. Their children follow
//! when their style changed (they inherit from it) and, for document changes, their whole
//! subtree does (descendant selectors may test what changed). Everything else keeps its style.
//! The result is the one a full computation gives; the cases this cannot follow locally
//! (`:has()`, shadow tree sheets, new container sizes, a new root font size) compute every
//! element again.

use lumen_dom::{Document, DomChanges, NodeId};
use lumen_error::LumenError;
use lumen_limits::LimitKind;
use lumen_limits::{check_limit, ResourceLimits};

use crate::cascade::{
    build_top_down_order, compute_styles_with_state, inherit_text_style,
    selector_requires_full_cascade, ElementCascade,
};
use crate::selectors::{Combinator, DomView, InteractionState, PseudoClass, Selector};
use crate::types::{ComputedStyle, Stylesheet};
use crate::ua::default_ua_stylesheet;

/// Which elements a [`restyle`] computed again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestyleScope {
    /// None: every element kept its style.
    None,
    /// These elements, in document tree order from the top; the others kept their style.
    Nodes(Vec<NodeId>),
    /// Every element.
    All,
}

/// The styles a [`restyle`] gives and which elements it computed again.
#[derive(Debug, Clone)]
pub struct Restyle {
    pub styles: Vec<ComputedStyle>,
    pub scope: RestyleScope,
}

/// Computes the styles of `doc` again after the interaction state went from `prev_state` to
/// `new_state` and the document changed as `changes` records, starting from `prev_styles`,
/// the styles computed before with `prev_state` and the same `stylesheets`.
///
/// # Errors
///
/// The limit and cascade errors of a full computation.
pub fn restyle(
    doc: &Document,
    stylesheets: &[Stylesheet],
    prev_styles: Vec<ComputedStyle>,
    prev_state: &InteractionState,
    new_state: &InteractionState,
    changes: &DomChanges,
    limits: &ResourceLimits,
) -> Result<Restyle, LumenError> {
    let full = || -> Result<Restyle, LumenError> {
        Ok(Restyle {
            styles: compute_styles_with_state(doc, stylesheets, new_state, limits)?,
            scope: RestyleScope::All,
        })
    };
    let node_count = doc.node_count();
    let changed_nodes: &[NodeId] = match changes {
        DomChanges::None => &[],
        DomChanges::Nodes(nodes) => nodes,
        DomChanges::All => return full(),
    };
    let state_changed = prev_state != new_state;
    if prev_styles.len() > node_count {
        return full();
    }
    if !state_changed && changed_nodes.is_empty() && prev_styles.len() == node_count {
        return Ok(Restyle {
            styles: prev_styles,
            scope: RestyleScope::None,
        });
    }
    if let Err(v) = check_limit(LimitKind::DomNodes, node_count, limits.max_dom_nodes) {
        return Err(crate::cascade::limit_error(v));
    }
    let any_selector = |test: fn(&Selector) -> bool| {
        std::iter::once(default_ua_stylesheet())
            .chain(stylesheets.iter())
            .any(|sheet| {
                sheet
                    .rules
                    .iter()
                    .any(|rule| rule.selectors.iter().any(test))
            })
    };
    // Shadow trees change which sheets reach an element, new container sizes and viewports can
    // change any rule, and some selectors test elements far from the one that changed.
    if stylesheets.iter().any(|sheet| sheet.scope.is_some())
        || prev_state.containers != new_state.containers
        || prev_state.viewport != new_state.viewport
        || (state_changed && any_selector(selector_requires_full_cascade))
    {
        return full();
    }
    let mut has_reach = HasReach::default();
    if !changed_nodes.is_empty() {
        for sheet in std::iter::once(default_ua_stylesheet()).chain(stylesheets.iter()) {
            for selector in sheet.rules.iter().flat_map(|rule| &rule.selectors) {
                has_reach.add(selector, true, uses_sibling_combinator(selector));
            }
        }
        has_reach.anchors.sort_unstable();
        has_reach.anchors.dedup();
    }
    let sibling_rules = !changed_nodes.is_empty() && any_selector(selector_tests_siblings);

    let prev_len = prev_styles.len();
    let mut styles = prev_styles;
    styles.resize(node_count, ComputedStyle::default());
    // Elements whose own matching may have changed.
    let mut dirty = vec![false; node_count];
    let mut mark = |id: NodeId| {
        if let Some(flag) = dirty.get_mut(id.0 as usize) {
            *flag = true;
        }
    };
    for id in state_seeds(doc, prev_state, new_state) {
        mark(id);
    }
    // Ancestors whose own ancestors were already marked for `:has()`.
    let mut has_marked = vec![false; node_count];
    // Elements whose subtree was already marked for a `:has()` that tests them.
    let mut region_marked = vec![false; node_count];
    for &node in changed_nodes {
        // A changed text node changes its element (`:empty`); a changed element may change
        // what its descendants match and, with sibling selectors, what its siblings match.
        let element = if doc.is_element(node) {
            node
        } else {
            match DomView::parent(doc, node) {
                Some(parent) => parent,
                None => continue,
            }
        };
        let top = if sibling_rules {
            DomView::parent(doc, element).unwrap_or(element)
        } else {
            element
        };
        mark(top);
        for id in DomView::descendants(doc, top) {
            mark(id);
        }
        if has_reach.any {
            // `:has()` of an element tests its descendants and, with `+` or `~`, its
            // following siblings and theirs: what changed can change the elements above it
            // and the siblings before each of them.
            let mut anchors = Vec::new();
            let mut cursor = Some(element);
            while let Some(id) = cursor {
                anchors.push(id);
                if has_reach.siblings {
                    let mut sibling = DomView::prev_sibling_element(doc, id);
                    while let Some(before) = sibling {
                        anchors.push(before);
                        sibling = DomView::prev_sibling_element(doc, before);
                    }
                }
                cursor = DomView::parent(doc, id);
                if cursor.is_some_and(|parent| has_marked[parent.0 as usize]) {
                    break;
                }
                if let Some(parent) = cursor {
                    has_marked[parent.0 as usize] = true;
                }
            }
            for anchor in anchors {
                mark(anchor);
                // The elements a selector picks lie below its `:has()` element or after it.
                for found in has_reach
                    .anchors
                    .iter()
                    .filter(|a| a.may_match(doc, anchor))
                {
                    let top = if found.wide {
                        DomView::parent(doc, anchor).unwrap_or(anchor)
                    } else {
                        anchor
                    };
                    if !region_marked[top.0 as usize] {
                        region_marked[top.0 as usize] = true;
                        mark(top);
                        for id in DomView::descendants(doc, top) {
                            mark(id);
                        }
                    }
                }
            }
        }
    }

    let order = build_top_down_order(doc, node_count);
    let mut connected = vec![false; node_count];
    let mut changed = vec![false; node_count];
    let mut computed = Vec::new();
    let mut cascade = ElementCascade::new(stylesheets, limits);
    let html = order.iter().copied().find(|&id| {
        doc.tag_name(id)
            .is_some_and(|t| t.eq_ignore_ascii_case("html"))
    });
    cascade.root_font_size = html
        .and_then(|id| styles.get(id.0 as usize))
        .map_or(16.0, |s| s.font_size);

    for id in order {
        let idx = id.0 as usize;
        if idx >= node_count {
            continue;
        }
        connected[idx] = true;
        let parent = DomView::parent(doc, id)
            .map(|p| p.0 as usize)
            .filter(|&p| p < node_count);
        let parent_changed = parent.is_some_and(|p| changed[p]);
        let new_node = idx >= prev_len;
        if doc.is_text(id) {
            if let Some(p) = parent {
                if parent_changed || dirty[idx] || new_node {
                    inherit_text_style(&mut styles, idx, p);
                }
            }
            continue;
        }
        if !doc.is_element(id) || !(dirty[idx] || parent_changed || new_node) {
            continue;
        }
        let (style, _) = cascade.compute(
            doc,
            id,
            stylesheets,
            new_state,
            limits,
            parent.map(|p| (&styles[p], styles[p].line_height_spec)),
        )?;
        if style != styles[idx] || new_node {
            // `rem` lengths everywhere follow the root element's font size.
            if Some(id) == html && style.font_size != styles[idx].font_size {
                return full();
            }
            changed[idx] = true;
            styles[idx] = style;
        }
        computed.push(id);
    }
    // Elements out of the document have the initial style, as in a full computation.
    let initial = ComputedStyle::default();
    for (idx, style) in styles.iter_mut().enumerate() {
        if !connected[idx] && *style != initial {
            *style = initial.clone();
        }
    }
    Ok(Restyle {
        styles,
        scope: RestyleScope::Nodes(computed),
    })
}

/// The elements whose `:focus`, `:hover`, `:active` or `:checked` state differs between the two
/// states. Hovering and activating apply to an element and its ancestors, so only the part of
/// the old and new chains they do not share changed.
fn state_seeds(doc: &Document, prev: &InteractionState, new: &InteractionState) -> Vec<NodeId> {
    let mut seeds = Vec::new();
    if prev.focused_node != new.focused_node {
        seeds.extend(prev.focused_node);
        seeds.extend(new.focused_node);
    }
    let chain = |start: Option<NodeId>| -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut cursor = start;
        while let Some(id) = cursor {
            if out.len() > doc.node_count() {
                break;
            }
            out.push(id);
            cursor = DomView::parent(doc, id);
        }
        out
    };
    for (old, now) in [
        (prev.hovered_node, new.hovered_node),
        (prev.active_node, new.active_node),
    ] {
        if old != now {
            let (old, now) = (chain(old), chain(now));
            seeds.extend(old.iter().filter(|id| !now.contains(id)));
            seeds.extend(now.iter().filter(|id| !old.contains(id)));
        }
    }
    for (a, b) in [
        (&prev.active_checked, &new.active_checked),
        (&prev.active_unchecked, &new.active_unchecked),
    ] {
        seeds.extend(a.iter().filter(|id| !b.contains(id)));
        seeds.extend(b.iter().filter(|id| !a.contains(id)));
    }
    seeds
}

/// Where the `:has()` of a set of selectors look. `:has()` matches an element by its
/// descendants and following siblings, so a change can change whether the elements above it
/// (and the siblings before those) match. When the `:has()` tests the element a selector picks
/// (`.card:has(img)`), that element is computed again; otherwise (`.card:has(img) .title`) the
/// elements the selector picks lie below its `:has()` element or after it, and those are.
#[derive(Debug, Clone, Default)]
struct HasReach {
    /// Some selector uses `:has()`.
    any: bool,
    /// Some `:has()` tests following siblings (`:has(+ x)`, `:has(~ x)`).
    siblings: bool,
    /// The `:has()` that test an element other than the one their selector picks.
    anchors: Vec<HasAnchor>,
}

/// What an element must be for a `:has()` that does not test the element its selector picks
/// to test it: the tag, ids and classes of its compound (more elements than match it).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct HasAnchor {
    tag: Option<String>,
    ids: Vec<String>,
    classes: Vec<String>,
    /// The selector also picks elements after it (it uses `+` or `~`, or `:nth-child(… of S)`).
    wide: bool,
}

impl HasAnchor {
    fn may_match(&self, doc: &Document, id: NodeId) -> bool {
        self.tag.as_ref().is_none_or(|tag| {
            DomView::tag_name(doc, id).is_some_and(|name| name.eq_ignore_ascii_case(tag))
        }) && self
            .ids
            .iter()
            .all(|want| DomView::element_id(doc, id) == Some(want.as_str()))
            && self
                .classes
                .iter()
                .all(|class| DomView::has_class(doc, id, class))
    }
}

impl HasReach {
    /// Adds the `:has()` of `selector`, whose last compound tests the element picked by the
    /// rule when `subject`, and that picks elements after the ones it tests when `wide`.
    fn add(&mut self, selector: &Selector, subject: bool, wide: bool) {
        let last = selector.parts.len().saturating_sub(1);
        for (i, part) in selector.parts.iter().enumerate() {
            let subject = subject && i == last;
            for pseudo in &part.compound.pseudo_classes {
                match pseudo {
                    PseudoClass::Has(list) => {
                        self.any = true;
                        self.siblings |= list.iter().any(uses_sibling_combinator);
                        if !subject {
                            let compound = &part.compound;
                            self.anchors.push(HasAnchor {
                                tag: compound.tag.clone().filter(|tag| tag != "*"),
                                ids: compound.ids.clone(),
                                classes: compound.classes.clone(),
                                wide,
                            });
                        }
                        // A `:has()` inside the argument tests elements below this one or
                        // after it: the ones this `:has()` tests.
                    }
                    PseudoClass::Not(list) | PseudoClass::Is(list) | PseudoClass::Where(list) => {
                        for inner in list {
                            self.add(inner, subject, wide);
                        }
                    }
                    other => {
                        for inner in other.inner() {
                            self.add(inner, false, true);
                        }
                    }
                }
            }
        }
    }
}

/// Whether `selector`, or one inside it, uses `+` or `~`.
fn uses_sibling_combinator(selector: &Selector) -> bool {
    selector.parts.iter().any(|part| {
        matches!(
            part.combinator,
            Some(Combinator::NextSibling | Combinator::SubsequentSibling)
        ) || part
            .compound
            .pseudo_classes
            .iter()
            .any(|pseudo| pseudo.inner().iter().any(uses_sibling_combinator))
    })
}

/// Whether `selector` relates an element to its siblings (`+`, `~`, `:nth-child(… of S)`), so a
/// change to one element can change its siblings.
fn selector_tests_siblings(selector: &Selector) -> bool {
    selector.parts.iter().any(|part| {
        matches!(
            part.combinator,
            Some(Combinator::NextSibling | Combinator::SubsequentSibling)
        ) || part.compound.pseudo_classes.iter().any(|pseudo| {
            matches!(pseudo, PseudoClass::Nth(nth) if !nth.of.is_empty())
                || pseudo.inner().iter().any(selector_tests_siblings)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_stylesheet;
    use crate::selectors::InteractionState;

    const CSS: &str = "
        :root { --accent: #c00; --gap: 4px; line-height: 1.5 }
        body { font-size: 16px; color: var(--ink, #111) }
        .card { --ink: #222; padding: var(--gap); border-top: 1px solid var(--accent) }
        .card.open { --gap: 12px; font-size: 20px }
        .open .title { color: blue; line-height: 30px }
        .title { font-weight: 700 }
        li:nth-child(2n) { margin-left: 3px }
        li:first-child, li:last-child { margin-top: 1px }
        .card + .card { margin-top: 9px }
        [data-state=on] > span { text-decoration: underline }
        span:empty { width: 5px }
        a:hover { color: red }
        .menu:hover { background-color: #eee }
        input:focus { outline: 2px solid red }
        p { line-height: 2 }
        .small { font-size: 12px }
    ";

    fn sheet() -> Vec<Stylesheet> {
        vec![parse_stylesheet(CSS, &ResourceLimits::default()).unwrap()]
    }

    fn page() -> Document {
        let html = "<html><body>\
            <div class=card id=a><h2 class=title>A</h2><ul><li>1</li><li>2</li><li>3</li></ul></div>\
            <div class=card id=b><p class=small>text <span></span></p><a id=link href=#>x</a></div>\
            <div class=menu id=m><span>m</span><input id=i></div>\
            </body></html>";
        lumen_html::parse_html(html, &ResourceLimits::default())
            .unwrap()
            .document
    }

    /// Restyles after `change` and checks the result against a full computation.
    fn check_step(
        doc: &mut Document,
        sheets: &[Stylesheet],
        styles: &mut Vec<ComputedStyle>,
        state: &mut InteractionState,
        next_state: InteractionState,
        change: impl FnOnce(&mut Document),
    ) -> RestyleScope {
        let limits = ResourceLimits::default();
        change(doc);
        let changes = doc.take_style_changes();
        let result = restyle(
            doc,
            sheets,
            std::mem::take(styles),
            state,
            &next_state,
            &changes,
            &limits,
        )
        .unwrap();
        let expected = compute_styles_with_state(doc, sheets, &next_state, &limits).unwrap();
        assert_eq!(result.styles.len(), expected.len());
        for (idx, (got, want)) in result.styles.iter().zip(&expected).enumerate() {
            assert_eq!(got, want, "node {idx} after {changes:?}");
        }
        *styles = result.styles;
        *state = next_state;
        result.scope
    }

    #[test]
    fn restyling_document_changes_matches_a_full_computation() {
        let limits = ResourceLimits::default();
        let sheets = sheet();
        let mut doc = page();
        let mut state = InteractionState::default();
        let mut styles = compute_styles_with_state(&doc, &sheets, &state, &limits).unwrap();
        doc.take_style_changes();
        let id = |doc: &Document, name: &str| doc.get_element_by_id(name).unwrap();
        let same = state.clone();

        // A class that changes inherited values, custom properties and descendant matches.
        let scope = check_step(
            &mut doc,
            &sheets,
            &mut styles,
            &mut state,
            same.clone(),
            |d| {
                let a = id(d, "a");
                d.add_class(a, "open").unwrap();
            },
        );
        assert!(matches!(scope, RestyleScope::Nodes(ref n) if !n.is_empty()));
        // Children added and removed: structural pseudo-classes of their siblings follow.
        check_step(
            &mut doc,
            &sheets,
            &mut styles,
            &mut state,
            same.clone(),
            |d| {
                let a = id(d, "a");
                let list = d.children(a)[1];
                let li = d.create_element("li", &[]).unwrap();
                d.append_child(list, li).unwrap();
            },
        );
        check_step(
            &mut doc,
            &sheets,
            &mut styles,
            &mut state,
            same.clone(),
            |d| {
                let a = id(d, "a");
                let list = d.children(a)[1];
                let first = d.children(list)[0];
                d.remove_child(list, first).unwrap();
            },
        );
        // An attribute a child selector tests; text that empties and fills an element.
        check_step(
            &mut doc,
            &sheets,
            &mut styles,
            &mut state,
            same.clone(),
            |d| {
                let m = id(d, "m");
                d.set_attribute(m, "data-state", "on").unwrap();
            },
        );
        check_step(
            &mut doc,
            &sheets,
            &mut styles,
            &mut state,
            same.clone(),
            |d| {
                let b = id(d, "b");
                let p = d.children(b)[0];
                let span = d.children(p)[1];
                d.set_text_content(span, "now full").unwrap();
            },
        );
        // A sibling combinator: a new card before the second one.
        check_step(
            &mut doc,
            &sheets,
            &mut styles,
            &mut state,
            same.clone(),
            |d| {
                let body = d.parent(id(d, "a")).unwrap();
                let card = d.create_element("div", &[("class", "card")]).unwrap();
                d.insert_before(body, card, Some(id(d, "b"))).unwrap();
            },
        );
        // Moving a subtree under an element with a different line height and font size.
        check_step(
            &mut doc,
            &sheets,
            &mut styles,
            &mut state,
            same.clone(),
            |d| {
                let b = id(d, "b");
                let p = d.children(b)[0];
                let a = id(d, "a");
                d.append_child(a, p).unwrap();
            },
        );
        // A whole subtree removed from the document.
        check_step(&mut doc, &sheets, &mut styles, &mut state, same, |d| {
            let body = d.parent(id(d, "b")).unwrap();
            d.remove_child(body, id(d, "b")).unwrap();
        });
    }

    #[test]
    fn restyling_state_changes_matches_a_full_computation() {
        let limits = ResourceLimits::default();
        let sheets = sheet();
        let mut doc = page();
        let mut state = InteractionState::default();
        let mut styles = compute_styles_with_state(&doc, &sheets, &state, &limits).unwrap();
        doc.take_style_changes();
        let link = doc.get_element_by_id("link").unwrap();
        let menu_span = doc.children(doc.get_element_by_id("m").unwrap())[0];
        let input = doc.get_element_by_id("i").unwrap();

        let hover = |node| InteractionState {
            hovered_node: Some(node),
            ..state.clone()
        };
        let next = hover(link);
        let scope = check_step(&mut doc, &sheets, &mut styles, &mut state, next, |_| {});
        // Only the newly hovered chain was computed again, not the whole document.
        let RestyleScope::Nodes(nodes) = scope else {
            panic!("expected a partial restyle");
        };
        assert!(nodes.contains(&link));
        assert!(nodes.len() < doc.node_count() / 2, "{} nodes", nodes.len());
        let next = InteractionState {
            hovered_node: Some(menu_span),
            ..state.clone()
        };
        check_step(&mut doc, &sheets, &mut styles, &mut state, next, |_| {});
        let next = InteractionState {
            focused_node: Some(input),
            hovered_node: None,
            ..state.clone()
        };
        check_step(&mut doc, &sheets, &mut styles, &mut state, next, |_| {});
        // A state change and a document change together.
        let next = InteractionState {
            hovered_node: Some(link),
            ..state.clone()
        };
        check_step(&mut doc, &sheets, &mut styles, &mut state, next, |d| {
            d.toggle_class(link, "small").unwrap();
        });
    }

    #[test]
    fn has_selectors_on_the_picked_element_restyle_locally() {
        let limits = ResourceLimits::default();
        let mut sheets = sheet();
        sheets.push(
            parse_stylesheet(
                ".card:has(.open) { color: green }
                 .card:has(+ .menu .busy) { margin-left: 7px }
                 li:has(~ li.x) { padding-left: 2px }
                 :is(.card:has(h2.open)) { font-size: 22px }
                 .card:not(:has(span.on)) { padding-top: 3px }
                 div:has(> .card:has(.deep)) { margin-right: 4px }",
                &limits,
            )
            .unwrap(),
        );
        let mut doc = page();
        let mut state = InteractionState::default();
        let mut styles = compute_styles_with_state(&doc, &sheets, &state, &limits).unwrap();
        doc.take_style_changes();
        let id = |d: &Document, name: &str| d.get_element_by_id(name).unwrap();
        let mut step = |doc: &mut Document, change: &dyn Fn(&mut Document)| {
            let same = state.clone();
            check_step(doc, &sheets, &mut styles, &mut state, same, change)
        };
        let scope = step(&mut doc, &|d| {
            let title = d.children(id(d, "a"))[0];
            d.add_class(title, "open").unwrap();
        });
        // The card above the title and the title's own subtree; not the rest of the page.
        let RestyleScope::Nodes(nodes) = scope else {
            panic!("expected a local restyle, got {scope:?}");
        };
        assert!(nodes.contains(&id(&doc, "a")));
        assert!(!nodes.contains(&id(&doc, "m")));
        // A change in a later sibling's subtree reaches the card before it.
        step(&mut doc, &|d| {
            let span = d.children(id(d, "m"))[0];
            d.add_class(span, "busy").unwrap();
        });
        step(&mut doc, &|d| {
            let list = d.children(id(d, "a"))[1];
            let last = *d.children(list).last().unwrap();
            d.add_class(last, "x").unwrap();
        });
        step(&mut doc, &|d| {
            let p = d.children(id(d, "b"))[0];
            let span = *d.children(p).last().unwrap();
            d.add_class(span, "on").unwrap();
        });
        step(&mut doc, &|d| {
            let link = id(d, "link");
            d.add_class(link, "deep").unwrap();
        });
        // Removing what a `:has()` matched.
        step(&mut doc, &|d| {
            let list = d.children(id(d, "a"))[1];
            let last = *d.children(list).last().unwrap();
            d.remove_child(list, last).unwrap();
        });
        step(&mut doc, &|d| {
            let m = id(d, "m");
            let span = d.children(m)[0];
            d.remove_child(m, span).unwrap();
        });
    }

    #[test]
    fn has_selectors_above_the_picked_element_restyle_their_region() {
        let limits = ResourceLimits::default();
        let mut sheets = sheet();
        sheets.push(
            parse_stylesheet(
                ".card:has(.open) li { color: green }
                 .card:has(.small span.on) ~ .menu span { margin-left: 6px }
                 :is(.card:has(a.hot) p) span { padding-left: 2px }
                 li:nth-child(1 of :has(b)) { margin-top: 8px }
                 :has(> .menu.wide) .card { padding-right: 5px }",
                &limits,
            )
            .unwrap(),
        );
        let mut doc = page();
        let mut state = InteractionState::default();
        let mut styles = compute_styles_with_state(&doc, &sheets, &state, &limits).unwrap();
        doc.take_style_changes();
        let id = |d: &Document, name: &str| d.get_element_by_id(name).unwrap();
        let mut step = |doc: &mut Document, change: &dyn Fn(&mut Document)| {
            let same = state.clone();
            check_step(doc, &sheets, &mut styles, &mut state, same, change)
        };
        step(&mut doc, &|d| {
            let title = d.children(id(d, "a"))[0];
            d.add_class(title, "open").unwrap();
        });
        step(&mut doc, &|d| {
            let p = d.children(id(d, "b"))[0];
            let span = *d.children(p).last().unwrap();
            d.add_class(span, "on").unwrap();
        });
        step(&mut doc, &|d| {
            let link = id(d, "link");
            d.add_class(link, "hot").unwrap();
        });
        step(&mut doc, &|d| {
            let list = d.children(id(d, "a"))[1];
            let second = d.children(list)[1];
            let bold = d.create_element("b", &[]).unwrap();
            d.append_child(second, bold).unwrap();
        });
        step(&mut doc, &|d| {
            let m = id(d, "m");
            d.add_class(m, "wide").unwrap();
        });
        step(&mut doc, &|d| {
            let p = d.children(id(d, "b"))[0];
            let span = *d.children(p).last().unwrap();
            d.remove_class(span, "on").unwrap();
        });
    }

    #[test]
    fn has_selectors_above_the_picked_element_keep_other_regions() {
        let limits = ResourceLimits::default();
        let mut sheets = sheet();
        sheets.push(parse_stylesheet(".card:has(.open) li { color: green }", &limits).unwrap());
        let mut doc = page();
        let mut state = InteractionState::default();
        let mut styles = compute_styles_with_state(&doc, &sheets, &state, &limits).unwrap();
        doc.take_style_changes();
        let same = state.clone();
        let scope = check_step(&mut doc, &sheets, &mut styles, &mut state, same, |d| {
            let a = d.get_element_by_id("a").unwrap();
            let title = d.children(a)[0];
            d.add_class(title, "open").unwrap();
        });
        // The first card's subtree; not the other cards or the menu.
        let RestyleScope::Nodes(nodes) = scope else {
            panic!("expected a local restyle, got {scope:?}");
        };
        for other in ["b", "link", "m", "i"] {
            assert!(!nodes.contains(&doc.get_element_by_id(other).unwrap()));
        }
    }

    #[test]
    fn has_selectors_before_a_sibling_combinator_restyle_the_siblings() {
        let limits = ResourceLimits::default();
        let mut sheets = sheet();
        sheets.push(
            parse_stylesheet(
                ".card:has(span.on) ~ .menu span { margin-left: 6px }",
                &limits,
            )
            .unwrap(),
        );
        let mut doc = page();
        let mut state = InteractionState::default();
        let mut styles = compute_styles_with_state(&doc, &sheets, &state, &limits).unwrap();
        doc.take_style_changes();
        for add in [true, false] {
            let same = state.clone();
            check_step(&mut doc, &sheets, &mut styles, &mut state, same, |d| {
                let p = d.children(d.get_element_by_id("b").unwrap())[0];
                let span = *d.children(p).last().unwrap();
                if add {
                    d.add_class(span, "on").unwrap();
                } else {
                    d.remove_class(span, "on").unwrap();
                }
            });
        }
    }

    #[test]
    fn unknown_document_changes_restyle_everything() {
        let limits = ResourceLimits::default();
        let sheets = sheet();
        let doc = page();
        let state = InteractionState::default();
        let styles = compute_styles_with_state(&doc, &sheets, &state, &limits).unwrap();
        let result = restyle(
            &doc,
            &sheets,
            styles,
            &state,
            &state,
            &DomChanges::All,
            &limits,
        )
        .unwrap();
        assert_eq!(result.scope, RestyleScope::All);
    }
}
