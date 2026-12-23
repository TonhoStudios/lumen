#![forbid(unsafe_code)]

//! Accessibility tree export (`AccessibilityTree`, `AccessibilityNode`,
//! `AccessibilityRole`) derived from the DOM [`Document`], laid-out [`LayoutTree`],
//! and [`LayoutInteractionState`], bounded by `ResourceLimits::max_accessibility_nodes`.

use std::collections::HashMap;

use lumen_display::Rect;
use lumen_dom::{Document, NodeId, NodeKind};
use lumen_error::{ErrorTier, Subsystem};
use lumen_limits::{BudgetCounter, LimitKind, ResourceLimits};

use crate::tree::{
    checkbox_is_checked, collect_descendant_text, is_button_like_control, is_checkbox_input,
    is_radio_input, resolve_select_display_text, truncate_utf8_bytes,
};
use crate::{LayoutInteractionState, LayoutTree};

/// Semantic accessibility role assigned to an exported [`AccessibilityNode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessibilityRole {
    Document,
    Heading,
    Paragraph,
    Link,
    Image,
    Button,
    TextInput,
    Checkbox,
    Radio,
    ComboBox,
    Table,
    Row,
    Cell,
    Generic,
}

/// Single node inside an exported [`AccessibilityTree`].
#[derive(Debug, Clone, PartialEq)]
pub struct AccessibilityNode {
    pub node_id: NodeId,
    pub role: AccessibilityRole,
    pub name: String,
    pub value: Option<String>,
    pub focused: bool,
    pub checked: Option<bool>,
    pub bounds: Rect,
    pub children: Vec<usize>,
}

/// Arena-backed accessibility tree exported from DOM + layout geometry.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AccessibilityTree {
    pub nodes: Vec<AccessibilityNode>,
    pub root: Option<usize>,
}

struct A11yBuilder<'a> {
    doc: &'a Document,
    layout_tree: &'a LayoutTree,
    /// Where the elements that transforms change show.
    transformed: HashMap<NodeId, Rect>,
    state: &'a LayoutInteractionState,
    limits: &'a ResourceLimits,
    labels_by_for: HashMap<String, String>,
    budget: BudgetCounter,
    limit_logged: bool,
    nodes: Vec<AccessibilityNode>,
    visited_boxes: usize,
}

impl<'a> A11yBuilder<'a> {
    fn try_alloc(&mut self, node: AccessibilityNode) -> Option<usize> {
        if self.limit_logged {
            return None;
        }
        if let Err(violation) = self.budget.step() {
            self.limit_logged = true;
            let _ = lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Layout,
                violation.kind.as_str(),
                violation.to_string(),
            );
            return None;
        }
        let idx = self.nodes.len();
        self.nodes.push(node);
        Some(idx)
    }

    fn build_from_box(&mut self, box_idx: usize) -> Vec<usize> {
        if self.limit_logged || self.visited_boxes >= self.layout_tree.boxes.len() {
            return Vec::new();
        }
        let Some(lbox) = self.layout_tree.boxes.get(box_idx) else {
            return Vec::new();
        };
        self.visited_boxes += 1;

        let Some(node_id) = lbox.node_id else {
            let mut flattened = Vec::new();
            for &child_box in &lbox.children {
                if self.limit_logged {
                    break;
                }
                flattened.extend(self.build_from_box(child_box));
            }
            return flattened;
        };

        let role = resolve_role(self.doc, node_id);
        let name = resolve_accessible_name(
            self.doc,
            node_id,
            role,
            self.state,
            &self.labels_by_for,
            self.limits.max_form_text_bytes,
        );
        let value = resolve_accessible_value(
            self.doc,
            node_id,
            role,
            self.state,
            self.limits.max_form_text_bytes,
        );
        let checked = match role {
            AccessibilityRole::Checkbox | AccessibilityRole::Radio => {
                Some(checkbox_is_checked(self.doc, node_id, self.state))
            }
            _ => None,
        };
        let focused = self.state.focused_node == Some(node_id);

        let a11y_node = AccessibilityNode {
            node_id,
            role,
            name,
            value,
            focused,
            checked,
            bounds: self
                .transformed
                .get(&node_id)
                .copied()
                .unwrap_or(lbox.geometry.border_rect),
            children: Vec::new(),
        };

        let Some(new_idx) = self.try_alloc(a11y_node) else {
            return Vec::new();
        };

        let mut child_indices = Vec::new();
        for &child_box in &lbox.children {
            if self.limit_logged {
                break;
            }
            child_indices.extend(self.build_from_box(child_box));
        }
        self.nodes[new_idx].children = child_indices;

        vec![new_idx]
    }
}

