#![forbid(unsafe_code)]

//! Arena-backed DOM tree representation and iterative traversal helpers.

use lumen_error::{ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};

use crate::interner::{Atom, StringInterner};

/// Arena index identifying a node within a [`Document`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub u32);

/// Normalized HTML element attribute storing an interned name and string value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attribute {
    pub name: Atom,
    pub value: String,
}

/// Element-specific metadata attached to [`NodeKind::Element`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementData {
    pub tag_name: Atom,
    pub id: Option<String>,
    pub classes: Vec<String>,
    pub attributes: Vec<Attribute>,
    pub inline_style: Option<String>,
}

impl ElementData {
    /// Returns `true` if `class_name` is present in the element's `class` token list.
    #[must_use]
    pub fn has_class(&self, class_name: &str) -> bool {
        !class_name.is_empty() && self.classes.iter().any(|c| c == class_name)
    }

    /// Looks up the value of attribute `name` (ASCII case-insensitive).
    #[must_use]
    pub fn attr_value(&self, interner: &StringInterner, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|attr| interner.resolve(attr.name).eq_ignore_ascii_case(name))
            .map(|attr| attr.value.as_str())
    }
}

/// Discriminant for nodes stored in the DOM arena.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeKind {
    Document,
    Element(ElementData),
    Text(String),
    Comment(String),
}

/// Single intrusive-linked node inside [`Document`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub id: NodeId,
    pub kind: NodeKind,
    pub parent: Option<NodeId>,
    pub first_child: Option<NodeId>,
    pub last_child: Option<NodeId>,
    pub prev_sibling: Option<NodeId>,
    pub next_sibling: Option<NodeId>,
    pub depth: u16,
}

/// Stylesheet origin discovered in a DOM tree in document order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StylesheetSource {
    /// Inline CSS content inside a `<style>` element.
    Inline(String),
    /// External CSS URL reference inside `<link rel="stylesheet" href="...">`.
    ExternalHref(String),
}

/// Arena-backed DOM document enforcing [`ResourceLimits`] without recursive drops.
#[derive(Debug, Clone)]
pub struct Document {
    limits: ResourceLimits,
    interner: StringInterner,
    nodes: Vec<Node>,
    root: NodeId,
}

impl Document {
    /// Creates a new [`Document`] containing a single root [`NodeKind::Document`] node.
    #[must_use]
    pub fn new(limits: ResourceLimits) -> Self {
        let root = NodeId(0);
        let root_node = Node {
            id: root,
            kind: NodeKind::Document,
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
            depth: 0,
        };
        Self {
            limits,
            interner: StringInterner::new(),
            nodes: vec![root_node],
            root,
        }
    }

    /// Returns the configured [`ResourceLimits`] enforced by this document.
    #[must_use]
    pub fn limits(&self) -> &ResourceLimits {
        &self.limits
    }

    /// Returns an immutable reference to the document's [`StringInterner`].
    #[must_use]
    pub fn interner(&self) -> &StringInterner {
        &self.interner
    }

    /// Returns a mutable reference to the document's [`StringInterner`].
    pub fn interner_mut(&mut self) -> &mut StringInterner {
        &mut self.interner
    }

    /// Returns the [`NodeId`] of the root [`NodeKind::Document`] node.
    #[must_use]
    pub fn root(&self) -> NodeId {
        self.root
    }

