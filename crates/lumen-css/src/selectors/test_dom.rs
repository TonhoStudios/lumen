//! A small tree for selector and cascade tests.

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

    fn classes(&self, id: usize) -> &[String] {
        match self.nodes.get(id).map(|n| &n.kind) {
            Some(MockKind::Element { classes, .. }) => classes,
            _ => &[],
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

    fn for_each_attr_name(&self, id: usize, visit: &mut dyn FnMut(&str)) {
        if let Some(MockKind::Element { attributes, .. }) = self.nodes.get(id).map(|n| &n.kind) {
            for (name, _) in attributes {
                visit(name);
            }
        }
    }
}
