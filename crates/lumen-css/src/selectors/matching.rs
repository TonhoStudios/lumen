//! Decides whether an element matches a parsed selector.

use super::*;

/// What a selector is matched against besides the element itself.
pub(super) struct Matcher<'a, D: DomView> {
    dom: &'a D,
    state: &'a InteractionState,
    /// The element `:scope` stands for; `None` for the root of the document.
    scope: Option<D::Id>,
    /// The element a relative selector inside `:has()` starts from.
    anchor: Option<D::Id>,
}

impl<D: DomView> Clone for Matcher<'_, D> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<D: DomView> Copy for Matcher<'_, D> {}

/// Attributes whose values HTML compares without case in selectors.
const CASELESS_ATTRIBUTES: &[&str] = &[
    "align", "checked", "dir", "disabled", "lang", "media", "method", "rel", "selected", "type",
];
const FORM_CONTROLS: &[&str] = &[
    "button", "fieldset", "input", "optgroup", "option", "select", "textarea",
];
const VALUE_CONTROLS: &[&str] = &["input", "select", "textarea"];

/// Most part names an element or an `exportparts` mapping contributes.
const MAX_PART_NAMES: usize = 64;

#[cfg(test)]
pub(super) fn exported_names_for_tests(exportparts: &str, names: &[String]) -> Vec<String> {
    exported_names(exportparts, names)
}

/// The names under which a host's `exportparts` (`inner, inner2: outer`) shows the parts
/// named `names` of its shadow tree to the tree around it.
fn exported_names(exportparts: &str, names: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for entry in exportparts.split(',').take(MAX_PART_NAMES) {
        let (inner, outer) = match entry.split_once(':') {
            Some((inner, outer)) => (inner.trim(), outer.trim()),
            None => (entry.trim(), entry.trim()),
        };
        let valid = |name: &str| !name.is_empty() && !name.contains(char::is_whitespace);
        if valid(inner) && valid(outer) && names.iter().any(|name| name == inner) {
            out.push(outer.to_owned());
        }
    }
    out
}

impl<'a, D: DomView> Matcher<'a, D> {
    pub(super) const fn new(dom: &'a D, state: &'a InteractionState, scope: Option<D::Id>) -> Self {
        Self {
            dom,
            state,
            scope,
            anchor: None,
        }
    }

    /// Whether `id` matches `selector`, whatever pseudo-element it names.
    pub(super) fn matches(self, id: D::Id, selector: &Selector) -> bool {
        let Some(last) = selector.parts.len().checked_sub(1) else {
            return false;
        };
        let budget = self.dom.node_count().saturating_add(1);
        if selector.parts[last].compound.part.is_some() {
            return self.part_host(id, selector, |_| true).is_some();
        }
        match &selector.parts[last].compound.slotted {
            // `slot::slotted(x)`: `x` is the element, the rest describes its slot.
            Some(list) => {
                self.any(id, list)
                    && self
                        .dom
                        .assigned_slot(id)
                        .is_some_and(|slot| self.matches_at(slot, &selector.parts, last, budget))
            }
            None => self.matches_at(id, &selector.parts, last, budget),
        }
    }

    /// `host::part(a b)`: the element's `part` attribute holds both names and the rest of the
    /// selector describes the host of its shadow tree. A host's `exportparts` makes parts of
    /// its own shadow tree parts of the tree around it too, under the names it gives them, so
    /// the search goes on through the hosts of hosts. Gives the first host that matched and
    /// that `accept` takes.
    pub(super) fn part_host(
        self,
        id: D::Id,
        selector: &Selector,
        accept: impl Fn(D::Id) -> bool,
    ) -> Option<D::Id> {
        const MAX_EXPORT_LEVELS: usize = 32;
        let last = selector.parts.len().checked_sub(1)?;
        let compound = &selector.parts[last].compound;
        let wanted = compound.part.as_ref()?;
        if let Some(states) = &compound.part_states {
            if !self.matches_compound(id, states) {
                return None;
            }
        }
        let budget = self.dom.node_count().saturating_add(1);
        let mut names: Vec<String> = self
            .dom
            .attr_value(id, "part")
            .unwrap_or("")
            .split_ascii_whitespace()
            .take(MAX_PART_NAMES)
            .map(str::to_owned)
            .collect();
        let mut host = self.dom.shadow_host_of(id);
        for _ in 0..MAX_EXPORT_LEVELS {
            let current = host?;
            if wanted.iter().all(|name| names.contains(name))
                && accept(current)
                && self.matches_at(current, &selector.parts, last, budget)
            {
                return Some(current);
            }
            names = exported_names(self.dom.attr_value(current, "exportparts")?, &names);
            if names.is_empty() {
                return None;
            }
            host = self.dom.shadow_host_of(current);
        }
        None
    }

