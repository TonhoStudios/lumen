#![forbid(unsafe_code)]

//! CSS selector AST, parser, specificity calculation, and DOM matching.

use lumen_dom::{Document, NodeId, NodeKind};
use lumen_error::{ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, BudgetCounter, LimitKind, LimitViolation, ResourceLimits};

use crate::types::Specificity;

mod functions;
mod matching;
mod parse;

use matching::Matcher;
pub(crate) use parse::split_top_level_commas;
pub use parse::{parse_selector, parse_selector_list};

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
    fn classes(&self, id: Self::Id) -> &[String];
    fn inline_style(&self, id: Self::Id) -> Option<&str>;
    fn descendants(&self, root: Self::Id) -> Vec<Self::Id>;
    fn first_child_node(&self, id: Self::Id) -> Option<Self::Id>;
    fn prev_sibling_element(&self, id: Self::Id) -> Option<Self::Id>;
    fn next_sibling_element(&self, id: Self::Id) -> Option<Self::Id>;
    fn has_element_or_nonempty_text_children(&self, id: Self::Id) -> bool;
    fn attr_value(&self, id: Self::Id, name: &str) -> Option<&str>;
    /// Calls `visit` with the name of each attribute of the element `id`.
    fn for_each_attr_name(&self, id: Self::Id, visit: &mut dyn FnMut(&str));
    /// Index of the shadow root whose tree holds `id`; `None` in the document tree.
    fn style_scope(&self, _id: Self::Id) -> Option<usize> {
        None
    }
    /// Index of the shadow root attached to `id`, when `id` is a shadow host.
    fn hosted_scope(&self, _id: Self::Id) -> Option<usize> {
        None
    }
    /// Index of the shadow root of the host whose light child `id` is.
    fn slotting_scope(&self, _id: Self::Id) -> Option<usize> {
        None
    }
    /// The slot that shows `id`, a light child of a shadow host.
    fn assigned_slot(&self, _id: Self::Id) -> Option<Self::Id> {
        None
    }
    /// The host of the shadow tree that holds `id`; `None` in the document tree.
    fn shadow_host_of(&self, _id: Self::Id) -> Option<Self::Id> {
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

    fn classes(&self, id: NodeId) -> &[String] {
        match self.node(id).map(|n| &n.kind) {
            Some(NodeKind::Element(el)) => &el.classes,
            _ => &[],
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

    fn slotting_scope(&self, id: NodeId) -> Option<usize> {
        if !self.has_shadow_roots() {
            return None;
        }
        let parent = self.node(id)?.parent?;
        self.shadow_root(parent).map(|root| root.0 as usize)
    }

    fn assigned_slot(&self, id: NodeId) -> Option<NodeId> {
        Document::assigned_slot(self, id)
    }

    fn shadow_host_of(&self, id: NodeId) -> Option<NodeId> {
        self.shadow_host(Document::style_scope(self, id)?)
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

    fn for_each_attr_name(&self, id: NodeId, visit: &mut dyn FnMut(&str)) {
        if let Some(NodeKind::Element(el)) = self.node(id).map(|n| &n.kind) {
            for attr in &el.attributes {
                visit(self.interner().resolve(attr.name));
            }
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
    /// `[lang|="en"]`: the value, alone or followed by `-`.
    DashMatch,
    Prefix,
    Suffix,
    Substring,
}

/// How the letters of an attribute selector's value are compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttributeCase {
    /// As HTML says for the attribute.
    Default,
    /// The `i` flag.
    Ignore,
    /// The `s` flag.
    Keep,
}

/// Parsed CSS attribute selector (`[attr]`, `[attr="val"]`, `[attr*=val]`, etc.).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributeSelector {
    pub name: String,
    pub op: AttributeMatchOp,
    pub value: String,
    pub case: AttributeCase,
}

/// `:nth-child(An+B of S)` and its relatives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nth {
    pub a: i32,
    pub b: i32,
    /// Count only siblings with the same tag (`:nth-of-type`).
    pub of_type: bool,
    /// Count from the last sibling (`:nth-last-child`).
    pub from_end: bool,
    /// Count only siblings that match one of these; every sibling when empty.
    pub of: Vec<Selector>,
}

/// Supported CSS pseudo-classes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PseudoClass {
    FirstChild,
    LastChild,
    OnlyChild,
    Empty,
    /// `:focus` and `:focus-visible`: Lumen draws the focus of every input method.
    Focus,
    FocusWithin,
    Hover,
    Active,
    Checked,
    Disabled,
    Enabled,
    Required,
    Optional,
    ReadOnly,
    ReadWrite,
    PlaceholderShown,
    Valid,
    Invalid,
    Open,
    /// `:scope`: the element a query starts from, or the root of the document.
    Scope,
    /// A state no element of Lumen is ever in (`:visited`, `:fullscreen`).
    Never,
    /// A state every element is in (`:defined`).
    Always,
    /// The element a relative selector inside `:has()` starts from.
    Anchor,
    Lang(Vec<String>),
    Dir {
        rtl: bool,
    },
    /// `:link` and `:any-link`: an `a`, `area` or `link` element with an `href`. Lumen keeps no
    /// browsing history, so every link is unvisited and `:visited` never matches.
    AnyLink,
    Nth(Box<Nth>),
    Not(Vec<Selector>),
    Is(Vec<Selector>),
    /// `:is()` without specificity.
    Where(Vec<Selector>),
    /// `:has()`: each selector starts with a [`PseudoClass::Anchor`] part.
    Has(Vec<Selector>),
    /// `:host` (empty list) or `:host(<selector>)`: the shadow host, seen from its shadow tree.
    Host(Vec<Selector>),
    /// `:host-context(<selector>)`: the host, when it or an ancestor matches.
    HostContext(Vec<Selector>),
}

impl PseudoClass {
    /// The selectors inside a functional pseudo-class.
    #[must_use]
    pub fn inner(&self) -> &[Selector] {
        match self {
            Self::Not(list)
            | Self::Is(list)
            | Self::Where(list)
            | Self::Has(list)
            | Self::Host(list)
            | Self::HostContext(list) => list,
            Self::Nth(nth) => &nth.of,
            _ => &[],
        }
    }
}

/// Which elements the rules of a sheet pick with a selector, seen from the sheet's own tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectorTarget {
    /// Elements of the tree.
    Tree,
    /// The shadow host (`:host`).
    Host,
    /// Light children of the host shown in a slot (`::slotted()`).
    Slotted,
    /// Elements in the shadow trees of hosts of the tree (`::part()`).
    Part,
}

