#![forbid(unsafe_code)]

//! CSS selector AST, parser, specificity calculation, and DOM matching.

use lumen_dom::{Document, NodeId, NodeKind};
use lumen_error::{ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, BudgetCounter, LimitKind, LimitViolation, ResourceLimits};

use crate::types::Specificity;

const MAX_SELECTOR_PARTS: usize = 64;

/// Abstraction over DOM read operations required by selector matching and cascade.
pub(crate) trait DomView {
    type Id: Copy + Eq;

    fn root(&self) -> Self::Id;
    fn node_count(&self) -> usize;
    fn index(id: Self::Id) -> usize;
    fn is_document(&self, id: Self::Id) -> bool;
    fn is_element(&self, id: Self::Id) -> bool;
    fn is_text(&self, id: Self::Id) -> bool;
    fn parent(&self, id: Self::Id) -> Option<Self::Id>;
    fn depth(&self, id: Self::Id) -> u16;
    fn tag_name(&self, id: Self::Id) -> Option<&str>;
    fn element_id(&self, id: Self::Id) -> Option<&str>;
    fn has_class(&self, id: Self::Id, class_name: &str) -> bool;
    fn inline_style(&self, id: Self::Id) -> Option<&str>;
    fn descendants(&self, root: Self::Id) -> Vec<Self::Id>;
}

impl DomView for Document {
    type Id = NodeId;

    fn root(&self) -> NodeId {
        Document::root(self)
    }

    fn node_count(&self) -> usize {
        Document::node_count(self)
    }

    fn index(id: NodeId) -> usize {
        id.0 as usize
    }

    fn is_document(&self, id: NodeId) -> bool {
        matches!(self.node(id).map(|n| &n.kind), Some(NodeKind::Document))
    }

    fn is_element(&self, id: NodeId) -> bool {
        matches!(self.node(id).map(|n| &n.kind), Some(NodeKind::Element(_)))
    }

    fn is_text(&self, id: NodeId) -> bool {
        matches!(self.node(id).map(|n| &n.kind), Some(NodeKind::Text(_)))
    }

    fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.node(id).and_then(|n| n.parent)
    }

    fn depth(&self, id: NodeId) -> u16 {
        self.node(id).map_or(0, |n| n.depth)
    }

    fn tag_name(&self, id: NodeId) -> Option<&str> {
        Document::tag_name(self, id)
    }

    fn element_id(&self, id: NodeId) -> Option<&str> {
        match self.node(id).map(|n| &n.kind) {
            Some(NodeKind::Element(el)) => el.id.as_deref(),
            _ => None,
        }
    }

    fn has_class(&self, id: NodeId, class_name: &str) -> bool {
        match self.node(id).map(|n| &n.kind) {
            Some(NodeKind::Element(el)) => el.has_class(class_name),
            _ => false,
        }
    }

    fn inline_style(&self, id: NodeId) -> Option<&str> {
        match self.node(id).map(|n| &n.kind) {
            Some(NodeKind::Element(el)) => el.inline_style.as_deref(),
            _ => None,
        }
    }

    fn descendants(&self, root: NodeId) -> Vec<NodeId> {
        Document::descendants(self, root)
    }
}

/// Combinator linking two compound selectors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Combinator {
    /// Whitespace descendant combinator (`A B`).
    Descendant,
    /// Direct child combinator (`A > B`).
    Child,
}

/// A compound selector matching a single element (e.g. `div.card#hero`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CompoundSelector {
    pub universal: bool,
    pub tag: Option<String>,
    pub ids: Vec<String>,
    pub classes: Vec<String>,
    pub is_root: bool,
    pub unmatchable: bool,
}

impl CompoundSelector {
    /// Computes the `(id, class, tag)` specificity contribution of this compound selector.
    #[must_use]
    pub fn specificity(&self) -> Specificity {
        let id_count = u16::try_from(self.ids.len()).unwrap_or(u16::MAX);
        let class_count = u16::try_from(self.classes.len())
            .unwrap_or(u16::MAX)
            .saturating_add(u16::from(self.is_root));
        let tag_count = u16::from(self.tag.is_some());
        Specificity::new(id_count, class_count, tag_count)
    }
}

/// One step in a complex selector chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectorPart {
    pub combinator: Option<Combinator>,
    pub compound: CompoundSelector,
}

/// A parsed complex CSS selector (e.g. `div.card > ul li.active`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selector {
    pub parts: Vec<SelectorPart>,
    pub specificity: Specificity,
}

impl Selector {
    /// Returns the `(id, class, tag)` specificity of this selector.
    #[must_use]
    pub const fn specificity(&self) -> Specificity {
        self.specificity
    }

