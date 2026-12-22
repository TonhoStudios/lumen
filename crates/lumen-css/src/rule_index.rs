//! The rules of a sheet by what the last compound of their selectors asks for, so an element is
//! only tested against the rules that can match it.

use std::collections::HashMap;

use crate::selectors::{DomView, Selector};
use crate::types::{Rule, Stylesheet};

/// Rule positions of one [`Stylesheet`], each list in the order of the sheet.
#[derive(Debug, Clone, Default)]
pub(crate) struct RuleIndex {
    by_id: HashMap<String, Vec<usize>>,
    by_class: HashMap<String, Vec<usize>>,
    by_tag: HashMap<String, Vec<usize>>,
    /// Rules that name no id, class or tag, such as `*`, `[hidden]` or `:host`.
    others: Vec<usize>,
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

impl RuleIndex {
    /// Indexes the rules of `sheet` for elements. Selectors of pseudo-elements are left out.
    pub(crate) fn new(sheet: &Stylesheet) -> Self {
        Self::of(sheet, |_, selector| selector.pseudo_element.is_none())
    }

    /// Indexes the rules of `sheet` for `::before` and `::after`.
    pub(crate) fn for_pseudo_elements(sheet: &Stylesheet) -> Self {
        Self::of(sheet, |_, selector| selector.pseudo_element.is_some())
    }

    /// Indexes the rules of `sheet` that can give a `::before` or `::after` a box: those
    /// that set its `content` to something other than `none` or `normal`. A pseudo-element
    /// no such rule matches has no content, so its style need not be computed.
    pub(crate) fn for_generated_content(sheet: &Stylesheet) -> Self {
        Self::of(sheet, |rule, selector| {
            selector.pseudo_element.is_some() && rule_may_generate_content(rule)
        })
    }

    fn of(sheet: &Stylesheet, included: impl Fn(&Rule, &Selector) -> bool) -> Self {
        let mut index = Self::default();
        for (position, rule) in sheet.rules.iter().enumerate() {
            for selector in rule.selectors.iter().filter(|s| included(rule, s)) {
                let list = index.list_for(selector);
                if list.last() != Some(&position) {
                    list.push(position);
                }
            }
        }
        index
    }

    /// The list of the rarest thing that every element matching `selector` has.
    fn list_for(&mut self, selector: &Selector) -> &mut Vec<usize> {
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
        } else {
            &mut self.others
        }
    }

    /// The positions of the rules that may match `node`, in the order of the sheet.
    pub(crate) fn candidates<D: DomView>(&self, dom: &D, node: D::Id) -> Vec<usize> {
        let mut found = self.others.clone();
        if let Some(rules) = dom.element_id(node).and_then(|id| self.by_id.get(id)) {
            found.extend_from_slice(rules);
        }
        for class in dom.classes(node) {
            if let Some(rules) = self.by_class.get(class) {
                found.extend_from_slice(rules);
            }
        }
        if let Some(tag) = dom.tag_name(node) {
            let rules = if tag.bytes().any(|byte| byte.is_ascii_uppercase()) {
                self.by_tag.get(&tag.to_ascii_lowercase())
            } else {
                self.by_tag.get(tag)
            };
            found.extend_from_slice(rules.map_or(&[], Vec::as_slice));
        }
        found.sort_unstable();
        found.dedup();
        found
    }

    /// Whether any rule may match `node`, without listing them.
    pub(crate) fn has_candidates<D: DomView>(&self, dom: &D, node: D::Id) -> bool {
        if !self.others.is_empty() {
            return true;
        }
        if self.by_id.is_empty() && self.by_class.is_empty() && self.by_tag.is_empty() {
            return false;
        }
        if dom
            .element_id(node)
            .is_some_and(|id| self.by_id.contains_key(id))
        {
            return true;
        }
        if dom
            .classes(node)
            .iter()
            .any(|class| self.by_class.contains_key(class))
        {
            return true;
        }
        dom.tag_name(node).is_some_and(|tag| {
            if tag.bytes().any(|byte| byte.is_ascii_uppercase()) {
                self.by_tag.contains_key(&tag.to_ascii_lowercase())
            } else {
                self.by_tag.contains_key(tag)
            }
        })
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
                    <svg><foreignObject></foreignObject></svg></body></html>";
        let doc = lumen_html::parse_html(html, &limits).unwrap().document;
        let sheet = parse_stylesheet(
            "* {color:red} p, .y, #b {top:0} .y.x {left:0} div > p {right:0} \
             [class] {bottom:0} :is(p, div) {width:0} foreignObject {height:0} \
             #zz {margin:0} p::before {content:'a'} .y:not(.x) {padding:0} :root {z-index:1}",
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