    /// Allocates an unattached element node, normalizing `tag` and attribute names to ASCII lowercase.
    pub fn create_element(
        &mut self,
        tag: &str,
        attrs: &[(&str, &str)],
    ) -> Result<NodeId, LumenError> {
        let raw_id = self.reserve_node_slot()?;

        if let Err(violation) = check_limit(
            LimitKind::AttributesPerElement,
            attrs.len(),
            self.limits.max_attributes_per_element,
        ) {
            return Err(record_dom_limit(violation));
        }

        let max_str = self.limits.max_string_bytes;
        validate_string_len(tag, max_str)?;
        for &(name, value) in attrs {
            validate_string_len(name, max_str)?;
            validate_string_len(value, max_str)?;
        }

        let tag_atom = intern_ascii_lowercase(&mut self.interner, tag, max_str)?;

        let mut id_attr: Option<String> = None;
        let mut classes: Vec<String> = Vec::new();
        let mut inline_style: Option<String> = None;
        let mut attributes: Vec<Attribute> = Vec::with_capacity(attrs.len());

        for &(raw_name, value) in attrs {
            let name_atom = intern_ascii_lowercase(&mut self.interner, raw_name, max_str)?;
            if attributes.iter().any(|existing| existing.name == name_atom) {
                continue;
            }

            match self.interner.resolve(name_atom) {
                "id" if !value.is_empty() => {
                    id_attr = Some(value.to_owned());
                }
                "class" => {
                    classes = value.split_whitespace().map(str::to_owned).collect();
                }
                "style" => {
                    inline_style = Some(value.to_owned());
                }
                _ => {}
            }

            attributes.push(Attribute {
                name: name_atom,
                value: value.to_owned(),
            });
        }

        let id = NodeId(raw_id);
        self.nodes.push(Node {
            id,
            kind: NodeKind::Element(ElementData {
                tag_name: tag_atom,
                id: id_attr,
                classes,
                attributes,
                inline_style,
            }),
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
            depth: 0,
        });
        Ok(id)
    }

    /// Allocates an unattached text node while enforcing `max_dom_nodes` and `max_string_bytes`.
    pub fn create_text(&mut self, text: &str) -> Result<NodeId, LumenError> {
        self.create_character_node(text, NodeKind::Text)
    }

    /// Allocates an unattached comment node while enforcing `max_dom_nodes` and `max_string_bytes`.
    pub fn create_comment(&mut self, text: &str) -> Result<NodeId, LumenError> {
        self.create_character_node(text, NodeKind::Comment)
    }