/// Builds an [`AccessibilityTree`] from `doc`, `layout_tree`, and `state`,
/// enforcing `limits.max_accessibility_nodes`.
#[must_use]
pub fn build_accessibility_tree(
    doc: &Document,
    layout_tree: &LayoutTree,
    state: &LayoutInteractionState,
    limits: &ResourceLimits,
) -> AccessibilityTree {
    let labels_by_for = collect_labels_by_for(doc);
    let mut builder = A11yBuilder {
        doc,
        layout_tree,
        transformed: layout_tree.transformed_bounds().into_iter().collect(),
        state,
        limits,
        labels_by_for,
        budget: BudgetCounter::new(
            LimitKind::AccessibilityNodes,
            limits.max_accessibility_nodes,
        ),
        limit_logged: false,
        nodes: Vec::new(),
        visited_boxes: 0,
    };

    let doc_root_id = doc.root();
    let doc_name = element_attr(doc, doc_root_id, "aria-label")
        .unwrap_or("")
        .to_owned();
    let doc_node = AccessibilityNode {
        node_id: doc_root_id,
        role: AccessibilityRole::Document,
        name: doc_name,
        value: None,
        focused: state.focused_node == Some(doc_root_id),
        checked: None,
        bounds: Rect::new(
            0.0,
            0.0,
            layout_tree.content_width,
            layout_tree.content_height,
        ),
        children: Vec::new(),
    };

    let Some(root_idx) = builder.try_alloc(doc_node) else {
        return AccessibilityTree::default();
    };

    if let Some(layout_root) = layout_tree.root {
        let top_children = builder.build_from_box(layout_root);
        builder.nodes[root_idx].children = top_children;
    }

    AccessibilityTree {
        nodes: builder.nodes,
        root: Some(root_idx),
    }
}

fn collect_labels_by_for(doc: &Document) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for id in doc.elements_by_tag_name("label") {
        if let Some(target_id) = element_attr(doc, id, "for") {
            let trimmed_id = target_id.trim();
            if !trimmed_id.is_empty() {
                let text = collect_descendant_text(doc, id);
                if !text.is_empty() {
                    map.entry(trimmed_id.to_owned()).or_insert(text);
                }
            }
        }
    }
    map
}

fn element_attr<'a>(doc: &'a Document, node_id: NodeId, attr: &str) -> Option<&'a str> {
    let Some(NodeKind::Element(ref data)) = doc.node(node_id).map(|n| &n.kind) else {
        return None;
    };
    data.attr_value(doc.interner(), attr)
}

fn resolve_role(doc: &Document, node_id: NodeId) -> AccessibilityRole {
    let Some(node) = doc.node(node_id) else {
        return AccessibilityRole::Generic;
    };
    if matches!(node.kind, NodeKind::Document) {
        return AccessibilityRole::Document;
    }
    let Some(tag) = doc.tag_name(node_id) else {
        return AccessibilityRole::Generic;
    };
    if tag.eq_ignore_ascii_case("h1")
        || tag.eq_ignore_ascii_case("h2")
        || tag.eq_ignore_ascii_case("h3")
        || tag.eq_ignore_ascii_case("h4")
        || tag.eq_ignore_ascii_case("h5")
        || tag.eq_ignore_ascii_case("h6")
    {
        AccessibilityRole::Heading
    } else if tag.eq_ignore_ascii_case("p") {
        AccessibilityRole::Paragraph
    } else if tag.eq_ignore_ascii_case("a") {
        AccessibilityRole::Link
    } else if tag.eq_ignore_ascii_case("img") {
        AccessibilityRole::Image
    } else if tag.eq_ignore_ascii_case("button") {
        AccessibilityRole::Button
    } else if tag.eq_ignore_ascii_case("select") {
        AccessibilityRole::ComboBox
    } else if tag.eq_ignore_ascii_case("input") {
        if is_checkbox_input(doc, node_id) {
            AccessibilityRole::Checkbox
        } else if is_radio_input(doc, node_id) {
            AccessibilityRole::Radio
        } else if is_button_like_control(doc, node_id) {
            AccessibilityRole::Button
        } else {
            AccessibilityRole::TextInput
        }
    } else if tag.eq_ignore_ascii_case("textarea") {
        AccessibilityRole::TextInput
    } else if tag.eq_ignore_ascii_case("table") {
        AccessibilityRole::Table
    } else if tag.eq_ignore_ascii_case("tr") {
        AccessibilityRole::Row
    } else if tag.eq_ignore_ascii_case("td") || tag.eq_ignore_ascii_case("th") {
        AccessibilityRole::Cell
    } else {
        AccessibilityRole::Generic
    }
}

