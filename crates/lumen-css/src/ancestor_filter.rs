//! A quick test of whether an element can have the ancestors a selector asks for.
//!
//! `.nav .item a` matches only an element with an ancestor of class `item` that itself has an
//! ancestor of class `nav`. Each element gets a Bloom filter of the tags, ids and classes of its
//! ancestors, and each selector the keys its ancestor compounds require: when one of those keys
//! is not in the filter, the selector cannot match and the walk up the tree is skipped. A
//! filter may hold keys the ancestors do not have (then the selector is matched as usual),
//! never miss one they have.

use crate::selectors::{Combinator, DomView, PseudoClass, Selector};

/// Bits of one filter.
const BITS: usize = 512;
const WORDS: usize = BITS / 64;
/// Most keys of one selector that are checked; more add little.
const MAX_SELECTOR_KEYS: usize = 8;

/// The tags, ids and classes of the ancestors of one element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AncestorFilter([u64; WORDS]);

/// The two filter bits of one key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct KeyBits(u16, u16);

#[derive(Clone, Copy)]
enum KeyKind {
    Tag = 1,
    Id = 2,
    Class = 3,
}

/// Bits of a key, by an FNV-1a hash of its kind and its text. Tags compare without case and
/// ids and classes with it, but every key is folded: a folded key can only add matches to the
/// filter, never lose one.
fn key_bits(kind: KeyKind, text: &str) -> KeyBits {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in std::iter::once(kind as u8).chain(text.bytes().map(|b| b.to_ascii_lowercase())) {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    let mask = (BITS - 1) as u32;
    KeyBits((hash & mask) as u16, ((hash >> 16) & mask) as u16)
}

impl AncestorFilter {
    const EMPTY: Self = Self([0; WORDS]);

    fn insert(&mut self, bits: KeyBits) {
        for bit in [bits.0, bits.1] {
            self.0[usize::from(bit) / 64] |= 1 << (bit % 64);
        }
    }

    fn holds(&self, bits: KeyBits) -> bool {
        [bits.0, bits.1]
            .iter()
            .all(|&bit| self.0[usize::from(bit) / 64] & (1 << (bit % 64)) != 0)
    }

    /// Whether the ancestors may have every key of `keys`.
    pub(crate) fn may_hold_all(&self, keys: &[KeyBits]) -> bool {
        keys.iter().all(|&bits| self.holds(bits))
    }

    fn insert_element<D: DomView>(&mut self, dom: &D, id: D::Id) {
        if let Some(tag) = dom.tag_name(id) {
            self.insert(key_bits(KeyKind::Tag, tag));
        }
        if let Some(element_id) = dom.element_id(id) {
            self.insert(key_bits(KeyKind::Id, element_id));
        }
        for class in dom.classes(id) {
            self.insert(key_bits(KeyKind::Class, class));
        }
    }
}

/// The keys the ancestors of an element must have for `selector` to match it: those of the
/// compounds a child or descendant combinator links to the part on their right. A compound
/// reached through a sibling combinator matches a sibling, and the compounds left of it its
/// ancestors, which are ancestors of the element too. Empty when nothing can be required.
pub(crate) fn selector_ancestor_keys(selector: &Selector) -> Box<[KeyBits]> {
    let last = match selector.parts.last() {
        Some(part) if part.compound.slotted.is_none() && part.compound.part.is_none() => {
            selector.parts.len() - 1
        }
        // `::slotted()` and `::part()` match through slots and shadow hosts.
        _ => return Box::new([]),
    };
    // `:host` and `:host-context()` match elements outside the tree of the element.
    let crosses_trees = selector.parts.iter().any(|part| {
        part.compound
            .pseudo_classes
            .iter()
            .any(|pseudo| matches!(pseudo, PseudoClass::Host(_) | PseudoClass::HostContext(_)))
    });
    if crosses_trees {
        return Box::new([]);
    }
    let mut keys = Vec::new();
    for i in (0..last).rev() {
        if !matches!(
            selector.parts[i + 1].combinator,
            Some(Combinator::Child | Combinator::Descendant)
        ) {
            continue;
        }
        let compound = &selector.parts[i].compound;
        if compound.unmatchable {
            continue;
        }
        keys.extend(compound.ids.iter().map(|id| key_bits(KeyKind::Id, id)));
        keys.extend(
            compound
                .classes
                .iter()
                .map(|class| key_bits(KeyKind::Class, class)),
        );
        keys.extend(compound.tag.iter().map(|tag| key_bits(KeyKind::Tag, tag)));
    }
    keys.truncate(MAX_SELECTOR_KEYS);
    keys.into_boxed_slice()
}

/// The filters of the elements of one document state, made as elements ask for them. Each
/// filter is that of the parent element with the parent's own keys added, so it walks up only
/// to the nearest ancestor already known.
#[derive(Debug, Clone, Default)]
pub(crate) struct AncestorFilters {
    known: Vec<Option<AncestorFilter>>,
}

impl AncestorFilters {
    /// Forgets every filter, for a document that changed.
    pub(crate) fn clear(&mut self) {
        self.known = Vec::new();
    }

    /// The filter of the ancestors of the element `id`, through the parents that are elements,
    /// as the matching of child and descendant combinators goes.
    pub(crate) fn of<D: DomView>(&mut self, dom: &D, id: D::Id) -> AncestorFilter {
        let parent_element = |node: D::Id| dom.parent(node).filter(|&p| dom.is_element(p));
        let node_count = dom.node_count();
        if self.known.len() < node_count {
            self.known.resize(node_count, None);
        }
        let known = |known: &[Option<AncestorFilter>], node: D::Id| {
            known.get(D::index(node)).copied().flatten()
        };
        // The element and its ancestors whose filter is not known yet, nearest first.
        let mut missing = Vec::new();
        let mut cursor = id;
        // The filter of the last element of `missing`.
        let mut filter = loop {
            if let Some(filter) = known(&self.known, cursor) {
                let Some(_) = missing.last() else {
                    return filter;
                };
                // `cursor` is the parent of the last element missing.
                let mut filter = filter;
                filter.insert_element(dom, cursor);
                break filter;
            }
            missing.push(cursor);
            match parent_element(cursor) {
                Some(parent) if missing.len() <= node_count => cursor = parent,
                _ => break AncestorFilter::EMPTY,
            }
        };
        for (i, &node) in missing.iter().enumerate().rev() {
            if let Some(slot) = self.known.get_mut(D::index(node)) {
                *slot = Some(filter);
            }
            if i > 0 {
                // The next element is a child of this one.
                filter.insert_element(dom, node);
            }
        }
        filter
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_stylesheet;
    use crate::selectors::InteractionState;
    use lumen_limits::ResourceLimits;

    fn selectors(css: &str) -> Vec<Selector> {
        parse_stylesheet(css, &ResourceLimits::default())
            .unwrap()
            .rules
            .into_iter()
            .flat_map(|rule| rule.selectors)
            .collect()
    }

    #[test]
    fn the_filter_never_rejects_a_selector_that_matches() {
        let limits = ResourceLimits::default();
        let html = "<html><body class=page><nav id=top class='nav main'><ul><li class=item>\
                    <a href=#>x</a><span>y</span></li></ul></nav><DIV class=Box><p>t</p></DIV>\
                    <svg><foreignObject><b>z</b></foreignObject></svg></body></html>";
        let doc = lumen_html::parse_html(html, &limits).unwrap().document;
        let list = selectors(
            ".nav .item a {} #top li > a {} nav ul span {} .page div p {} body .Box p {} \
             .item a + span {} .nav li ~ span {} svg foreignObject b {} .page > nav .item {} \
             :is(.nav) a {} .nav :is(.item a) {} html .page .missing a {} DIV P {}",
        );
        let state = InteractionState::default();
        let mut filters = AncestorFilters::default();
        let mut rejected = 0;
        for node in DomView::descendants(&doc, doc.root()) {
            if !DomView::is_element(&doc, node) {
                continue;
            }
            let filter = filters.of(&doc, node);
            for selector in &list {
                let keys = selector_ancestor_keys(selector);
                let may = filter.may_hold_all(&keys);
                if selector.matches_view_with_state(&doc, node, &state) {
                    assert!(may, "{selector:?} matches but was filtered out");
                } else if !may {
                    rejected += 1;
                }
            }
        }
        assert!(rejected > 20, "the filter rejected only {rejected}");
    }

    #[test]
    fn selectors_require_the_keys_of_their_ancestor_compounds_only() {
        let keys = |css: &str| selector_ancestor_keys(&selectors(css)[0]).len();
        assert_eq!(keys("a {}"), 0);
        assert_eq!(keys(".a .b {}"), 1);
        assert_eq!(keys("div.a#b > p .c {}"), 4);
        // Siblings are not ancestors; the ancestors of a sibling are.
        assert_eq!(keys(".a + .b {}"), 0);
        assert_eq!(keys(".a .b + .c {}"), 1);
        assert_eq!(keys(".a + .b .c {}"), 1);
        assert_eq!(keys(":host(.x) .a {}"), 0);
        assert_eq!(
            keys(".a .b .c .d .e .f .g .h .i .j .k {}"),
            MAX_SELECTOR_KEYS
        );
    }

    #[test]
    fn filters_follow_the_ancestors_of_each_element() {
        let limits = ResourceLimits::default();
        let html = "<html><body><div class=a><p class=b>1</p></div><div class=c><p>2</p></div>\
                    </body></html>";
        let doc = lumen_html::parse_html(html, &limits).unwrap().document;
        let ps: Vec<_> = DomView::descendants(&doc, doc.root())
            .into_iter()
            .filter(|&n| DomView::tag_name(&doc, n) == Some("p"))
            .collect();
        let mut filters = AncestorFilters::default();
        // The second paragraph first, so the first finds its body already known.
        let second = filters.of(&doc, ps[1]);
        let first = filters.of(&doc, ps[0]);
        let class = |name: &str| key_bits(KeyKind::Class, name);
        assert!(first.holds(class("a")) && !first.holds(class("b")));
        assert!(second.holds(class("c")));
        assert!(first.holds(key_bits(KeyKind::Tag, "BODY")));
        filters.clear();
        assert_eq!(filters.of(&doc, ps[0]), first);
    }
}
