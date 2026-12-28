//! The selectors of a sheet by what their last compound asks for, so an element is only
//! tested against the selectors that can match it.

use std::borrow::Cow;
use std::collections::HashMap;

use crate::ancestor_filter::{selector_ancestor_keys, AncestorFilter, KeyBits};
use crate::selectors::{DomView, PseudoElement, Selector, SelectorTarget};
use crate::types::{Rule, Stylesheet};

/// One selector of a rule, with the keys its element's ancestors must have.
#[derive(Debug, Clone)]
pub(crate) struct IndexedSelector {
    /// Position of the rule in the sheet.
    pub(crate) rule: usize,
    /// Position of the selector in the rule's list.
    pub(crate) selector: usize,
    /// The elements the selector picks: in its own tree, a shadow host, a slotted element
    /// or a part.
    pub(crate) target: SelectorTarget,
    ancestors: Box<[KeyBits]>,
}

impl IndexedSelector {
    /// Whether an element whose ancestors `filter` describes may match the selector, when it
    /// is matched as the selector's `target`. The filter follows the element's own tree.
    pub(crate) fn may_match_under(&self, target: SelectorTarget, filter: &AncestorFilter) -> bool {
        self.target == target
            && (target != SelectorTarget::Tree || filter.may_hold_all(&self.ancestors))
    }
}

/// Selectors of one [`Stylesheet`]: each list holds positions in `entries`, which follow the
/// order of the sheet and, within a rule, of its selector list.
#[derive(Debug, Clone, Default)]
pub(crate) struct RuleIndex {
    entries: Vec<IndexedSelector>,
    by_id: HashMap<String, Vec<u32>>,
    by_class: HashMap<String, Vec<u32>>,
    by_tag: HashMap<String, Vec<u32>>,
    /// By attribute name in ASCII lowercase, for selectors such as `[data-state=open]`.
    by_attr: HashMap<String, Vec<u32>>,
    /// Selectors that name no id, class, tag or attribute, such as `*`, `:hover` or `:host`.
    others: Vec<u32>,
}

/// Whether `rule` sets `content` to a value that can give a pseudo-element a box.
fn rule_may_generate_content(rule: &Rule) -> bool {
    rule.declarations.iter().any(|decl| {
        decl.property.eq_ignore_ascii_case("content") && {
            let value = decl.value.trim();
            !value.eq_ignore_ascii_case("none") && !value.eq_ignore_ascii_case("normal")
        }
    })
}

/// `name` in ASCII lowercase, copied only when it has an uppercase letter.
fn folded(name: &str) -> Cow<'_, str> {
    if name.bytes().any(|byte| byte.is_ascii_uppercase()) {
        Cow::Owned(name.to_ascii_lowercase())
    } else {
        Cow::Borrowed(name)
    }
}

impl RuleIndex {
    /// Indexes the rules of `sheet` for elements. Selectors of pseudo-elements are left out.
    pub(crate) fn new(sheet: &Stylesheet) -> Self {
        Self::of(sheet, |_, selector| selector.pseudo_element.is_none())
    }

    /// Indexes the rules of `sheet` for pseudo-elements.
    pub(crate) fn for_pseudo_elements(sheet: &Stylesheet) -> Self {
        Self::of(sheet, |_, selector| selector.pseudo_element.is_some())
    }

    /// Indexes the rules of `sheet` that can give a `::before` or `::after` a box: those
    /// that set its `content` to something other than `none` or `normal`. A pseudo-element
    /// no such rule matches has no content, so its style need not be computed. The rules of
    /// `::placeholder`, whose text the page gives as an attribute, are all here.
    pub(crate) fn for_generated_content(sheet: &Stylesheet) -> Self {
        Self::of(sheet, |rule, selector| match selector.pseudo_element {
            Some(PseudoElement::Placeholder) => true,
            Some(_) => rule_may_generate_content(rule),
            None => false,
        })
    }

    fn of(sheet: &Stylesheet, included: impl Fn(&Rule, &Selector) -> bool) -> Self {
        let mut index = Self::default();
        for (rule_pos, rule) in sheet.rules.iter().enumerate() {
            for (selector_pos, selector) in rule.selectors.iter().enumerate() {
                if !included(rule, selector) {
                    continue;
                }
                let Ok(entry) = u32::try_from(index.entries.len()) else {
                    return index;
                };
                index.entries.push(IndexedSelector {
                    rule: rule_pos,
                    selector: selector_pos,
                    target: selector.target(),
                    ancestors: selector_ancestor_keys(selector),
                });
                index.list_for(selector).push(entry);
            }
        }
        index
    }

    /// The list of the rarest thing that every element matching `selector` has.
    fn list_for(&mut self, selector: &Selector) -> &mut Vec<u32> {
        let Some(last) = selector.parts.last().map(|part| &part.compound) else {
            return &mut self.others;
        };
        // The compound of `::slotted()` describes the slot, and that of `::part()` the shadow
        // host, not the element they style.
        if last.slotted.is_some() || last.part.is_some() {
            return &mut self.others;
        }
        if let Some(id) = last.ids.first() {
            self.by_id.entry(id.clone()).or_default()
        } else if let Some(class) = last.classes.first() {
            self.by_class.entry(class.clone()).or_default()
        } else if let Some(tag) = &last.tag {
            self.by_tag.entry(tag.to_ascii_lowercase()).or_default()
        } else if let Some(attr) = last.attributes.first() {
            self.by_attr
                .entry(attr.name.to_ascii_lowercase())
                .or_default()
        } else {
            &mut self.others
        }
    }

