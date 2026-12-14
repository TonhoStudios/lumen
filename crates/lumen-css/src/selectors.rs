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
    /// Nodes in use, which `max_dom_nodes` bounds; `node_count` also counts freed slots.
    fn live_node_count(&self) -> usize {
        self.node_count()
    }
    fn index(id: Self::Id) -> usize;
    fn resolve_node_id(&self, id: NodeId) -> Option<Self::Id>;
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
    fn first_child_node(&self, id: Self::Id) -> Option<Self::Id>;
    fn prev_sibling_element(&self, id: Self::Id) -> Option<Self::Id>;
    fn next_sibling_element(&self, id: Self::Id) -> Option<Self::Id>;
    fn has_element_or_nonempty_text_children(&self, id: Self::Id) -> bool;
    fn attr_value(&self, id: Self::Id, name: &str) -> Option<&str>;
    /// Index of the shadow root whose tree holds `id`; `None` in the document tree.
    fn style_scope(&self, _id: Self::Id) -> Option<usize> {
        None
    }
    /// Index of the shadow root attached to `id`, when `id` is a shadow host.
    fn hosted_scope(&self, _id: Self::Id) -> Option<usize> {
        None
    }
}

impl DomView for Document {
    type Id = NodeId;

    fn root(&self) -> NodeId {
        Document::root(self)
    }

    fn node_count(&self) -> usize {
        Document::node_count(self)
    }

    fn live_node_count(&self) -> usize {
        Document::live_node_count(self)
    }

    fn index(id: NodeId) -> usize {
        id.0 as usize
    }

    fn resolve_node_id(&self, id: NodeId) -> Option<NodeId> {
        self.node(id).map(|_| id)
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

    // Styles follow the composed tree: the top level nodes of a shadow tree have the host as
    // parent, for inheritance, ancestor combinators and `:hover` on ancestors.
    fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.composed_parent(id)
    }

    fn depth(&self, id: NodeId) -> u16 {
        if self.has_shadow_roots() {
            self.composed_depth(id)
        } else {
            self.node(id).map_or(0, |n| n.depth)
        }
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
        if self.has_shadow_roots() {
            self.composed_descendants(root)
        } else {
            Document::descendants(self, root)
        }
    }

    fn style_scope(&self, id: NodeId) -> Option<usize> {
        Document::style_scope(self, id).map(|root| root.0 as usize)
    }

    fn hosted_scope(&self, id: NodeId) -> Option<usize> {
        self.shadow_root(id).map(|root| root.0 as usize)
    }

    fn first_child_node(&self, id: NodeId) -> Option<NodeId> {
        self.node(id).and_then(|n| n.first_child)
    }

    fn prev_sibling_element(&self, id: NodeId) -> Option<NodeId> {
        let mut cursor = self.node(id).and_then(|n| n.prev_sibling);
        let max_steps = self.node_count();
        let mut guard = 0usize;
        while let Some(sib) = cursor {
            if guard >= max_steps {
                break;
            }
            guard += 1;
            if self.is_element(sib) {
                return Some(sib);
            }
            cursor = self.node(sib).and_then(|n| n.prev_sibling);
        }
        None
    }

    fn next_sibling_element(&self, id: NodeId) -> Option<NodeId> {
        let mut cursor = self.node(id).and_then(|n| n.next_sibling);
        let max_steps = self.node_count();
        let mut guard = 0usize;
        while let Some(sib) = cursor {
            if guard >= max_steps {
                break;
            }
            guard += 1;
            if self.is_element(sib) {
                return Some(sib);
            }
            cursor = self.node(sib).and_then(|n| n.next_sibling);
        }
        None
    }

    fn has_element_or_nonempty_text_children(&self, id: NodeId) -> bool {
        let mut cursor = self.first_child_node(id);
        let max_steps = self.node_count();
        let mut guard = 0usize;
        while let Some(child_id) = cursor {
            if guard >= max_steps {
                break;
            }
            guard += 1;
            let Some(node) = self.node(child_id) else {
                break;
            };
            match &node.kind {
                NodeKind::Element(_) => return true,
                NodeKind::Text(text) if !text.is_empty() => return true,
                _ => {}
            }
            cursor = node.next_sibling;
        }
        false
    }

    fn attr_value(&self, id: NodeId, name: &str) -> Option<&str> {
        match self.node(id).map(|n| &n.kind) {
            Some(NodeKind::Element(el)) => el.attr_value(self.interner(), name),
            _ => None,
        }
    }
}