    fn any(self, id: D::Id, list: &[Selector]) -> bool {
        list.iter()
            .any(|s| s.pseudo_element.is_none() && self.matches(id, s))
    }

    fn parent_element(self, id: D::Id) -> Option<D::Id> {
        self.dom.parent(id).filter(|p| self.dom.is_element(*p))
    }

    fn tag_is(self, id: D::Id, tags: &[&str]) -> bool {
        self.dom
            .tag_name(id)
            .is_some_and(|tag| tags.iter().any(|t| tag.eq_ignore_ascii_case(t)))
    }

    fn has_attr(self, id: D::Id, name: &str) -> bool {
        self.dom.attr_value(id, name).is_some()
    }

    /// The siblings of `id` before (`backwards`) or after it, nearest first.
    fn siblings(self, id: D::Id, backwards: bool) -> impl Iterator<Item = D::Id> + use<'a, D> {
        let dom = self.dom;
        let next = move |from: &D::Id| {
            if backwards {
                dom.prev_sibling_element(*from)
            } else {
                dom.next_sibling_element(*from)
            }
        };
        std::iter::successors(next(&id), next).take(dom.node_count())
    }

    fn first_child_element(self, id: D::Id) -> Option<D::Id> {
        let first = self.dom.first_child_node(id)?;
        if self.dom.is_element(first) {
            Some(first)
        } else {
            self.dom.next_sibling_element(first)
        }
    }

    /// Whether an element below `root` satisfies `test`, in tree order.
    fn any_descendant(self, root: D::Id, mut test: impl FnMut(D::Id) -> bool) -> bool {
        let mut open = Vec::new();
        let mut current = self.first_child_element(root);
        for _ in 0..self.dom.node_count() {
            let Some(id) = current else {
                return false;
            };
            if test(id) {
                return true;
            }
            current = self.first_child_element(id);
            if current.is_some() {
                open.push(id);
                continue;
            }
            current = self.dom.next_sibling_element(id);
            while current.is_none() {
                let Some(parent) = open.pop() else {
                    return false;
                };
                current = self.dom.next_sibling_element(parent);
            }
        }
        false
    }

    /// `:has(...)`: whether an element placed as the relative selector says matches it.
    fn has(self, id: D::Id, relative: &Selector) -> bool {
        let Some(first) = relative.parts.get(1).and_then(|part| part.combinator) else {
            return false;
        };
        let inner = Self {
            anchor: Some(id),
            ..self
        };
        match first {
            Combinator::Child if relative.parts.len() == 2 => {
                let first = self.first_child_element(id);
                first
                    .into_iter()
                    .chain(first.into_iter().flat_map(|c| self.siblings(c, false)))
                    .any(|child| inner.matches(child, relative))
            }
            Combinator::Child | Combinator::Descendant => {
                self.any_descendant(id, |below| inner.matches(below, relative))
            }
            Combinator::NextSibling | Combinator::SubsequentSibling => {
                let below = relative.parts[2..].iter().any(|part| {
                    matches!(
                        part.combinator,
                        Some(Combinator::Child | Combinator::Descendant)
                    )
                });
                self.siblings(id, false).any(|sibling| {
                    inner.matches(sibling, relative)
                        || (below
                            && self.any_descendant(sibling, |node| inner.matches(node, relative)))
                })
            }
        }
    }

    fn nth(self, id: D::Id, nth: &Nth) -> bool {
        if self.parent_element(id).is_none() || (!nth.of.is_empty() && !self.any(id, &nth.of)) {
            return false;
        }
        let same_type = |other: &D::Id| {
            !nth.of_type
                || match (self.dom.tag_name(id), self.dom.tag_name(*other)) {
                    (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                    _ => false,
                }
        };
        let before = self
            .siblings(id, !nth.from_end)
            .filter(same_type)
            .filter(|other| nth.of.is_empty() || self.any(*other, &nth.of))
            .count();
        let index = i64::try_from(before).map_or(i64::MAX, |n| n.saturating_add(1));
        matches_an_plus_b(nth.a, nth.b, index)
    }

    fn self_and_ancestors(self, id: D::Id) -> impl Iterator<Item = D::Id> + use<'a, D> {
        let dom = self.dom;
        std::iter::successors(Some(id), move |node| dom.parent(*node))
            .take(dom.node_count().saturating_add(1))
    }

    /// The nearest value of `name` on `id` or an ancestor.
    fn inherited_attr(self, id: D::Id, name: &str) -> Option<&'a str> {
        self.self_and_ancestors(id)
            .find_map(|node| self.dom.attr_value(node, name))
    }

    /// Whether the user can change the text of `id`.
    fn is_editable(self, id: D::Id) -> bool {
        const NOT_TEXT: &[&str] = &[
            "button", "checkbox", "color", "file", "hidden", "image", "radio", "range", "reset",
            "submit",
        ];
        if self.has_attr(id, "readonly") || self.has_attr(id, "disabled") {
            return false;
        }
        if self.tag_is(id, &["textarea"]) {
            return true;
        }
        if self.tag_is(id, &["input"]) {
            let kind = self.dom.attr_value(id, "type").unwrap_or("text");
            return !NOT_TEXT.iter().any(|t| kind.eq_ignore_ascii_case(t));
        }
        self.inherited_attr(id, "contenteditable")
            .is_some_and(|value| !value.eq_ignore_ascii_case("false"))
    }

    /// Whether the control or a `fieldset` around it is disabled.
    fn is_disabled(self, id: D::Id) -> bool {
        self.has_attr(id, "disabled")
            || (self.tag_is(id, FORM_CONTROLS)
                && self.self_and_ancestors(id).skip(1).any(|node| {
                    self.tag_is(node, &["fieldset"]) && self.has_attr(node, "disabled")
                }))
    }

    fn lacks_required_value(self, id: D::Id) -> bool {
        self.has_attr(id, "required")
            && if self.is_checkable(id) {
                !self.state.is_checked_view(self.dom, id)
            } else {
                self.dom.attr_value(id, "value").unwrap_or("").is_empty()
            }
    }

    fn is_checkable(self, id: D::Id) -> bool {
        self.tag_is(id, &["input"])
            && self.dom.attr_value(id, "type").is_some_and(|kind| {
                kind.eq_ignore_ascii_case("checkbox") || kind.eq_ignore_ascii_case("radio")
            })
    }

    fn matches_pseudo(self, id: D::Id, pseudo: &PseudoClass) -> bool {
        let (dom, state) = (self.dom, self.state);
        match pseudo {
            PseudoClass::FirstChild => {
                self.parent_element(id).is_some() && dom.prev_sibling_element(id).is_none()
            }
            PseudoClass::LastChild => {
                self.parent_element(id).is_some() && dom.next_sibling_element(id).is_none()
            }
            PseudoClass::OnlyChild => {
                self.parent_element(id).is_some()
                    && dom.prev_sibling_element(id).is_none()
                    && dom.next_sibling_element(id).is_none()
            }
            PseudoClass::Empty => !dom.has_element_or_nonempty_text_children(id),
            PseudoClass::Focus => state.is_focused_view(dom, id),
            PseudoClass::FocusWithin => {
                InteractionState::matches_ancestor_target(dom, state.focused_node, id)
            }
            PseudoClass::Hover => state.is_hovered_view(dom, id),
            PseudoClass::Active => state.is_active_view(dom, id),
            PseudoClass::Checked => {
                state.is_checked_view(dom, id)
                    || (self.tag_is(id, &["option"]) && self.has_attr(id, "selected"))
            }
            PseudoClass::Disabled => self.is_disabled(id),
            PseudoClass::Enabled => self.tag_is(id, FORM_CONTROLS) && !self.is_disabled(id),
            PseudoClass::Required => {
                self.tag_is(id, VALUE_CONTROLS) && self.has_attr(id, "required")
            }
            PseudoClass::Optional => {
                self.tag_is(id, VALUE_CONTROLS) && !self.has_attr(id, "required")
            }
            PseudoClass::ReadOnly => !self.is_editable(id),
            PseudoClass::ReadWrite => self.is_editable(id),
            PseudoClass::PlaceholderShown => {
                self.has_attr(id, "placeholder")
                    && dom.attr_value(id, "value").unwrap_or("").is_empty()
                    && !(self.tag_is(id, &["textarea"])
                        && dom.has_element_or_nonempty_text_children(id))
            }
            PseudoClass::Valid => self.tag_is(id, VALUE_CONTROLS) && !self.lacks_required_value(id),
            PseudoClass::Invalid => {
                self.tag_is(id, VALUE_CONTROLS) && self.lacks_required_value(id)
            }
            PseudoClass::Open => {
                self.tag_is(id, &["details", "dialog"]) && self.has_attr(id, "open")
            }
            PseudoClass::AnyLink => {
                self.tag_is(id, &["a", "area", "link"]) && self.has_attr(id, "href")
            }
            PseudoClass::Scope => match self.scope {
                Some(scope) => scope == id,
                None => self.is_root(id),
            },
            PseudoClass::Never => false,
            PseudoClass::Always => true,
            PseudoClass::Anchor => self.anchor == Some(id),
            PseudoClass::Lang(wanted) => self.inherited_attr(id, "lang").is_some_and(|actual| {
                let actual = actual.to_ascii_lowercase();
                wanted
                    .iter()
                    .any(|range| is_or_dashed(&actual, &range.to_ascii_lowercase()))
            }),
            PseudoClass::Dir { rtl } => {
                let is_rtl = self
                    .self_and_ancestors(id)
                    .filter_map(|node| dom.attr_value(node, "dir"))
                    .find(|v| v.eq_ignore_ascii_case("rtl") || v.eq_ignore_ascii_case("ltr"))
                    .is_some_and(|v| v.eq_ignore_ascii_case("rtl"));
                is_rtl == *rtl
            }
            PseudoClass::Nth(nth) => self.nth(id, nth),
            PseudoClass::Not(list) => !self.any(id, list),
            PseudoClass::Is(list) | PseudoClass::Where(list) => self.any(id, list),
            PseudoClass::Has(list) => list.iter().any(|relative| self.has(id, relative)),
            PseudoClass::Host(list) => {
                dom.hosted_scope(id).is_some() && (list.is_empty() || self.any(id, list))
            }
            PseudoClass::HostContext(list) => {
                dom.hosted_scope(id).is_some()
                    && self
                        .self_and_ancestors(id)
                        .any(|node| dom.is_element(node) && self.any(node, list))
            }
        }
    }

    fn is_root(self, id: D::Id) -> bool {
        match self.dom.parent(id) {
            Some(parent) => self.dom.is_document(parent),
            None => true,
        }
    }

    fn matches_compound(self, id: D::Id, compound: &CompoundSelector) -> bool {
        let dom = self.dom;
        if compound.unmatchable || !dom.is_element(id) || (compound.is_root && !self.is_root(id)) {
            return false;
        }
        if let Some(tag) = &compound.tag {
            if !self.tag_is(id, &[tag]) {
                return false;
            }
        }
        if !compound.ids.is_empty() {
            let actual = dom.element_id(id);
            if !compound
                .ids
                .iter()
                .all(|wanted| actual == Some(wanted.as_str()))
            {
                return false;
            }
        }
        compound
            .classes
            .iter()
            .all(|class| dom.has_class(id, class))
            && compound
                .attributes
                .iter()
                .all(|attr| matches_attribute(dom, id, attr))
            && compound
                .pseudo_classes
                .iter()
                .all(|pseudo| self.matches_pseudo(id, pseudo))
    }

    fn matches_at(self, id: D::Id, parts: &[SelectorPart], idx: usize, budget: usize) -> bool {
        self.match_at(id, parts, idx, budget) == Outcome::Matched
    }

    /// Matches `parts[..=idx]` with `parts[idx]` at `id`, right to left. A failure says how
    /// far back the search has to go, so a failed descendant step does not try every
    /// ancestor again for each of the elements it could have started from.
    fn match_at(self, id: D::Id, parts: &[SelectorPart], idx: usize, budget: usize) -> Outcome {
        if budget == 0 {
            return Outcome::Never;
        }
        if !self.matches_compound(id, &parts[idx].compound) {
            return Outcome::TryLaterSibling;
        }
        if idx == 0 {
            return Outcome::Matched;
        }
        let Some(combinator) = parts[idx].combinator else {
            return Outcome::Never;
        };
        let mut next = match combinator {
            Combinator::Child | Combinator::Descendant => self.parent_element(id),
            Combinator::NextSibling | Combinator::SubsequentSibling => {
                self.dom.prev_sibling_element(id)
            }
        };
        let mut left = budget - 1;
        loop {
            let Some(candidate) = next else {
                // No element left to try in this direction.
                return match combinator {
                    Combinator::Child | Combinator::Descendant => Outcome::Never,
                    _ => Outcome::TryDescendant,
                };
            };
            let outcome = self.match_at(candidate, parts, idx - 1, left);
            match (outcome, combinator) {
                (Outcome::Matched | Outcome::Never, _) | (_, Combinator::NextSibling) => {
                    return outcome;
                }
                // Another ancestor for this element would be another ancestor for the
                // elements the search started from too.
                (_, Combinator::Child) => return Outcome::TryDescendant,
                (Outcome::TryDescendant, Combinator::SubsequentSibling) => return outcome,
                _ => {}
            }
            if left == 0 {
                return Outcome::Never;
            }
            left -= 1;
            next = match combinator {
                Combinator::Descendant => self.parent_element(candidate),
                _ => self.dom.prev_sibling_element(candidate),
            };
        }
    }
}