    /// Returns `true` if `node_id` in `doc` matches this selector.
    #[must_use]
    pub fn matches(&self, doc: &Document, node_id: NodeId) -> bool {
        self.matches_view(doc, node_id)
    }

    pub(crate) fn matches_view<D: DomView>(&self, dom: &D, node_id: D::Id) -> bool {
        let Some(last_idx) = self.parts.len().checked_sub(1) else {
            return false;
        };
        let depth_budget = dom.node_count().saturating_add(1);
        matches_at(dom, node_id, &self.parts, last_idx, depth_budget)
    }
}

fn limit_error(violation: LimitViolation) -> LumenError {
    lumen_error::record(
        ErrorTier::Medium,
        Subsystem::Css,
        violation.kind.as_str(),
        violation.to_string(),
    )
}

/// Parses a comma-separated CSS selector list while enforcing selector limits.
pub fn parse_selector_list(
    input: &str,
    limits: &ResourceLimits,
) -> Result<Vec<Selector>, LumenError> {
    let raw_parts = split_top_level_commas(input);
    let mut budget = BudgetCounter::new(LimitKind::SelectorsPerRule, limits.max_selectors_per_rule);
    let mut selectors = Vec::new();

    for raw in raw_parts {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Err(v) = budget.step() {
            return Err(limit_error(v));
        }
        if let Err(v) = check_limit(
            LimitKind::StringBytes,
            trimmed.len(),
            limits.max_string_bytes,
        ) {
            return Err(limit_error(v));
        }
        if let Some(sel) = parse_selector(trimmed) {
            selectors.push(sel);
        }
    }

    Ok(selectors)
}

/// Parses a single complex CSS selector. Returns `None` for syntactically invalid selectors.
#[must_use]
pub fn parse_selector(input: &str) -> Option<Selector> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }

    let mut cursor = SelectorCursor::new(s);
    let mut parts: Vec<SelectorPart> = Vec::new();
    let mut pending_combinator: Option<Combinator> = None;
    let mut force_unmatchable = false;

    loop {
        let had_ws = cursor.skip_whitespace();
        let Some(ch) = cursor.peek_char() else {
            if pending_combinator.is_some() {
                return None;
            }
            break;
        };

        match ch {
            '>' => {
                if parts.is_empty() || pending_combinator.is_some() {
                    return None;
                }
                cursor.advance_char();
                pending_combinator = Some(Combinator::Child);
            }
            '+' | '~' => {
                if parts.is_empty() || pending_combinator.is_some() {
                    return None;
                }
                cursor.advance_char();
                force_unmatchable = true;
                pending_combinator = Some(Combinator::Descendant);
            }
            _ => {
                let combinator = if parts.is_empty() {
                    None
                } else if let Some(comb) = pending_combinator.take() {
                    Some(comb)
                } else if had_ws {
                    Some(Combinator::Descendant)
                } else {
                    return None;
                };

                let mut compound = cursor.parse_compound()?;
                if force_unmatchable {
                    compound.unmatchable = true;
                }
                if parts.len() >= MAX_SELECTOR_PARTS {
                    return None;
                }
                parts.push(SelectorPart {
                    combinator,
                    compound,
                });
            }
        }
    }

    if parts.is_empty() {
        return None;
    }

    let mut specificity = Specificity::ZERO;
    for part in &parts {
        specificity = specificity.saturating_add(part.compound.specificity());
    }

    Some(Selector { parts, specificity })
}