/// Combinator linking two compound selectors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Combinator {
    /// Whitespace descendant combinator (`A B`).
    Descendant,
    /// Direct child combinator (`A > B`).
    Child,
    /// Immediately preceding element sibling combinator (`A + B`).
    NextSibling,
    /// Any earlier element sibling combinator (`A ~ B`).
    SubsequentSibling,
}

/// Match operator for a CSS attribute selector (`[attr op value]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttributeMatchOp {
    Presence,
    Exact,
    WhitespaceWord,
    Prefix,
    Suffix,
    Substring,
}

/// Parsed CSS attribute selector (`[attr]`, `[attr="val"]`, `[attr*=val]`, etc.).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributeSelector {
    pub name: String,
    pub op: AttributeMatchOp,
    pub value: String,
}

/// Supported CSS pseudo-classes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PseudoClass {
    FirstChild,
    LastChild,
    OnlyChild,
    Empty,
    Focus,
    Hover,
    Active,
    Checked,
    Disabled,
    /// `:link` and `:any-link`: an `a`, `area` or `link` element with an `href`. Lumen keeps no
    /// browsing history, so every link is unvisited and `:visited` never matches.
    AnyLink,
    NthChild {
        a: i32,
        b: i32,
    },
    Not(Vec<Selector>),
    Is(Vec<Selector>),
    /// `:host` (empty list) or `:host(<selector>)`: the shadow host, seen from its shadow tree.
    Host(Vec<Selector>),
}

/// Supported CSS pseudo-elements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PseudoElement {
    Before,
    After,
}

/// Interactive DOM state used when matching dynamic pseudo-classes (`:focus`, `:hover`, `:active`, `:checked`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InteractionState {
    pub focused_node: Option<NodeId>,
    pub hovered_node: Option<NodeId>,
    pub active_node: Option<NodeId>,
    pub active_checked: Vec<NodeId>,
    pub active_unchecked: Vec<NodeId>,
}

impl InteractionState {
    /// Returns `true` if `id` is currently considered checked given interactive overrides and the
    /// HTML `checked` attribute.
    #[must_use]
    pub fn is_checked(&self, doc: &Document, id: NodeId) -> bool {
        self.is_checked_view(doc, id)
    }

    fn is_checked_view<D: DomView>(&self, dom: &D, id: D::Id) -> bool {
        if !dom.is_element(id) {
            return false;
        }
        let idx = D::index(id);
        if self.active_checked.iter().any(|n| n.0 as usize == idx) {
            return true;
        }
        if self.active_unchecked.iter().any(|n| n.0 as usize == idx) {
            return false;
        }
        dom.attr_value(id, "checked").is_some()
    }

    fn is_focused_view<D: DomView>(&self, dom: &D, id: D::Id) -> bool {
        let Some(focused) = self.focused_node else {
            return false;
        };
        dom.resolve_node_id(focused) == Some(id)
    }

    fn is_hovered_view<D: DomView>(&self, dom: &D, id: D::Id) -> bool {
        Self::matches_ancestor_target(dom, self.hovered_node, id)
    }

    fn is_active_view<D: DomView>(&self, dom: &D, id: D::Id) -> bool {
        Self::matches_ancestor_target(dom, self.active_node, id)
    }

    fn matches_ancestor_target<D: DomView>(dom: &D, target: Option<NodeId>, id: D::Id) -> bool {
        let Some(target_node) = target else {
            return false;
        };
        let mut curr = dom.resolve_node_id(target_node);
        let max_steps = dom.node_count().saturating_add(1);
        let mut guard = 0usize;
        while let Some(c) = curr {
            if c == id {
                return true;
            }
            guard += 1;
            if guard >= max_steps {
                break;
            }
            curr = dom.parent(c);
        }
        false
    }
}

/// A compound selector matching a single element (e.g. `div.card#hero`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CompoundSelector {
    pub universal: bool,
    pub tag: Option<String>,
    pub ids: Vec<String>,
    pub classes: Vec<String>,
    pub attributes: Vec<AttributeSelector>,
    pub pseudo_classes: Vec<PseudoClass>,
    pub pseudo_element: Option<PseudoElement>,
    pub is_root: bool,
    pub unmatchable: bool,
}