/// How a selector failed to match from an element, after the matching of selectors in Servo
/// and Gecko: what the search for the parts further right has to try next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Matched,
    /// Try an element further back through the nearest sibling combinator to the right.
    TryLaterSibling,
    /// Try an element further up through the nearest descendant combinator to the right.
    TryDescendant,
    /// No element the search could still try matches.
    Never,
}

fn matches_attribute<D: DomView>(dom: &D, id: D::Id, attr: &AttributeSelector) -> bool {
    let Some(actual) = dom.attr_value(id, &attr.name) else {
        return false;
    };
    let caseless = match attr.case {
        AttributeCase::Ignore => true,
        AttributeCase::Keep => false,
        AttributeCase::Default => CASELESS_ATTRIBUTES.contains(&attr.name.as_str()),
    };
    if caseless && attr.op != AttributeMatchOp::Presence {
        compare_attribute(
            attr.op,
            &actual.to_ascii_lowercase(),
            &attr.value.to_ascii_lowercase(),
        )
    } else {
        compare_attribute(attr.op, actual, &attr.value)
    }
}

fn compare_attribute(op: AttributeMatchOp, actual: &str, wanted: &str) -> bool {
    match op {
        AttributeMatchOp::Presence => true,
        AttributeMatchOp::Exact => actual == wanted,
        AttributeMatchOp::WhitespaceWord => {
            !wanted.is_empty()
                && !wanted.contains(parse::is_css_whitespace)
                && actual.split(parse::is_css_whitespace).any(|w| w == wanted)
        }
        AttributeMatchOp::DashMatch => is_or_dashed(actual, wanted),
        AttributeMatchOp::Prefix => !wanted.is_empty() && actual.starts_with(wanted),
        AttributeMatchOp::Suffix => !wanted.is_empty() && actual.ends_with(wanted),
        AttributeMatchOp::Substring => !wanted.is_empty() && actual.contains(wanted),
    }
}

/// Whether `actual` is `wanted`, alone or followed by `-`.
fn is_or_dashed(actual: &str, wanted: &str) -> bool {
    actual
        .strip_prefix(wanted)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
}

const fn matches_an_plus_b(a: i32, b: i32, idx: i64) -> bool {
    if idx < 1 {
        return false;
    }
    let a = a as i64;
    let diff = idx - b as i64;
    if a == 0 {
        diff == 0
    } else {
        diff % a == 0 && diff / a >= 0
    }
}