    /// Appends `child` as the last child of `parent`, updating sibling links and verifying `max_dom_depth`.
    pub fn append_child(&mut self, parent: NodeId, child: NodeId) -> Result<(), LumenError> {
        let Some(parent_node) = self.nodes.get(parent.0 as usize) else {
            return Err(lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Dom,
                "INVALID_NODE_ID",
                format!("parent node {} does not exist", parent.0),
            ));
        };
        if !matches!(parent_node.kind, NodeKind::Document | NodeKind::Element(_)) {
            return Err(lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Dom,
                "INVALID_PARENT_KIND",
                "only Document and Element nodes may contain children",
            ));
        }
        let parent_depth = parent_node.depth;

        let Some(child_node) = self.nodes.get(child.0 as usize) else {
            return Err(lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Dom,
                "INVALID_NODE_ID",
                format!("child node {} does not exist", child.0),
            ));
        };
        if matches!(child_node.kind, NodeKind::Document) || child == self.root {
            return Err(lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Dom,
                "INVALID_CHILD_KIND",
                "Document root node cannot be appended as a child",
            ));
        }
        if parent == child {
            return Err(lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Dom,
                "DOM_CYCLE",
                "cannot append a node as its own child",
            ));
        }

        // Prevent ancestor cycles by walking upward from `parent`.
        let mut ancestor_cursor = parent_node.parent;
        let mut steps = 0usize;
        while let Some(ancestor) = ancestor_cursor {
            if ancestor == child {
                return Err(lumen_error::record(
                    ErrorTier::Medium,
                    Subsystem::Dom,
                    "DOM_CYCLE",
                    "cannot append an ancestor node under its descendant",
                ));
            }
            steps += 1;
            if steps > self.nodes.len() {
                return Err(lumen_error::record(
                    ErrorTier::Medium,
                    Subsystem::Dom,
                    "DOM_CYCLE",
                    "cycle detected while walking DOM ancestors",
                ));
            }
            ancestor_cursor = self.nodes.get(ancestor.0 as usize).and_then(|n| n.parent);
        }

        let max_rel_depth = if child_node.first_child.is_none() {
            0usize
        } else {
            self.max_subtree_offset(child)
        };
        let new_child_depth_usize = (parent_depth as usize).saturating_add(1);
        let deepest_usize = new_child_depth_usize.saturating_add(max_rel_depth);
        if let Err(violation) = check_limit(
            LimitKind::DomDepth,
            deepest_usize,
            self.limits.max_dom_depth,
        ) {
            return Err(record_dom_limit(violation));
        }
        let Ok(new_child_depth) = u16::try_from(new_child_depth_usize) else {
            return Err(lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Dom,
                LimitKind::DomDepth.as_str(),
                "DOM depth exceeded u16::MAX",
            ));
        };
        if u16::try_from(deepest_usize).is_err() {
            return Err(lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Dom,
                LimitKind::DomDepth.as_str(),
                "DOM subtree depth exceeded u16::MAX",
            ));
        }

        self.detach_from_parent(child);

        let old_last = self.nodes[parent.0 as usize].last_child;
        {
            let child_mut = &mut self.nodes[child.0 as usize];
            child_mut.parent = Some(parent);
            child_mut.prev_sibling = old_last;
            child_mut.next_sibling = None;
            child_mut.depth = new_child_depth;
        }
        if let Some(prev_id) = old_last {
            self.nodes[prev_id.0 as usize].next_sibling = Some(child);
        } else {
            self.nodes[parent.0 as usize].first_child = Some(child);
        }
        self.nodes[parent.0 as usize].last_child = Some(child);

        if self.nodes[child.0 as usize].first_child.is_some() {
            self.update_subtree_depths(child, new_child_depth);
        }

        Ok(())
    }

    /// Returns an immutable reference to the node for `id`, if present.
    #[must_use]
    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id.0 as usize)
    }

    /// Returns a mutable reference to the node for `id`, if present.
    pub fn node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.get_mut(id.0 as usize)
    }

    /// Returns the resolved lowercase tag name for `id` if it is an element node.
    #[must_use]
    pub fn tag_name(&self, id: NodeId) -> Option<&str> {
        match self.node(id)? {
            Node {
                kind: NodeKind::Element(data),
                ..
            } => Some(self.interner.resolve(data.tag_name)),
            _ => None,
        }
    }

    /// Resolves an interned [`Atom`] using the document's string interner.
    #[must_use]
    pub fn resolve_atom(&self, atom: Atom) -> &str {
        self.interner.resolve(atom)
    }

    /// Returns the direct children of `id` in document order.
    #[must_use]
    pub fn children(&self, id: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut cursor = self.node(id).and_then(|n| n.first_child);
        let mut guard = 0usize;
        while let Some(child_id) = cursor {
            guard += 1;
            if guard > self.nodes.len() {
                break;
            }
            out.push(child_id);
            cursor = self.node(child_id).and_then(|n| n.next_sibling);
        }
        out
    }

    /// Returns all strict descendants of `root` in iterative pre-order traversal.
    #[must_use]
    pub fn descendants(&self, root: NodeId) -> Vec<NodeId> {
        if self.node(root).is_none() {
            return Vec::new();
        }
        let mut result = Vec::new();
        let mut stack = Vec::new();
        self.push_children_reversed(root, &mut stack);

        while let Some(id) = stack.pop() {
            if result.len() >= self.nodes.len() {
                break;
            }
            result.push(id);
            self.push_children_reversed(id, &mut stack);
        }

        result
    }

    /// Collects all inline `<style>` blocks and external `<link rel="stylesheet" href="...">`
    /// references in document order.
    #[must_use]
    pub fn collect_stylesheet_sources(&self) -> Vec<StylesheetSource> {
        let mut sources = Vec::new();
        for id in self.descendants(self.root) {
            let Some(Node {
                kind: NodeKind::Element(data),
                ..
            }) = self.node(id)
            else {
                continue;
            };
            let tag = self.interner.resolve(data.tag_name);
            if tag.eq_ignore_ascii_case("style") {
                let css = self.collect_text_children(id);
                if !css.is_empty() {
                    sources.push(StylesheetSource::Inline(css));
                }
            } else if tag.eq_ignore_ascii_case("link") {
                let is_stylesheet = data.attr_value(&self.interner, "rel").is_some_and(|rel| {
                    rel.split_whitespace()
                        .any(|token| token.eq_ignore_ascii_case("stylesheet"))
                });
                if !is_stylesheet {
                    continue;
                }
                if let Some(href) = data
                    .attr_value(&self.interner, "href")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    sources.push(StylesheetSource::ExternalHref(href.to_string()));
                }
            }
        }
        sources
    }

    /// Collects the concatenated text contents of every `<style>` element in document order.
    #[must_use]
    pub fn collect_style_texts(&self) -> Vec<String> {
        self.collect_stylesheet_sources()
            .into_iter()
            .filter_map(|source| match source {
                StylesheetSource::Inline(css) => Some(css),
                StylesheetSource::ExternalHref(_) => None,
            })
            .collect()
    }

    /// Collects non-empty trimmed `src` attribute values from `<img>` elements in document order.
    #[must_use]
    pub fn collect_image_srcs(&self) -> Vec<String> {
        let mut srcs = Vec::new();
        for id in self.descendants(self.root) {
            let Some(Node {
                kind: NodeKind::Element(data),
                ..
            }) = self.node(id)
            else {
                continue;
            };
            if !self
                .interner
                .resolve(data.tag_name)
                .eq_ignore_ascii_case("img")
            {
                continue;
            }
            if let Some(src) = data
                .attr_value(&self.interner, "src")
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                srcs.push(src.to_string());
            }
        }
        srcs
    }

    fn collect_text_children(&self, id: NodeId) -> String {
        let mut text_buf = String::new();
        for child_id in self.children(id) {
            if let Some(Node {
                kind: NodeKind::Text(text),
                ..
            }) = self.node(child_id)
            {
                text_buf.push_str(text);
            }
        }
        text_buf
    }

    /// Returns the total number of allocated nodes in this document (including the root).
    #[must_use]
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Returns the first element in document order whose `id` attribute matches `id_attr`.
    #[must_use]
    pub fn get_element_by_id(&self, id_attr: &str) -> Option<NodeId> {
        if id_attr.is_empty() {
            return None;
        }
        for id in self.descendants(self.root) {
            if let Some(Node {
                kind: NodeKind::Element(data),
                ..
            }) = self.node(id)
            {
                if data.id.as_deref() == Some(id_attr) {
                    return Some(id);
                }
            }
        }
        None
    }

    /// Returns all elements in document order matching `tag` (ASCII case-insensitive).
    #[must_use]
    pub fn elements_by_tag_name(&self, tag: &str) -> Vec<NodeId> {
        if tag.is_empty() {
            return Vec::new();
        }
        let lowered = if tag.bytes().any(|b| b.is_ascii_uppercase()) {
            Some(tag.to_ascii_lowercase())
        } else {
            None
        };
        let canonical = lowered.as_deref().unwrap_or(tag);
        let target_atom = self.interner.lookup(canonical);

        let mut matches = Vec::new();
        for id in self.descendants(self.root) {
            if let Some(Node {
                kind: NodeKind::Element(data),
                ..
            }) = self.node(id)
            {
                let is_match = match target_atom {
                    Some(atom) if data.tag_name == atom => true,
                    _ => self
                        .interner
                        .resolve(data.tag_name)
                        .eq_ignore_ascii_case(tag),
                };
                if is_match {
                    matches.push(id);
                }
            }
        }
        matches
    }

    fn reserve_node_slot(&mut self) -> Result<u32, LumenError> {
        if let Err(violation) = check_limit(
            LimitKind::DomNodes,
            self.nodes.len().saturating_add(1),
            self.limits.max_dom_nodes,
        ) {
            return Err(record_dom_limit(violation));
        }
        let Ok(raw_id) = u32::try_from(self.nodes.len()) else {
            return Err(lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Dom,
                "DOM_NODE_ID_OVERFLOW",
                "DOM node arena exceeded u32::MAX",
            ));
        };
        Ok(raw_id)
    }

    fn create_character_node(
        &mut self,
        text: &str,
        make_kind: fn(String) -> NodeKind,
    ) -> Result<NodeId, LumenError> {
        let raw_id = self.reserve_node_slot()?;
        validate_string_len(text, self.limits.max_string_bytes)?;

        let id = NodeId(raw_id);
        self.nodes.push(Node {
            id,
            kind: make_kind(text.to_owned()),
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
            depth: 0,
        });
        Ok(id)
    }

    fn detach_from_parent(&mut self, child: NodeId) {
        let Some(child_node) = self.nodes.get(child.0 as usize) else {
            return;
        };
        let Some(old_parent) = child_node.parent else {
            return;
        };
        let prev = child_node.prev_sibling;
        let next = child_node.next_sibling;

        if let Some(prev_id) = prev {
            self.nodes[prev_id.0 as usize].next_sibling = next;
        } else {
            self.nodes[old_parent.0 as usize].first_child = next;
        }
        if let Some(next_id) = next {
            self.nodes[next_id.0 as usize].prev_sibling = prev;
        } else {
            self.nodes[old_parent.0 as usize].last_child = prev;
        }

        let child_mut = &mut self.nodes[child.0 as usize];
        child_mut.parent = None;
        child_mut.prev_sibling = None;
        child_mut.next_sibling = None;
    }

    fn max_subtree_offset(&self, root: NodeId) -> usize {
        let mut max_offset = 0usize;
        let mut stack = vec![(root, 0usize)];
        let mut guard = 0usize;
        while let Some((id, offset)) = stack.pop() {
            guard += 1;
            if guard > self.nodes.len() {
                break;
            }
            if offset > max_offset {
                max_offset = offset;
            }
            let mut cursor = self.nodes.get(id.0 as usize).and_then(|n| n.first_child);
            let mut sibling_guard = 0usize;
            while let Some(child_id) = cursor {
                sibling_guard += 1;
                if sibling_guard > self.nodes.len() {
                    break;
                }
                stack.push((child_id, offset.saturating_add(1)));
                cursor = self
                    .nodes
                    .get(child_id.0 as usize)
                    .and_then(|n| n.next_sibling);
            }
        }
        max_offset
    }

    fn update_subtree_depths(&mut self, root: NodeId, root_depth: u16) {
        let mut stack = Vec::new();
        let mut cursor = self.nodes.get(root.0 as usize).and_then(|n| n.first_child);
        let mut init_guard = 0usize;
        while let Some(child_id) = cursor {
            init_guard += 1;
            if init_guard > self.nodes.len() {
                break;
            }
            stack.push((child_id, root_depth.saturating_add(1)));
            cursor = self
                .nodes
                .get(child_id.0 as usize)
                .and_then(|n| n.next_sibling);
        }

        let mut guard = 0usize;
        while let Some((id, depth)) = stack.pop() {
            guard += 1;
            if guard > self.nodes.len() {
                break;
            }
            if let Some(node) = self.nodes.get_mut(id.0 as usize) {
                node.depth = depth;
            }
            let mut child_cursor = self.nodes.get(id.0 as usize).and_then(|n| n.first_child);
            let mut child_guard = 0usize;
            while let Some(sub_id) = child_cursor {
                child_guard += 1;
                if child_guard > self.nodes.len() {
                    break;
                }
                stack.push((sub_id, depth.saturating_add(1)));
                child_cursor = self
                    .nodes
                    .get(sub_id.0 as usize)
                    .and_then(|n| n.next_sibling);
            }
        }
    }

    fn push_children_reversed(&self, parent: NodeId, stack: &mut Vec<NodeId>) {
        let mut cursor = self.nodes.get(parent.0 as usize).and_then(|n| n.last_child);
        let mut guard = 0usize;
        while let Some(child_id) = cursor {
            guard += 1;
            if guard > self.nodes.len() {
                break;
            }
            stack.push(child_id);
            cursor = self
                .nodes
                .get(child_id.0 as usize)
                .and_then(|n| n.prev_sibling);
        }
    }
}