impl CompoundSelector {
    /// Computes the `(id, class, tag)` specificity contribution of this compound selector.
    #[must_use]
    pub fn specificity(&self) -> Specificity {
        let id_count = u16::try_from(self.ids.len()).unwrap_or(u16::MAX);
        let attr_count = u16::try_from(self.attributes.len()).unwrap_or(u16::MAX);
        let class_count = u16::try_from(self.classes.len())
            .unwrap_or(u16::MAX)
            .saturating_add(u16::from(self.is_root))
            .saturating_add(attr_count);
        let tag_count =
            u16::from(self.tag.is_some()).saturating_add(u16::from(self.pseudo_element.is_some()));
        let mut total = Specificity::new(id_count, class_count, tag_count);
        for pseudo in &self.pseudo_classes {
            let p_spec = match pseudo {
                PseudoClass::Not(list) | PseudoClass::Is(list) => list
                    .iter()
                    .map(Selector::specificity)
                    .max()
                    .unwrap_or(Specificity::ZERO),
                PseudoClass::Host(list) => Specificity::new(0, 1, 0).saturating_add(
                    list.iter()
                        .map(Selector::specificity)
                        .max()
                        .unwrap_or(Specificity::ZERO),
                ),
                _ => Specificity::new(0, 1, 0),
            };
            total = total.saturating_add(p_spec);
        }
        total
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
    pub pseudo_element: Option<PseudoElement>,
}

impl Selector {
    /// Returns the `(id, class, tag)` specificity of this selector.
    #[must_use]
    pub const fn specificity(&self) -> Specificity {
        self.specificity
    }

    /// Whether the element this selector picks is the shadow host (`:host`, `:host(...)`):
    /// only such selectors of a shadow tree's sheets reach the host.
    #[must_use]
    pub fn targets_host(&self) -> bool {
        self.parts.last().is_some_and(|part| {
            part.compound
                .pseudo_classes
                .iter()
                .any(|p| matches!(p, PseudoClass::Host(_)))
        })
    }

    /// Returns `true` if `node_id` in `doc` matches this selector under default interaction state.
    #[must_use]
    pub fn matches(&self, doc: &Document, node_id: NodeId) -> bool {
        self.matches_with_state(doc, node_id, &InteractionState::default())
    }

    /// Returns `true` if `node_id` in `doc` matches this selector under `state`.
    #[must_use]
    pub fn matches_with_state(
        &self,
        doc: &Document,
        node_id: NodeId,
        state: &InteractionState,
    ) -> bool {
        self.matches_view_with_state(doc, node_id, state)
    }

    #[allow(dead_code)]
    pub(crate) fn matches_view<D: DomView>(&self, dom: &D, node_id: D::Id) -> bool {
        self.matches_view_with_state(dom, node_id, &InteractionState::default())
    }

    pub(crate) fn matches_view_with_state<D: DomView>(
        &self,
        dom: &D,
        node_id: D::Id,
        state: &InteractionState,
    ) -> bool {
        if self.pseudo_element.is_some() {
            return false;
        }
        self.matches_element_ignoring_pseudo_view(dom, node_id, state)
    }

    pub(crate) fn matches_element_ignoring_pseudo_view<D: DomView>(
        &self,
        dom: &D,
        node_id: D::Id,
        state: &InteractionState,
    ) -> bool {
        let Some(last_idx) = self.parts.len().checked_sub(1) else {
            return false;
        };
        let depth_budget = dom.node_count().saturating_add(1);
        matches_at(dom, node_id, &self.parts, last_idx, depth_budget, state)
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
    parse_selector_list_with_depth(input, limits, 0)
}

fn parse_selector_list_with_depth(
    input: &str,
    limits: &ResourceLimits,
    nesting_depth: usize,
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
        if let Some(sel) = parse_selector_with_depth(trimmed, limits, nesting_depth)? {
            selectors.push(sel);
        }
    }