/// Supported CSS pseudo-elements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PseudoElement {
    Before,
    After,
    /// The hint text of an empty text field.
    Placeholder,
}

/// Interactive DOM state used when matching dynamic pseudo-classes (`:focus`, `:hover`, `:active`, `:checked`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InteractionState {
    pub focused_node: Option<NodeId>,
    pub hovered_node: Option<NodeId>,
    pub active_node: Option<NodeId>,
    pub active_checked: Vec<NodeId>,
    pub active_unchecked: Vec<NodeId>,
    /// The viewport that `vw`, `vh`, `vmin` and `vmax` lengths measure.
    pub viewport: crate::types::MediaContext,
    /// The query containers of the document as the last layout sized them, which
    /// `@container` rules test.
    pub containers: crate::container::ContainerSizes,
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
    /// `::slotted(<selectors>)`: the compound then describes the slot.
    pub slotted: Option<Vec<Selector>>,
    /// `::part(<names>)`: the compound then describes the shadow host, and the element is the
    /// one of its shadow tree whose `part` attribute holds every name.
    pub part: Option<Vec<String>>,
    /// The pseudo-classes written after `::part()` (`::part(tab):hover`), which the part
    /// element itself must match.
    pub part_states: Option<Box<CompoundSelector>>,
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
        let tag_count = u16::from(self.tag.is_some())
            .saturating_add(u16::from(self.pseudo_element.is_some()))
            .saturating_add(u16::from(self.part.is_some()));
        let mut total = Specificity::new(id_count, class_count, tag_count);
        if let Some(states) = &self.part_states {
            total = total.saturating_add(states.specificity());
        }
        if let Some(list) = &self.slotted {
            total = total
                .saturating_add(Specificity::new(0, 0, 1))
                .saturating_add(most_specific(list));
        }
        for pseudo in &self.pseudo_classes {
            let p_spec = match pseudo {
                PseudoClass::Where(_) | PseudoClass::Anchor => Specificity::ZERO,
                PseudoClass::Not(list) | PseudoClass::Is(list) | PseudoClass::Has(list) => {
                    most_specific(list)
                }
                // `:host(...)` and `:nth-child(... of S)` count themselves too.
                _ => Specificity::new(0, 1, 0).saturating_add(most_specific(pseudo.inner())),
            };
            total = total.saturating_add(p_spec);
        }
        total
    }
}