fn validate_string_len(s: &str, max_bytes: usize) -> Result<(), LumenError> {
    if let Err(violation) = check_limit(LimitKind::StringBytes, s.len(), max_bytes) {
        return Err(record_dom_limit(violation));
    }
    Ok(())
}

fn intern_ascii_lowercase(
    interner: &mut StringInterner,
    raw: &str,
    max_bytes: usize,
) -> Result<Atom, LumenError> {
    if raw.bytes().any(|b| b.is_ascii_uppercase()) {
        interner.intern(&raw.to_ascii_lowercase(), max_bytes)
    } else {
        interner.intern(raw, max_bytes)
    }
}

fn record_dom_limit(violation: lumen_limits::LimitViolation) -> LumenError {
    lumen_error::record(
        ErrorTier::Medium,
        Subsystem::Dom,
        violation.kind.as_str(),
        violation.to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arena_links_siblings_classes_id_and_inline_style() {
        let mut doc = Document::new(ResourceLimits::strict_for_tests());
        let root = doc.root();
        assert_eq!(doc.node_count(), 1);
        assert_eq!(doc.node(root).expect("root exists").depth, 0);

        let div = doc
            .create_element(
                "DIV",
                &[
                    ("ID", "hero"),
                    ("CLASS", "card  primary\trounded"),
                    ("STYLE", "color: red; padding: 8px"),
                    ("data-role", "banner"),
                    ("data-role", "ignored-dup"),
                ],
            )
            .expect("create div");
        doc.append_child(root, div).expect("append div");

        let p = doc.create_element("p", &[]).expect("create p");
        let text = doc.create_text("Hello DOM").expect("create text");
        let comment = doc.create_comment("note").expect("create comment");

        doc.append_child(div, p).expect("append p");
        doc.append_child(p, text).expect("append text");
        doc.append_child(div, comment).expect("append comment");

        assert_eq!(doc.tag_name(div), Some("div"));
        assert_eq!(doc.tag_name(text), None);
        assert_eq!(doc.children(div), vec![p, comment]);
        assert_eq!(doc.descendants(root), vec![div, p, text, comment]);
        assert_eq!(doc.get_element_by_id("hero"), Some(div));
        assert_eq!(doc.get_element_by_id("missing"), None);
        assert_eq!(doc.get_element_by_id(""), None);
        assert_eq!(doc.elements_by_tag_name("DIV"), vec![div]);
        assert_eq!(doc.elements_by_tag_name("p"), vec![p]);

        let div_node = doc.node(div).expect("div node");
        assert_eq!(div_node.depth, 1);
        assert_eq!(doc.node(p).expect("p node").depth, 2);
        assert_eq!(doc.node(text).expect("text node").depth, 3);

        let NodeKind::Element(ref data) = div_node.kind else {
            panic!("expected element node");
        };
        assert_eq!(doc.resolve_atom(data.tag_name), "div");
        assert_eq!(data.id.as_deref(), Some("hero"));
        assert_eq!(data.classes, vec!["card", "primary", "rounded"]);
        assert_eq!(
            data.inline_style.as_deref(),
            Some("color: red; padding: 8px")
        );
        assert!(data.has_class("primary"));
        assert!(!data.has_class("secondary"));
        assert!(!data.has_class(""));
        assert_eq!(data.attr_value(doc.interner(), "DATA-ROLE"), Some("banner"));
        assert_eq!(data.attr_value(doc.interner(), "missing"), None);
    }

    #[test]
    fn collect_style_texts_gathers_all_style_elements_in_order() {
        let mut doc = Document::new(ResourceLimits::strict_for_tests());
        let root = doc.root();
        let head = doc.create_element("head", &[]).expect("head");
        let s1 = doc.create_element("STYLE", &[]).expect("s1");
        let t1 = doc.create_text("h1 { color: red; }").expect("t1");
        let body = doc.create_element("body", &[]).expect("body");
        let s2 = doc.create_element("style", &[]).expect("s2");
        let t2a = doc.create_text("p { ").expect("t2a");
        let t2b = doc.create_text("margin: 0; }").expect("t2b");
        let s3 = doc.create_element("style", &[]).expect("empty style");

        doc.append_child(root, head).expect("append head");
        doc.append_child(head, s1).expect("append s1");
        doc.append_child(s1, t1).expect("append t1");
        doc.append_child(root, body).expect("append body");
        doc.append_child(body, s2).expect("append s2");
        doc.append_child(s2, t2a).expect("append t2a");
        doc.append_child(s2, t2b).expect("append t2b");
        doc.append_child(body, s3).expect("append s3");

        assert_eq!(
            doc.collect_style_texts(),
            vec![
                "h1 { color: red; }".to_string(),
                "p { margin: 0; }".to_string(),
            ]
        );
    }

    #[test]
    fn enforces_node_attribute_string_and_depth_limits() {
        let _log_scope = lumen_error::ScopedThreadLogDir::new_temp("dom_limits");
        let limits = ResourceLimits {
            max_dom_nodes: 4,
            max_dom_depth: 2,
            max_attributes_per_element: 2,
            max_string_bytes: 10,
            ..ResourceLimits::strict_for_tests()
        };
        let mut doc = Document::new(limits);
        let root = doc.root();

        let err_attrs = doc
            .create_element("div", &[("a", "1"), ("b", "2"), ("c", "3")])
            .expect_err("too many attributes");
        assert_eq!(err_attrs.code, LimitKind::AttributesPerElement.as_str());

        let err_str = doc
            .create_text("more than 10 bytes!")
            .expect_err("oversized text");
        assert_eq!(err_str.code, LimitKind::StringBytes.as_str());

        let n1 = doc.create_element("div", &[]).expect("node 2");
        let n2 = doc.create_element("div", &[]).expect("node 3");
        let n3 = doc.create_element("div", &[]).expect("node 4");
        assert_eq!(doc.node_count(), 4);

        let err_nodes = doc.create_element("div", &[]).expect_err("max nodes");
        assert_eq!(err_nodes.code, LimitKind::DomNodes.as_str());

        doc.append_child(root, n1).expect("depth 1");
        doc.append_child(n1, n2).expect("depth 2");
        let err_depth = doc
            .append_child(n2, n3)
            .expect_err("depth 3 exceeds limit 2");
        assert_eq!(err_depth.code, LimitKind::DomDepth.as_str());
    }

    #[test]
    fn reparenting_and_cycle_rejection_preserve_tree_invariants() {
        let _log_scope = lumen_error::ScopedThreadLogDir::new_temp("dom_cycles");
        let limits = ResourceLimits {
            max_dom_depth: 3,
            ..ResourceLimits::strict_for_tests()
        };
        let mut doc = Document::new(limits);
        let root = doc.root();

        let a = doc.create_element("div", &[("id", "a")]).expect("a");
        let b = doc.create_element("div", &[("id", "b")]).expect("b");
        let c = doc.create_element("div", &[("id", "c")]).expect("c");
        let d = doc.create_element("div", &[("id", "d")]).expect("d");

        doc.append_child(root, a).expect("root -> a");
        doc.append_child(root, b).expect("root -> b");
        doc.append_child(b, c).expect("b -> c");
        doc.append_child(c, d).expect("c -> d (depth 3)");

        assert_eq!(doc.children(root), vec![a, b]);
        assert!(doc.append_child(a, a).is_err());
        assert!(doc.append_child(d, b).is_err());

        // Moving subtree b -> c -> d under a would put d at depth 4 (> max_dom_depth 3).
        assert!(doc.append_child(a, b).is_err());
        assert_eq!(doc.children(root), vec![a, b]);

        // Moving leaf d under a succeeds and detaches d from c.
        doc.append_child(a, d).expect("a -> d");
        assert_eq!(doc.children(c), Vec::<NodeId>::new());
        assert_eq!(doc.children(a), vec![d]);
        assert_eq!(doc.node(d).expect("d").depth, 2);
    }

    #[test]
    fn deep_tree_and_over_ten_thousand_nodes_traverse_without_stack_overflow() {
        let limits = ResourceLimits {
            max_dom_nodes: 12_000,
            max_dom_depth: 12_000,
            ..ResourceLimits::default()
        };
        let mut doc = Document::new(limits);
        let mut parent = doc.root();

        for _ in 0..10_500 {
            let el = doc.create_element("div", &[]).expect("create node");
            doc.append_child(parent, el).expect("append node");
            parent = el;
        }

        assert_eq!(doc.node_count(), 10_501);
        let all = doc.descendants(doc.root());
        assert_eq!(all.len(), 10_500);
        assert_eq!(doc.node(parent).expect("leaf").depth, 10_500);
    }

    #[test]
    fn collect_stylesheet_sources_preserves_order_and_filters_links() {
        let mut doc = Document::new(ResourceLimits::strict_for_tests());
        let root = doc.root();
        let head = doc.create_element("head", &[]).expect("head");
        let body = doc.create_element("body", &[]).expect("body");

        let link_icon = doc
            .create_element("link", &[("rel", "icon"), ("href", "favicon.ico")])
            .expect("icon");
        let link_first = doc
            .create_element("link", &[("rel", "stylesheet"), ("href", "reset.css")])
            .expect("link_first");
        let style_one = doc.create_element("STYLE", &[]).expect("style_one");
        let style_one_text = doc.create_text("body { margin: 0; }").expect("t1");
        let link_alt_sheet = doc
            .create_element(
                "LINK",
                &[("REL", "alternate StyleSheet"), ("HREF", "  /dark.css \t")],
            )
            .expect("link_alt_sheet");
        let link_alt_only = doc
            .create_element("link", &[("rel", "alternate"), ("href", "alt.html")])
            .expect("link_alt_only");
        let link_substring_rel = doc
            .create_element("link", &[("rel", "stylesheets"), ("href", "bad.css")])
            .expect("link_substring_rel");
        let link_missing_href = doc
            .create_element("link", &[("rel", "stylesheet")])
            .expect("link_missing_href");
        let link_empty_href = doc
            .create_element("link", &[("rel", "stylesheet"), ("href", "  \n ")])
            .expect("link_empty_href");
        let link_missing_rel = doc
            .create_element("link", &[("href", "norel.css")])
            .expect("link_missing_rel");

        let style_empty = doc.create_element("style", &[]).expect("style_empty");
        let style_two = doc.create_element("style", &[]).expect("style_two");
        let style_two_a = doc.create_text("p { ").expect("t2a");
        let style_two_b = doc.create_text("color: red; }").expect("t2b");
        let link_in_body = doc
            .create_element(
                "link",
                &[("rel", "stylesheet alternate"), ("href", "body.css")],
            )
            .expect("link_in_body");

        doc.append_child(root, head).expect("append head");
        doc.append_child(head, link_icon).expect("append icon");
        doc.append_child(head, link_first)
            .expect("append link_first");
        doc.append_child(head, style_one).expect("append style_one");
        doc.append_child(style_one, style_one_text).expect("t1");
        doc.append_child(head, link_alt_sheet)
            .expect("append link_alt_sheet");
        doc.append_child(head, link_alt_only)
            .expect("append link_alt_only");
        doc.append_child(head, link_substring_rel)
            .expect("append link_substring_rel");
        doc.append_child(head, link_missing_href)
            .expect("append link_missing_href");
        doc.append_child(head, link_empty_href)
            .expect("append link_empty_href");
        doc.append_child(head, link_missing_rel)
            .expect("append link_missing_rel");

        doc.append_child(root, body).expect("append body");
        doc.append_child(body, style_empty)
            .expect("append style_empty");
        doc.append_child(body, style_two).expect("append style_two");
        doc.append_child(style_two, style_two_a).expect("t2a");
        doc.append_child(style_two, style_two_b).expect("t2b");
        doc.append_child(body, link_in_body)
            .expect("append link_in_body");

        assert_eq!(
            doc.collect_stylesheet_sources(),
            vec![
                StylesheetSource::ExternalHref("reset.css".to_string()),
                StylesheetSource::Inline("body { margin: 0; }".to_string()),
                StylesheetSource::ExternalHref("/dark.css".to_string()),
                StylesheetSource::Inline("p { color: red; }".to_string()),
                StylesheetSource::ExternalHref("body.css".to_string()),
            ]
        );
        assert_eq!(
            doc.collect_style_texts(),
            vec![
                "body { margin: 0; }".to_string(),
                "p { color: red; }".to_string(),
            ]
        );
    }

    #[test]
    fn collect_image_srcs_extracts_trimmed_non_empty_src_in_order() {
        let mut doc = Document::new(ResourceLimits::strict_for_tests());
        let root = doc.root();
        let body = doc.create_element("body", &[]).expect("body");
        let div = doc
            .create_element("div", &[("src", "ignored-div.png")])
            .expect("div");
        let img1 = doc
            .create_element("img", &[("src", "hero.png")])
            .expect("img1");
        let img_missing = doc
            .create_element("img", &[("alt", "no src")])
            .expect("img_missing");
        let img_empty = doc
            .create_element("img", &[("src", "   \t\n")])
            .expect("img_empty");
        let img2 = doc
            .create_element("IMG", &[("SRC", "  /assets/Banner.SVG  ")])
            .expect("img2");
        let img3 = doc
            .create_element("img", &[("src", "footer.webp")])
            .expect("img3");

        doc.append_child(root, body).expect("append body");
        doc.append_child(body, img1).expect("append img1");
        doc.append_child(body, div).expect("append div");
        doc.append_child(div, img_missing)
            .expect("append img_missing");
        doc.append_child(div, img_empty).expect("append img_empty");
        doc.append_child(div, img2).expect("append img2");
        doc.append_child(body, img3).expect("append img3");

        assert_eq!(
            doc.collect_image_srcs(),
            vec![
                "hero.png".to_string(),
                "/assets/Banner.SVG".to_string(),
                "footer.webp".to_string(),
            ]
        );
    }
}