    Ok(selectors)
}

/// Parses a single complex CSS selector. Returns `None` for syntactically invalid selectors.
#[must_use]
pub fn parse_selector(input: &str) -> Option<Selector> {
    parse_selector_with_depth(input, &ResourceLimits::default(), 0)
        .ok()
        .flatten()
}

fn parse_selector_with_depth(
    input: &str,
    limits: &ResourceLimits,
    nesting_depth: usize,
) -> Result<Option<Selector>, LumenError> {
    let s = input.trim();
    if s.is_empty() {
        return Ok(None);
    }

    let mut cursor = SelectorCursor::new(s);
    let mut parts: Vec<SelectorPart> = Vec::new();
    let mut pending_combinator: Option<Combinator> = None;

    loop {
        let had_ws = cursor.skip_whitespace();
        let Some(ch) = cursor.peek_char() else {
            if pending_combinator.is_some() {
                return Ok(None);
            }
            break;
        };

        match ch {
            '>' => {
                if parts.is_empty() || pending_combinator.is_some() {
                    return Ok(None);
                }
                cursor.advance_char();
                pending_combinator = Some(Combinator::Child);
            }
            '+' => {
                if parts.is_empty() || pending_combinator.is_some() {
                    return Ok(None);
                }
                cursor.advance_char();
                pending_combinator = Some(Combinator::NextSibling);
            }
            '~' => {
                if parts.is_empty() || pending_combinator.is_some() {
                    return Ok(None);
                }
                cursor.advance_char();
                pending_combinator = Some(Combinator::SubsequentSibling);
            }
            _ => {
                let combinator = if parts.is_empty() {
                    None
                } else if let Some(comb) = pending_combinator.take() {
                    Some(comb)
                } else if had_ws {
                    Some(Combinator::Descendant)
                } else {
                    return Ok(None);
                };

                let Some(compound) = cursor.parse_compound(limits, nesting_depth)? else {
                    return Ok(None);
                };
                if parts.len() >= MAX_SELECTOR_PARTS {
                    return Ok(None);
                }
                parts.push(SelectorPart {
                    combinator,
                    compound,
                });
            }
        }
    }

    if parts.is_empty() {
        return Ok(None);
    }

    if parts[..parts.len().saturating_sub(1)]
        .iter()
        .any(|p| p.compound.pseudo_element.is_some())
    {
        return Ok(None);
    }

    let pseudo_element = parts.last().and_then(|p| p.compound.pseudo_element);
    let mut specificity = Specificity::ZERO;
    for part in &parts {
        specificity = specificity.saturating_add(part.compound.specificity());
    }

    Ok(Some(Selector {
        parts,
        specificity,
        pseudo_element,
    }))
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

    fn read_unquoted_attr_value(&mut self) -> Option<String> {
        let start = self.pos;
        while let Some(ch) = self.peek_char() {
            if is_ident_continue(ch) {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
        if self.pos == start {
            None
        } else {
            Some(self.src[start..self.pos].to_string())
        }
    }

    fn read_quoted_string(&mut self) -> Option<String> {
        let quote = self.advance_char()?;
        if quote != '"' && quote != '\'' {
            return None;
        }
        let mut out = String::new();
        while let Some(ch) = self.advance_char() {
            if ch == quote {
                return Some(out);
            }
            if ch == '\\' {
                let escaped = self.advance_char()?;
                out.push(escaped);
            } else {
                out.push(ch);
            }
        }
        None
    }

    fn consume_to_closing_bracket(&mut self) -> bool {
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
            } else if ch == ']' {
                return true;
            }
        }
        false
    }

    fn parse_attribute_selector(&mut self, compound: &mut CompoundSelector) -> Option<()> {
        if self.advance_char() != Some('[') {
            return None;
        }
        self.skip_whitespace();
        let name = self.read_ident()?.to_ascii_lowercase();
        self.skip_whitespace();

        let op = match self.peek_char()? {
            ']' => {
                self.advance_char();
                compound.attributes.push(AttributeSelector {
                    name,
                    op: AttributeMatchOp::Presence,
                    value: String::new(),
                });
                return Some(());
            }
            '=' => {
                self.advance_char();
                AttributeMatchOp::Exact
            }
            '~' => {
                self.advance_char();
                if self.advance_char() != Some('=') {
                    return None;
                }
                AttributeMatchOp::WhitespaceWord
            }
            '^' => {
                self.advance_char();
                if self.advance_char() != Some('=') {
                    return None;
                }
                AttributeMatchOp::Prefix
            }
            '$' => {
                self.advance_char();
                if self.advance_char() != Some('=') {
                    return None;
                }
                AttributeMatchOp::Suffix
            }
            '*' => {
                self.advance_char();
                if self.advance_char() != Some('=') {
                    return None;
                }
                AttributeMatchOp::Substring
            }
            '|' => {
                self.advance_char();
                if self.advance_char() != Some('=') {
                    return None;
                }
                if !self.consume_to_closing_bracket() {
                    return None;
                }
                compound.unmatchable = true;
                return Some(());
            }
            _ => return None,
        };

        self.skip_whitespace();
        let value = match self.peek_char()? {
            '"' | '\'' => self.read_quoted_string()?,
            _ => self.read_unquoted_attr_value()?,
        };
        self.skip_whitespace();
        if self.advance_char() != Some(']') {
            return None;
        }

        compound
            .attributes
            .push(AttributeSelector { name, op, value });
        Some(())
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

    fn read_balanced_parens(&mut self) -> Option<&'a str> {
        if self.peek_char() != Some('(') {
            return None;
        }
        let inner_start = self.pos + 1;
        if !self.consume_balanced('(', ')') {
            return None;
        }
        Some(&self.src[inner_start..self.pos - 1])
    }

    fn parse_compound(
        &mut self,
        limits: &ResourceLimits,
        nesting_depth: usize,
    ) -> Result<Option<CompoundSelector>, LumenError> {
        let mut compound = CompoundSelector::default();
        let mut has_part = false;

        if let Some(ch) = self.peek_char() {
            if ch == '*' {
                self.advance_char();
                compound.universal = true;
                has_part = true;
            } else if is_ident_start(ch) {
                let Some(tag) = self.read_ident() else {
                    return Ok(None);
                };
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
                    let Some(id) = self.read_ident() else {
                        return Ok(None);
                    };
                    compound.ids.push(id);
                    has_part = true;
                }
                '.' => {
                    self.advance_char();
                    let Some(class) = self.read_ident() else {
                        return Ok(None);
                    };
                    compound.classes.push(class);
                    has_part = true;
                }
                ':' => {
                    self.advance_char();
                    let is_pseudo_element = self.peek_char() == Some(':');
                    if is_pseudo_element {
                        self.advance_char();
                    }
                    let Some(name) = self.read_ident() else {
                        return Ok(None);
                    };
                    let has_parens = self.peek_char() == Some('(');
                    if has_parens {
                        let Some(inner) = self.read_balanced_parens() else {
                            return Ok(None);
                        };
                        if is_pseudo_element {
                            compound.unmatchable = true;
                        } else {
                            match name.to_ascii_lowercase().as_str() {
                                "nth-child" => {
                                    let Some((a, b)) = parse_nth_child(inner) else {
                                        return Ok(None);
                                    };
                                    compound.pseudo_classes.push(PseudoClass::NthChild { a, b });
                                }
                                "not" => {
                                    let Some(list) = parse_nested_selector_list(
                                        inner,
                                        limits,
                                        nesting_depth,
                                        false,
                                    )?
                                    else {
                                        return Ok(None);
                                    };
                                    compound.pseudo_classes.push(PseudoClass::Not(list));
                                }
                                "is" => {
                                    let Some(list) = parse_nested_selector_list(
                                        inner,
                                        limits,
                                        nesting_depth,
                                        true,
                                    )?
                                    else {
                                        return Ok(None);
                                    };
                                    compound.pseudo_classes.push(PseudoClass::Is(list));
                                }
                                "host" => {
                                    let Some(list) = parse_nested_selector_list(
                                        inner,
                                        limits,
                                        nesting_depth,
                                        false,
                                    )?
                                    else {
                                        return Ok(None);
                                    };
                                    compound.pseudo_classes.push(PseudoClass::Host(list));
                                }
                                _ => compound.unmatchable = true,
                            }
                        }
                    } else {
                        match name.to_ascii_lowercase().as_str() {
                            "before" => {
                                if compound.pseudo_element.is_some() {
                                    compound.unmatchable = true;
                                } else {
                                    compound.pseudo_element = Some(PseudoElement::Before);
                                }
                            }
                            "after" => {
                                if compound.pseudo_element.is_some() {
                                    compound.unmatchable = true;
                                } else {
                                    compound.pseudo_element = Some(PseudoElement::After);
                                }
                            }
                            "root" if !is_pseudo_element => compound.is_root = true,
                            "host" if !is_pseudo_element => {
                                compound.pseudo_classes.push(PseudoClass::Host(Vec::new()))
                            }
                            "first-child" if !is_pseudo_element => {
                                compound.pseudo_classes.push(PseudoClass::FirstChild)
                            }
                            "last-child" if !is_pseudo_element => {
                                compound.pseudo_classes.push(PseudoClass::LastChild)
                            }
                            "only-child" if !is_pseudo_element => {
                                compound.pseudo_classes.push(PseudoClass::OnlyChild)
                            }
                            "empty" if !is_pseudo_element => {
                                compound.pseudo_classes.push(PseudoClass::Empty)
                            }
                            "focus" if !is_pseudo_element => {
                                compound.pseudo_classes.push(PseudoClass::Focus)
                            }
                            "hover" if !is_pseudo_element => {
                                compound.pseudo_classes.push(PseudoClass::Hover)
                            }
                            "active" if !is_pseudo_element => {
                                compound.pseudo_classes.push(PseudoClass::Active)
                            }
                            "checked" if !is_pseudo_element => {
                                compound.pseudo_classes.push(PseudoClass::Checked)
                            }
                            "disabled" if !is_pseudo_element => {
                                compound.pseudo_classes.push(PseudoClass::Disabled)
                            }
                            "link" | "any-link" if !is_pseudo_element => {
                                compound.pseudo_classes.push(PseudoClass::AnyLink)
                            }
                            _ => compound.unmatchable = true,
                        }
                    }
                    has_part = true;
                }
                '[' => {
                    if self.parse_attribute_selector(&mut compound).is_none() {
                        return Ok(None);
                    }
                    has_part = true;
                }
                _ => return Ok(None),
            }
        }

        if has_part {
            Ok(Some(compound))
        } else {
            Ok(None)
        }
    }
}