struct SelectorCursor<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> SelectorCursor<'a> {
    const fn new(src: &'a str) -> Self {
        Self { src, pos: 0 }
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn peek_char(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn advance_char(&mut self) -> Option<char> {
        let ch = self.peek_char()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn skip_whitespace(&mut self) -> bool {
        let start = self.pos;
        while let Some(ch) = self.peek_char() {
            if is_css_whitespace(ch) {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
        self.pos > start
    }

    fn read_ident(&mut self) -> Option<String> {
        let start = self.pos;
        let first = self.peek_char()?;
        if !is_ident_start(first) {
            return None;
        }
        self.pos += first.len_utf8();
        while let Some(ch) = self.peek_char() {
            if is_ident_continue(ch) {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
        Some(self.src[start..self.pos].to_string())
    }

    fn consume_balanced(&mut self, open: char, close: char) -> bool {
        if self.peek_char() != Some(open) {
            return false;
        }
        self.advance_char();
        let mut depth = 1usize;
        let mut quote: Option<char> = None;
        while let Some(ch) = self.advance_char() {
            if let Some(q) = quote {
                if ch == '\\' {
                    let _ = self.advance_char();
                } else if ch == q {
                    quote = None;
                }
                continue;
            }
            if ch == '\'' || ch == '"' {
                quote = Some(ch);
            } else if ch == open {
                depth += 1;
            } else if ch == close {
                depth -= 1;
                if depth == 0 {
                    return true;
                }
            }
        }
        false
    }

    fn parse_compound(&mut self) -> Option<CompoundSelector> {
        let mut compound = CompoundSelector::default();
        let mut has_part = false;

        if let Some(ch) = self.peek_char() {
            if ch == '*' {
                self.advance_char();
                compound.universal = true;
                has_part = true;
            } else if is_ident_start(ch) {
                let tag = self.read_ident()?;
                compound.tag = Some(tag.to_ascii_lowercase());
                has_part = true;
            }
        }

        while let Some(ch) = self.peek_char() {
            if is_css_whitespace(ch) || matches!(ch, '>' | '+' | '~') {
                break;
            }
            match ch {
                '#' => {
                    self.advance_char();
                    let id = self.read_ident()?;
                    compound.ids.push(id);
                    has_part = true;
                }
                '.' => {
                    self.advance_char();
                    let class = self.read_ident()?;
                    compound.classes.push(class);
                    has_part = true;
                }
                ':' => {
                    self.advance_char();
                    let is_pseudo_element = self.peek_char() == Some(':');
                    if is_pseudo_element {
                        self.advance_char();
                    }
                    let name = self.read_ident()?;
                    let has_parens = self.peek_char() == Some('(');
                    if has_parens && !self.consume_balanced('(', ')') {
                        return None;
                    }
                    if !is_pseudo_element && !has_parens && name.eq_ignore_ascii_case("root") {
                        compound.is_root = true;
                    } else {
                        compound.unmatchable = true;
                    }
                    has_part = true;
                }
                '[' => {
                    if !self.consume_balanced('[', ']') {
                        return None;
                    }
                    compound.unmatchable = true;
                    has_part = true;
                }
                _ => return None,
            }
        }

        if has_part {
            Some(compound)
        } else {
            None
        }
    }
}

fn split_top_level_commas(input: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for (idx, ch) in input.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => quote = Some(ch),
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            ',' if paren_depth == 0 && bracket_depth == 0 => {
                parts.push(&input[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(&input[start..]);
    parts
}

const fn is_css_whitespace(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

const fn is_ident_start(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_' || ch == '-' || !ch.is_ascii()
}

const fn is_ident_continue(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' || !ch.is_ascii()
}

fn parent_element<D: DomView>(dom: &D, id: D::Id) -> Option<D::Id> {
    let parent = dom.parent(id)?;
    if dom.is_element(parent) {
        Some(parent)
    } else {
        None
    }
}

fn matches_compound<D: DomView>(dom: &D, id: D::Id, compound: &CompoundSelector) -> bool {
    if compound.unmatchable || !dom.is_element(id) {
        return false;
    }
    if compound.is_root {
        let is_doc_root = match dom.parent(id) {
            Some(p) => dom.is_document(p),
            None => true,
        };
        if !is_doc_root {
            return false;
        }
    }
    if let Some(ref tag) = compound.tag {
        let Some(actual_tag) = dom.tag_name(id) else {
            return false;
        };
        if !actual_tag.eq_ignore_ascii_case(tag) {
            return false;
        }
    }
    if !compound.ids.is_empty() {
        let Some(actual_id) = dom.element_id(id) else {
            return false;
        };
        for expected_id in &compound.ids {
            if actual_id != expected_id {
                return false;
            }
        }
    }
    for class in &compound.classes {
        if !dom.has_class(id, class) {
            return false;
        }
    }
    true
}

fn matches_at<D: DomView>(
    dom: &D,
    id: D::Id,
    parts: &[SelectorPart],
    idx: usize,
    depth_budget: usize,
) -> bool {
    if depth_budget == 0 {
        return false;
    }
    if !matches_compound(dom, id, &parts[idx].compound) {
        return false;
    }
    if idx == 0 {
        return true;
    }
    match parts[idx].combinator {
        None => false,
        Some(Combinator::Child) => {
            let Some(parent) = parent_element(dom, id) else {
                return false;
            };
            matches_at(dom, parent, parts, idx - 1, depth_budget - 1)
        }
        Some(Combinator::Descendant) => {
            let mut curr = parent_element(dom, id);
            let mut rem = depth_budget - 1;
            while let Some(anc) = curr {
                if rem == 0 {
                    return false;
                }
                if matches_at(dom, anc, parts, idx - 1, rem) {
                    return true;
                }
                curr = parent_element(dom, anc);
                rem -= 1;
            }
            false
        }
    }
}

#[cfg(test)]
pub(crate) mod test_dom {
    use super::DomView;

    #[derive(Debug, Clone)]
    pub(crate) enum MockKind {
        Document,
        Element {
            tag: String,
            id: Option<String>,
            classes: Vec<String>,
            inline_style: Option<String>,
        },
        Text,
    }

    #[derive(Debug, Clone)]
    pub(crate) struct MockNode {
        pub kind: MockKind,
        pub parent: Option<usize>,
        pub children: Vec<usize>,
        pub depth: u16,
    }

    #[derive(Debug, Clone)]
    pub(crate) struct MockDom {
        pub nodes: Vec<MockNode>,
    }

    impl MockDom {
        pub(crate) fn new() -> Self {
            Self {
                nodes: vec![MockNode {
                    kind: MockKind::Document,
                    parent: None,
                    children: Vec::new(),
                    depth: 0,
                }],
            }
        }

        pub(crate) fn add_element(
            &mut self,
            parent: usize,
            tag: &str,
            id: Option<&str>,
            classes: &[&str],
            inline_style: Option<&str>,
        ) -> usize {
            let idx = self.nodes.len();
            let depth = self.nodes[parent].depth.saturating_add(1);
            self.nodes.push(MockNode {
                kind: MockKind::Element {
                    tag: tag.to_string(),
                    id: id.map(str::to_string),
                    classes: classes.iter().map(|s| (*s).to_string()).collect(),
                    inline_style: inline_style.map(str::to_string),
                },
                parent: Some(parent),
                children: Vec::new(),
                depth,
            });
            self.nodes[parent].children.push(idx);
            idx
        }

        pub(crate) fn add_text(&mut self, parent: usize) -> usize {
            let idx = self.nodes.len();
            let depth = self.nodes[parent].depth.saturating_add(1);
            self.nodes.push(MockNode {
                kind: MockKind::Text,
                parent: Some(parent),
                children: Vec::new(),
                depth,
            });
            self.nodes[parent].children.push(idx);
            idx
        }

        fn collect_descendants(&self, node: usize, out: &mut Vec<usize>) {
            for &child in &self.nodes[node].children {
                out.push(child);
                self.collect_descendants(child, out);
            }
        }
    }

    impl DomView for MockDom {
        type Id = usize;

        fn root(&self) -> usize {
            0
        }

        fn node_count(&self) -> usize {
            self.nodes.len()
        }

        fn index(id: usize) -> usize {
            id
        }

        fn is_document(&self, id: usize) -> bool {
            matches!(
                self.nodes.get(id).map(|n| &n.kind),
                Some(MockKind::Document)
            )
        }

        fn is_element(&self, id: usize) -> bool {
            matches!(
                self.nodes.get(id).map(|n| &n.kind),
                Some(MockKind::Element { .. })
            )
        }

        fn is_text(&self, id: usize) -> bool {
            matches!(self.nodes.get(id).map(|n| &n.kind), Some(MockKind::Text))
        }

        fn parent(&self, id: usize) -> Option<usize> {
            self.nodes.get(id).and_then(|n| n.parent)
        }

        fn depth(&self, id: usize) -> u16 {
            self.nodes.get(id).map_or(0, |n| n.depth)
        }

        fn tag_name(&self, id: usize) -> Option<&str> {
            match self.nodes.get(id).map(|n| &n.kind) {
                Some(MockKind::Element { tag, .. }) => Some(tag.as_str()),
                _ => None,
            }
        }

        fn element_id(&self, id: usize) -> Option<&str> {
            match self.nodes.get(id).map(|n| &n.kind) {
                Some(MockKind::Element { id, .. }) => id.as_deref(),
                _ => None,
            }
        }

        fn has_class(&self, id: usize, class_name: &str) -> bool {
            match self.nodes.get(id).map(|n| &n.kind) {
                Some(MockKind::Element { classes, .. }) => classes.iter().any(|c| c == class_name),
                _ => false,
            }
        }

        fn inline_style(&self, id: usize) -> Option<&str> {
            match self.nodes.get(id).map(|n| &n.kind) {
                Some(MockKind::Element { inline_style, .. }) => inline_style.as_deref(),
                _ => None,
            }
        }

        fn descendants(&self, root: usize) -> Vec<usize> {
            let mut out = Vec::new();
            self.collect_descendants(root, &mut out);
            out
        }
    }
}

#[cfg(test)]
mod tests {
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
        // Unsupported pseudo-classes must never match the element.
        assert!(!parse_selector("p:hover").unwrap().matches_view(&dom, p));
        // Text nodes must never match element selectors.
        assert!(!parse_selector("*").unwrap().matches_view(&dom, text));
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
}