fn most_specific(list: &[Selector]) -> Specificity {
    list.iter()
        .map(Selector::specificity)
        .max()
        .unwrap_or(Specificity::ZERO)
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

    /// The selector made of one pseudo-class.
    fn from_pseudo_class(pseudo: PseudoClass) -> Self {
        let compound = CompoundSelector {
            pseudo_classes: vec![pseudo],
            ..CompoundSelector::default()
        };
        Self {
            specificity: compound.specificity(),
            parts: vec![SelectorPart {
                combinator: None,
                compound,
            }],
            pseudo_element: None,
        }
    }

    /// Which elements this selector picks: only `:host` and `::slotted()` selectors of a shadow
    /// tree's sheets reach outside it.
    #[must_use]
    pub fn target(&self) -> SelectorTarget {
        let Some(last) = self.parts.last() else {
            return SelectorTarget::Tree;
        };
        let is_host = |p: &PseudoClass| match p {
            PseudoClass::Host(_) | PseudoClass::HostContext(_) => true,
            PseudoClass::Is(list) | PseudoClass::Where(list) => {
                !list.is_empty() && list.iter().all(|s| s.target() == SelectorTarget::Host)
            }
            _ => false,
        };
        if last.compound.slotted.is_some() {
            SelectorTarget::Slotted
        } else if last.compound.part.is_some() {
            SelectorTarget::Part
        } else if last.compound.pseudo_classes.iter().any(is_host) {
            SelectorTarget::Host
        } else {
            SelectorTarget::Tree
        }
    }

    /// Returns `true` if `node_id` matches this selector in a query on `scope`
    /// (`scope.querySelector(...)`), which `:scope` stands for.
    #[must_use]
    pub fn matches_in_scope(&self, doc: &Document, node_id: NodeId, scope: NodeId) -> bool {
        let state = InteractionState::default();
        self.pseudo_element.is_none()
            && Matcher::new(doc, &state, doc.tag_name(scope).map(|_| scope)).matches(node_id, self)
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
        Matcher::new(dom, state, None).matches(node_id, self)
    }

    /// For a `::part()` selector that matches `node_id`, the shadow host the rest of the
    /// selector matched, through the `exportparts` of the hosts in between; only hosts that
    /// `accept` takes count.
    pub(crate) fn part_host_view<D: DomView>(
        &self,
        dom: &D,
        node_id: D::Id,
        state: &InteractionState,
        accept: impl Fn(D::Id) -> bool,
    ) -> Option<D::Id> {
        Matcher::new(dom, state, None).part_host(node_id, self, accept)
    }
}

#[cfg(test)]
pub(crate) mod test_dom;
#[cfg(test)]
mod tests;