    /// The selector at a position [`Self::selector_candidates`] gave.
    pub(crate) fn entry(&self, position: u32) -> Option<&IndexedSelector> {
        self.entries.get(position as usize)
    }

    /// The positions of the selectors that may match `node`, in the order of the sheet.
    pub(crate) fn selector_candidates<D: DomView>(&self, dom: &D, node: D::Id) -> Vec<u32> {
        let mut found = Vec::new();
        self.selector_candidates_into(dom, node, &mut found);
        found
    }

    /// Fills `found` with sorted, unique candidate entry positions for `node`, reusing its
    /// allocation and skipping sorting when at most one index bucket contributed.
    pub(crate) fn selector_candidates_into<D: DomView>(
        &self,
        dom: &D,
        node: D::Id,
        found: &mut Vec<u32>,
    ) {
        found.clear();
        let mut buckets = 0usize;
        if !self.others.is_empty() {
            found.extend_from_slice(&self.others);
            buckets += 1;
        }
        if let Some(rules) = dom.element_id(node).and_then(|id| self.by_id.get(id)) {
            found.extend_from_slice(rules);
            buckets += 1;
        }
        for class in dom.classes(node) {
            if let Some(rules) = self.by_class.get(class) {
                found.extend_from_slice(rules);
                buckets += 1;
            }
        }
        if let Some(rules) = dom
            .tag_name(node)
            .and_then(|tag| self.by_tag.get(folded(tag).as_ref()))
        {
            found.extend_from_slice(rules);
            buckets += 1;
        }
        if !self.by_attr.is_empty() {
            dom.for_each_attr_name(node, &mut |name| {
                if let Some(rules) = self.by_attr.get(folded(name).as_ref()) {
                    found.extend_from_slice(rules);
                    buckets += 1;
                }
            });
        }
        if buckets > 1 {
            found.sort_unstable();
            found.dedup();
        }
    }

    /// The positions of the rules that may match `node`, in the order of the sheet.
    #[cfg(test)]
    pub(crate) fn candidates<D: DomView>(&self, dom: &D, node: D::Id) -> Vec<usize> {
        let mut rules: Vec<usize> = self
            .selector_candidates(dom, node)
            .into_iter()
            .filter_map(|position| self.entry(position).map(|entry| entry.rule))
            .collect();
        rules.dedup();
        rules
    }

    /// Whether any rule may match `node`, without listing them.
    pub(crate) fn has_candidates<D: DomView>(&self, dom: &D, node: D::Id) -> bool {
        if !self.others.is_empty() {
            return true;
        }
        if dom
            .element_id(node)
            .is_some_and(|id| self.by_id.contains_key(id))
            || dom
                .classes(node)
                .iter()
                .any(|class| self.by_class.contains_key(class))
            || dom
                .tag_name(node)
                .is_some_and(|tag| self.by_tag.contains_key(folded(tag).as_ref()))
        {
            return true;
        }
        let mut any = false;
        if !self.by_attr.is_empty() {
            dom.for_each_attr_name(node, &mut |name| {
                any = any || self.by_attr.contains_key(folded(name).as_ref());
            });
        }
        any
    }
}

#[cfg(test)]
mod tests {
    use super::RuleIndex;
    use crate::parser::parse_stylesheet;
    use crate::selectors::{DomView, InteractionState};
    use lumen_limits::ResourceLimits;

    #[test]
    fn candidates_hold_every_rule_that_matches() {
        let limits = ResourceLimits::default();
        let html = "<html><body id=b class='x y'><DIV class=y><p id=p>t</p></DIV>\
                    <svg><foreignObject data-k=1></foreignObject></svg><i data-up=v></i></body></html>";
        let doc = lumen_html::parse_html(html, &limits).unwrap().document;
        let sheet = parse_stylesheet(
            "* {color:red} p, .y, #b {top:0} .y.x {left:0} div > p {right:0} \
             [class] {bottom:0} :is(p, div) {width:0} foreignObject {height:0} \
             #zz {margin:0} p::before {content:'a'} .y:not(.x) {padding:0} :root {z-index:1} \
             [data-k] {order:1} [DATA-Up=v] {order:2} [id=b] {order:3}",
            &limits,
        )
        .unwrap();
        let index = RuleIndex::new(&sheet);
        let state = InteractionState::default();
        let mut matched = 0;
        for node in DomView::descendants(&doc, doc.root()) {
            if !DomView::is_element(&doc, node) {
                continue;
            }
            let candidates = index.candidates(&doc, node);
            for (position, rule) in sheet.rules.iter().enumerate() {
                if rule
                    .selectors
                    .iter()
                    .any(|s| s.matches_view_with_state(&doc, node, &state))
                {
                    matched += 1;
                    assert!(candidates.contains(&position), "{rule:?}");
                }
            }
            assert!(!candidates.contains(&7), "#zz matches nothing here");
        }
        assert!(matched > 10, "{matched}");
    }
}