fn resolve_accessible_name(
    doc: &Document,
    node_id: NodeId,
    role: AccessibilityRole,
    state: &LayoutInteractionState,
    labels_by_for: &HashMap<String, String>,
    max_text_bytes: usize,
) -> String {
    if let Some(aria_label) = element_attr(doc, node_id, "aria-label") {
        let trimmed = aria_label.trim();
        if !trimmed.is_empty() {
            return truncate_utf8_bytes(trimmed, max_text_bytes).to_owned();
        }
    }

    let raw = match role {
        AccessibilityRole::Image => element_attr(doc, node_id, "alt")
            .unwrap_or("")
            .trim()
            .to_owned(),
        AccessibilityRole::Checkbox
        | AccessibilityRole::Radio
        | AccessibilityRole::ComboBox
        | AccessibilityRole::TextInput => {
            if let Some(NodeKind::Element(ref data)) = doc.node(node_id).map(|n| &n.kind) {
                if let Some(ref id_val) = data.id {
                    if let Some(lbl) = labels_by_for.get(id_val.as_str()) {
                        return truncate_utf8_bytes(lbl, max_text_bytes).to_owned();
                    }
                }
            }
            if role == AccessibilityRole::TextInput {
                element_attr(doc, node_id, "placeholder")
                    .unwrap_or("")
                    .trim()
                    .to_owned()
            } else {
                String::new()
            }
        }
        AccessibilityRole::Button => {
            if let Some(override_txt) = state.text_values.get(&node_id) {
                override_txt.clone()
            } else {
                let desc = collect_descendant_text(doc, node_id);
                if !desc.is_empty() {
                    desc
                } else {
                    element_attr(doc, node_id, "value")
                        .unwrap_or("")
                        .trim()
                        .to_owned()
                }
            }
        }
        AccessibilityRole::Heading
        | AccessibilityRole::Paragraph
        | AccessibilityRole::Link
        | AccessibilityRole::Cell => collect_descendant_text(doc, node_id),
        AccessibilityRole::Document
        | AccessibilityRole::Table
        | AccessibilityRole::Row
        | AccessibilityRole::Generic => String::new(),
    };

    truncate_utf8_bytes(&raw, max_text_bytes).to_owned()
}

fn resolve_accessible_value(
    doc: &Document,
    node_id: NodeId,
    role: AccessibilityRole,
    state: &LayoutInteractionState,
    max_text_bytes: usize,
) -> Option<String> {
    if role == AccessibilityRole::ComboBox {
        let raw = resolve_select_display_text(doc, node_id, state);
        return Some(truncate_utf8_bytes(&raw, max_text_bytes).to_owned());
    }
    if role != AccessibilityRole::TextInput {
        return None;
    }
    let raw = if let Some(val) = state.text_values.get(&node_id) {
        val.clone()
    } else if doc
        .tag_name(node_id)
        .is_some_and(|t| t.eq_ignore_ascii_case("textarea"))
    {
        doc.textarea_value(node_id)
    } else {
        element_attr(doc, node_id, "value").unwrap_or("").to_owned()
    };
    Some(truncate_utf8_bytes(&raw, max_text_bytes).to_owned())
}