fn parse_nested_selector_list(
    inner: &str,
    limits: &ResourceLimits,
    nesting_depth: usize,
    forgiving: bool,
) -> Result<Option<Vec<Selector>>, LumenError> {
    let next_depth = nesting_depth.saturating_add(1);
    if let Err(v) = check_limit(
        LimitKind::SelectorNestingDepth,
        next_depth,
        limits.max_selector_nesting_depth,
    ) {
        return Err(limit_error(v));
    }
    if inner.trim().is_empty() {
        return Ok(None);
    }

    let raw_parts = split_top_level_commas(inner);
    let mut budget = BudgetCounter::new(LimitKind::SelectorsPerRule, limits.max_selectors_per_rule);
    let mut selectors = Vec::with_capacity(raw_parts.len());

    for raw in raw_parts {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            if forgiving {
                continue;
            }
            return Ok(None);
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
        match parse_selector_with_depth(trimmed, limits, next_depth)? {
            Some(sel) if sel.pseudo_element.is_none() => {
                let has_unmatchable = sel.parts.iter().any(|p| p.compound.unmatchable);
                if has_unmatchable && !forgiving {
                    return Ok(None);
                }
                if !has_unmatchable {
                    selectors.push(sel);
                }
            }
            _ => {
                if !forgiving {
                    return Ok(None);
                }
            }
        }
    }

    if !forgiving && selectors.is_empty() {
        return Ok(None);
    }
    Ok(Some(selectors))
}

