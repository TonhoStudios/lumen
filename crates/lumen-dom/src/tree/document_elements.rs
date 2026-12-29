//! Cached first <html>, <head> and <body> elements for document.documentElement,
//! document.head and document.body, which scripts read very often.
use std::sync::atomic::{AtomicU64, Ordering};

use super::{Document, NodeId, NodeKind};

const UNKNOWN: u64 = 0;
const MISSING: u64 = 1;
const TAGS: [&str; 3] = ["html", "head", "body"];
/// The most nodes of an inserted or removed subtree inspected to keep the cache; a larger
/// subtree simply clears it.
const SUBTREE_SCAN: usize = 64;

#[derive(Debug, Default)]
pub(super) struct DocumentElements {
    entries: [AtomicU64; 3],
    /// Active style and link elements in document order.
    sheets: std::sync::Mutex<Option<std::sync::Arc<[NodeId]>>>,
}

impl Clone for DocumentElements {
    fn clone(&self) -> Self {
        Self {
            sheets: std::sync::Mutex::new(self.sheet_nodes()),
            entries: std::array::from_fn(|i| {
                AtomicU64::new(self.entries[i].load(Ordering::Relaxed))
            }),
        }
    }
}

impl DocumentElements {
    pub(super) fn clear(&self) {
        self.clear_sheets();
        for entry in &self.entries {
            entry.store(UNKNOWN, Ordering::Relaxed);
        }
    }

    pub(super) fn sheet_nodes(&self) -> Option<std::sync::Arc<[NodeId]>> {
        self.sheets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(super) fn set_sheets(&self, nodes: std::sync::Arc<[NodeId]>) {
        *self
            .sheets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(nodes);
    }

    fn clear_sheets(&self) {
        *self
            .sheets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    fn has_sheets(&self) -> bool {
        self.sheets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }

    fn any_known(&self) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.load(Ordering::Relaxed) != UNKNOWN)
    }
}

impl Document {
    /// The first element in document order named html, head or body (ASCII case-insensitive),
    /// the same as the first of Document::elements_by_tag_name.
    #[must_use]
    pub fn first_document_element(&self, which: DocumentElement) -> Option<NodeId> {
        let index = which as usize;
        match self.document_elements.entries[index].load(Ordering::Relaxed) {
            UNKNOWN => {
                let found = self.find_first_tag(TAGS[index]);
                let encoded = found.map_or(MISSING, |id| u64::from(id.0) + 2);
                self.document_elements.entries[index].store(encoded, Ordering::Relaxed);
                found
            }
            MISSING => None,
            encoded => Some(NodeId((encoded - 2) as u32)),
        }
    }

    fn find_first_tag(&self, tag: &str) -> Option<NodeId> {
        let mut stack = Vec::new();
        self.push_first_scan(self.root, &mut stack);
        let mut visited = 0usize;
        while let Some(id) = stack.pop() {
            visited += 1;
            if visited > self.nodes.len() {
                break;
            }
            if self
                .tag_name(id)
                .is_some_and(|name| name.eq_ignore_ascii_case(tag))
            {
                return Some(id);
            }
            self.push_first_scan(id, &mut stack);
        }
        None
    }

    fn push_first_scan(&self, parent: NodeId, stack: &mut Vec<NodeId>) {
        let start = stack.len();
        let mut cursor = self.node(parent).and_then(|node| node.first_child);
        let mut guard = 0usize;
        while let Some(child) = cursor {
            guard += 1;
            if guard > self.nodes.len() {
                break;
            }
            stack.push(child);
            cursor = self.node(child).and_then(|node| node.next_sibling);
        }
        stack[start..].reverse();
    }

    /// Forgets cached elements that adding or removing the subtree at child could change.
    pub(super) fn invalidate_document_elements(&mut self, child: NodeId) {
        let mut sheets = self.document_elements.has_sheets();
        if !self.document_elements.any_known() && !sheets {
            return;
        }
        // A leaf is the common case: check it without allocating.
        let mut stack = Vec::new();
        let mut visited = 0usize;
        let mut next = Some(child);
        while let Some(id) = next.take().or_else(|| stack.pop()) {
            visited += 1;
            if visited > SUBTREE_SCAN {
                self.document_elements.clear();
                return;
            }
            if let Some(node) = self.node(id) {
                if let NodeKind::Element(data) = &node.kind {
                    let name = self.interner.resolve(data.tag_name);
                    for (index, tag) in TAGS.iter().enumerate() {
                        if name.eq_ignore_ascii_case(tag) {
                            self.document_elements.entries[index].store(UNKNOWN, Ordering::Relaxed);
                        }
                    }
                    if sheets
                        && (name.eq_ignore_ascii_case("style") || name.eq_ignore_ascii_case("link"))
                    {
                        self.document_elements.clear_sheets();
                        sheets = false;
                    }
                }
                if node.first_child.is_some() {
                    self.push_first_scan(id, &mut stack);
                    if stack.len() > SUBTREE_SCAN {
                        self.document_elements.clear();
                        return;
                    }
                }
            }
        }
    }
}

/// Which document element Document::first_document_element looks up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentElement {
    Html = 0,
    Head = 1,
    Body = 2,
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_limits::ResourceLimits;

    fn check(doc: &Document) {
        for (which, tag) in [
            (DocumentElement::Html, "html"),
            (DocumentElement::Head, "head"),
            (DocumentElement::Body, "body"),
        ] {
            assert_eq!(
                doc.first_document_element(which),
                doc.elements_by_tag_name(tag).first().copied(),
                "{tag}"
            );
        }
    }

    #[test]
    fn document_elements_follow_insertions_removals_and_reordering() {
        let mut doc = Document::new(ResourceLimits::default());
        let root = doc.root();
        check(&doc);
        let html = doc.create_element("HTML", &[]).unwrap();
        let head = doc.create_element("head", &[]).unwrap();
        let body = doc.create_element("body", &[]).unwrap();
        doc.append_child(root, html).unwrap();
        doc.append_child(html, head).unwrap();
        doc.append_child(html, body).unwrap();
        check(&doc);
        assert_eq!(
            doc.first_document_element(DocumentElement::Body),
            Some(body)
        );

        let div = doc.create_element("div", &[]).unwrap();
        doc.append_child(body, div).unwrap();
        check(&doc);

        let wrapper = doc.create_element("section", &[]).unwrap();
        let earlier = doc.create_element("Body", &[]).unwrap();
        doc.append_child(wrapper, earlier).unwrap();
        doc.insert_before(html, wrapper, Some(head)).unwrap();
        check(&doc);
        assert_eq!(
            doc.first_document_element(DocumentElement::Body),
            Some(earlier)
        );

        doc.remove_child(html, wrapper).unwrap();
        check(&doc);
        assert_eq!(
            doc.first_document_element(DocumentElement::Body),
            Some(body)
        );

        let large = doc.create_element("div", &[]).unwrap();
        for _ in 0..SUBTREE_SCAN + 1 {
            let child = doc.create_element("span", &[]).unwrap();
            doc.append_child(large, child).unwrap();
        }
        doc.insert_before(html, large, Some(head)).unwrap();
        check(&doc);

        doc.remove_child(root, html).unwrap();
        check(&doc);
        assert_eq!(doc.first_document_element(DocumentElement::Html), None);
        doc.append_child(root, html).unwrap();
        check(&doc);
        let copy = doc.clone();
        check(&copy);
    }
}