fn parse_nth_child(input: &str) -> Option<(i32, i32)> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }
    if s.eq_ignore_ascii_case("odd") {
        return Some((2, 1));
    }
    if s.eq_ignore_ascii_case("even") {
        return Some((2, 0));
    }

    let n_pos = s.find(['n', 'N']);
    match n_pos {
        None => {
            let b = parse_signed_int_no_ws(s)?;
            Some((0, b))
        }
        Some(idx) => {
            let before_n = &s[..idx];
            let after_n = s[idx + 1..].trim();
            let a = match before_n {
                "" | "+" => 1,
                "-" => -1,
                _ => parse_signed_int_no_ws(before_n)?,
            };
            let b = if after_n.is_empty() {
                0
            } else {
                let mut chars = after_n.chars();
                let sign = match chars.next()? {
                    '+' => 1_i64,
                    '-' => -1_i64,
                    _ => return None,
                };
                let digits = chars.as_str().trim();
                if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                    return None;
                }
                let mag = digits.parse::<i64>().ok()?;
                i32::try_from(sign.checked_mul(mag)?).ok()?
            };
            Some((a, b))
        }
    }
}

fn parse_signed_int_no_ws(raw: &str) -> Option<i32> {
    if raw.is_empty() {
        return None;
    }
    let digits = raw.strip_prefix(['+', '-']).unwrap_or(raw);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    raw.parse::<i32>().ok()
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

fn matches_attribute<D: DomView>(dom: &D, id: D::Id, attr: &AttributeSelector) -> bool {
    let Some(actual) = dom.attr_value(id, &attr.name) else {
        return false;
    };
    match attr.op {
        AttributeMatchOp::Presence => true,
        AttributeMatchOp::Exact => actual == attr.value,
        AttributeMatchOp::WhitespaceWord => {
            !attr.value.is_empty()
                && !attr.value.chars().any(is_css_whitespace)
                && actual.split(is_css_whitespace).any(|w| w == attr.value)
        }
        AttributeMatchOp::Prefix => !attr.value.is_empty() && actual.starts_with(&attr.value),
        AttributeMatchOp::Suffix => !attr.value.is_empty() && actual.ends_with(&attr.value),
        AttributeMatchOp::Substring => !attr.value.is_empty() && actual.contains(&attr.value),
    }
}

fn element_child_index<D: DomView>(dom: &D, id: D::Id) -> Option<i64> {
    if !dom.is_element(id) || parent_element(dom, id).is_none() {
        return None;
    }
    let mut idx: i64 = 1;
    let mut curr = dom.prev_sibling_element(id);
    let max_steps = dom.node_count();
    let mut guard = 0usize;
    while let Some(prev) = curr {
        if guard >= max_steps {
            break;
        }
        guard += 1;
        idx = idx.saturating_add(1);
        curr = dom.prev_sibling_element(prev);
    }
    Some(idx)
}

const fn matches_an_plus_b(a: i32, b: i32, idx: i64) -> bool {
    if idx < 1 {
        return false;
    }
    let a = a as i64;
    let b = b as i64;
    let diff = idx - b;
    if a == 0 {
        diff == 0
    } else if a > 0 {
        diff >= 0 && diff % a == 0
    } else {
        diff <= 0 && (-diff) % (-a) == 0
    }
}

fn matches_pseudo<D: DomView>(
    dom: &D,
    id: D::Id,
    pseudo: &PseudoClass,
    state: &InteractionState,
) -> bool {
    match pseudo {
        PseudoClass::FirstChild => {
            parent_element(dom, id).is_some() && dom.prev_sibling_element(id).is_none()
        }
        PseudoClass::LastChild => {
            parent_element(dom, id).is_some() && dom.next_sibling_element(id).is_none()
        }
        PseudoClass::OnlyChild => {
            parent_element(dom, id).is_some()
                && dom.prev_sibling_element(id).is_none()
                && dom.next_sibling_element(id).is_none()
        }
        PseudoClass::Empty => !dom.has_element_or_nonempty_text_children(id),
        PseudoClass::Focus => state.is_focused_view(dom, id),
        PseudoClass::Hover => state.is_hovered_view(dom, id),
        PseudoClass::Active => state.is_active_view(dom, id),
        PseudoClass::Checked => state.is_checked_view(dom, id),
        PseudoClass::Disabled => dom.attr_value(id, "disabled").is_some(),
        PseudoClass::AnyLink => {
            dom.tag_name(id).is_some_and(|tag| {
                ["a", "area", "link"]
                    .iter()
                    .any(|t| tag.eq_ignore_ascii_case(t))
            }) && dom.attr_value(id, "href").is_some()
        }
        PseudoClass::NthChild { a, b } => {
            element_child_index(dom, id).is_some_and(|idx| matches_an_plus_b(*a, *b, idx))
        }
        PseudoClass::Not(list) => !list
            .iter()
            .any(|s| s.matches_view_with_state(dom, id, state)),
        PseudoClass::Is(list) => list
            .iter()
            .any(|s| s.matches_view_with_state(dom, id, state)),
        PseudoClass::Host(list) => {
            dom.hosted_scope(id).is_some()
                && (list.is_empty()
                    || list
                        .iter()
                        .any(|s| s.matches_view_with_state(dom, id, state)))
        }
    }
}

fn matches_compound<D: DomView>(
    dom: &D,
    id: D::Id,
    compound: &CompoundSelector,
    state: &InteractionState,
) -> bool {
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
    for attr in &compound.attributes {
        if !matches_attribute(dom, id, attr) {
            return false;
        }
    }
    for pseudo in &compound.pseudo_classes {
        if !matches_pseudo(dom, id, pseudo, state) {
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
    state: &InteractionState,
) -> bool {
    if depth_budget == 0 {
        return false;
    }
    if !matches_compound(dom, id, &parts[idx].compound, state) {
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
            matches_at(dom, parent, parts, idx - 1, depth_budget - 1, state)
        }
        Some(Combinator::Descendant) => {
            let mut curr = parent_element(dom, id);
            let mut rem = depth_budget - 1;
            while let Some(anc) = curr {
                if rem == 0 {
                    return false;
                }
                if matches_at(dom, anc, parts, idx - 1, rem, state) {
                    return true;
                }
                curr = parent_element(dom, anc);
                rem -= 1;
            }
            false
        }
        Some(Combinator::NextSibling) => {
            let Some(prev) = dom.prev_sibling_element(id) else {
                return false;
            };
            matches_at(dom, prev, parts, idx - 1, depth_budget - 1, state)
        }
        Some(Combinator::SubsequentSibling) => {
            let mut curr = dom.prev_sibling_element(id);
            let mut rem = depth_budget - 1;
            while let Some(sib) = curr {
                if rem == 0 {
                    return false;
                }
                if matches_at(dom, sib, parts, idx - 1, rem, state) {
                    return true;
                }
                curr = dom.prev_sibling_element(sib);
                rem -= 1;
            }
            false
        }
    }
}

#[cfg(test)]
pub(crate) mod test_dom {
    use super::DomView;
    use lumen_dom::NodeId;

    #[derive(Debug, Clone)]
    pub(crate) enum MockKind {
        Document,
        Element {
            tag: String,
            id: Option<String>,
            classes: Vec<String>,
            attributes: Vec<(String, String)>,
            inline_style: Option<String>,
        },
        Text(String),
        Comment,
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
            self.add_element_with_attrs(parent, tag, id, classes, &[], inline_style)
        }

        pub(crate) fn add_element_with_attrs(
            &mut self,
            parent: usize,
            tag: &str,
            id: Option<&str>,
            classes: &[&str],
            attributes: &[(&str, &str)],
            inline_style: Option<&str>,
        ) -> usize {
            let idx = self.nodes.len();
            let depth = self.nodes[parent].depth.saturating_add(1);
            self.nodes.push(MockNode {
                kind: MockKind::Element {
                    tag: tag.to_string(),
                    id: id.map(str::to_string),
                    classes: classes.iter().map(|s| (*s).to_string()).collect(),
                    attributes: attributes
                        .iter()
                        .map(|(k, v)| (k.to_ascii_lowercase(), (*v).to_string()))
                        .collect(),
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
            self.add_text_str(parent, "text")
        }

        pub(crate) fn add_text_str(&mut self, parent: usize, text: &str) -> usize {
            let idx = self.nodes.len();
            let depth = self.nodes[parent].depth.saturating_add(1);
            self.nodes.push(MockNode {
                kind: MockKind::Text(text.to_string()),
                parent: Some(parent),
                children: Vec::new(),
                depth,
            });
            self.nodes[parent].children.push(idx);
            idx
        }

        pub(crate) fn add_comment(&mut self, parent: usize) -> usize {
            let idx = self.nodes.len();
            let depth = self.nodes[parent].depth.saturating_add(1);
            self.nodes.push(MockNode {
                kind: MockKind::Comment,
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

        fn resolve_node_id(&self, id: NodeId) -> Option<usize> {
            let idx = id.0 as usize;
            if idx < self.nodes.len() {
                Some(idx)
            } else {
                None
            }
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
            matches!(self.nodes.get(id).map(|n| &n.kind), Some(MockKind::Text(_)))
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

        fn first_child_node(&self, id: usize) -> Option<usize> {
            self.nodes.get(id).and_then(|n| n.children.first().copied())
        }

        fn prev_sibling_element(&self, id: usize) -> Option<usize> {
            let parent = self.parent(id)?;
            let siblings = &self.nodes.get(parent)?.children;
            let pos = siblings.iter().position(|&c| c == id)?;
            siblings[..pos]
                .iter()
                .rev()
                .copied()
                .find(|&c| self.is_element(c))
        }

        fn next_sibling_element(&self, id: usize) -> Option<usize> {
            let parent = self.parent(id)?;
            let siblings = &self.nodes.get(parent)?.children;
            let pos = siblings.iter().position(|&c| c == id)?;
            siblings[pos + 1..]
                .iter()
                .copied()
                .find(|&c| self.is_element(c))
        }

        fn has_element_or_nonempty_text_children(&self, id: usize) -> bool {
            let Some(node) = self.nodes.get(id) else {
                return false;
            };
            node.children.iter().any(|&c| match &self.nodes[c].kind {
                MockKind::Element { .. } => true,
                MockKind::Text(t) => !t.is_empty(),
                MockKind::Comment | MockKind::Document => false,
            })
        }

        fn attr_value(&self, id: usize, name: &str) -> Option<&str> {
            match self.nodes.get(id).map(|n| &n.kind) {
                Some(MockKind::Element { attributes, .. }) => attributes
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(name))
                    .map(|(_, v)| v.as_str()),
                _ => None,
            }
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

        // Unsupported `[attr|=val]` keeps compound unmatchable without failing parse.
        let dash_sel = parse_selector("a[href|=https]").expect("dash-match parses");
        assert!(dash_sel.parts[0].compound.unmatchable);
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
        let not_attr_comma =
            parse_selector("a:not([title=\"a,b\"])").expect(":not with quoted comma");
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

        // `:not(...)` with an unsupported pseudo-class like `:has(...)` must be rejected
        // (unforgiving selector list), never inverted into a match.
        assert!(parse_selector("div:not(:has(+*))").is_none());
        let list = parse_selector_list("div:not(:has(+*)), h2", &limits).unwrap();
        assert_eq!(list.len(), 1);
        assert!(list[0].matches_view(&dom, heading));
    }
}
