//! Styles of single elements, computed when they are asked for.

use std::collections::HashMap;

use lumen_dom::{Document, NodeId};
use lumen_error::LumenError;
use lumen_limits::ResourceLimits;

use crate::cascade::{ElementCascade, LineHeightSpec};
use crate::selectors::{DomView, InteractionState, PseudoElement};
use crate::types::{ComputedStyle, MediaContext, Stylesheet};

/// The styles of some elements of a document. The style of an element depends on the rules that
/// match it and on its ancestors alone, so a script that changes the page and reads one style
/// back does not wait for the cascade of every other element.
///
/// The values hold for one state of the document: [`Self::clear`] them after a change of it, and
/// make a new set after a change of the sheets.
#[derive(Debug, Clone)]
pub struct ElementStyles {
    cascade: ElementCascade,
    state: InteractionState,
    computed: HashMap<NodeId, (ComputedStyle, LineHeightSpec)>,
}

impl ElementStyles {
    /// Starts without any style computed. The same `stylesheets` go to [`Self::style`];
    /// `viewport` sizes their `vw`, `vh`, `vmin` and `vmax` lengths.
    #[must_use]
    pub fn new(
        stylesheets: &[Stylesheet],
        viewport: MediaContext,
        limits: &ResourceLimits,
    ) -> Self {
        Self {
            cascade: ElementCascade::new(stylesheets, limits),
            state: InteractionState {
                viewport,
                ..InteractionState::default()
            },
            computed: HashMap::new(),
        }
    }

    /// Uses `containers`, the query containers as the page's layout sized them, for
    /// `@container` rules; styles computed with other sizes are forgotten.
    pub fn set_containers(&mut self, containers: &crate::container::ContainerSizes) {
        if self.state.containers != *containers {
            self.state.containers = containers.clone();
            self.clear();
        }
    }

    /// Forgets every style, for a document that changed.
    pub fn clear(&mut self) {
        self.computed.clear();
        self.cascade.reset();
    }

    /// The style of `node`, or `None` when it is not an element of the page.
    pub fn style(
        &mut self,
        doc: &Document,
        stylesheets: &[Stylesheet],
        node: NodeId,
        limits: &ResourceLimits,
    ) -> Result<Option<&ComputedStyle>, LumenError> {
        if !doc.is_element(node) {
            return Ok(None);
        }
        // The root of the document comes first, as `rem` lengths need its font size.
        let mut chain = Vec::new();
        let mut current = Some(node);
        while let Some(id) = current.filter(|id| !self.computed.contains_key(id)) {
            chain.push(id);
            current = doc.composed_parent(id);
        }
        if current.is_none() && chain.last() != Some(&doc.root()) {
            return Ok(None);
        }
        for id in chain.into_iter().rev() {
            let entry = if doc.is_element(id) {
                let parent = doc
                    .composed_parent(id)
                    .and_then(|parent| self.computed.get(&parent))
                    .map(|(style, line_height)| (style, *line_height));
                self.cascade
                    .compute(doc, id, stylesheets, &self.state, limits, parent)?
            } else {
                (ComputedStyle::default(), LineHeightSpec::Normal)
            };
            self.computed.insert(id, entry);
        }
        Ok(self.computed.get(&node).map(|(style, _)| style))
    }

    /// The style of the `::before` or `::after` pseudo-element of `node`, or `None` when `node`
    /// is not an element of the page. Its `content` is `None` when it generates no box.
    pub fn pseudo_style(
        &mut self,
        doc: &Document,
        stylesheets: &[Stylesheet],
        node: NodeId,
        pseudo: PseudoElement,
        limits: &ResourceLimits,
    ) -> Result<Option<ComputedStyle>, LumenError> {
        let Some(element_style) = self.style(doc, stylesheets, node, limits)?.cloned() else {
            return Ok(None);
        };
        Ok(Some(self.cascade.compute_pseudo(
            doc,
            node,
            pseudo,
            stylesheets,
            &self.state,
            limits,
            &element_style,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cascade::compute_styles;
    use crate::parser::parse_stylesheet;

    #[test]
    fn single_styles_equal_those_of_the_whole_cascade() {
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let html = doc.create_element("html", &[]).unwrap();
        let body = doc.create_element("body", &[("class", "dark")]).unwrap();
        let list = doc
            .create_element("ul", &[("style", "font-size: 1.5em")])
            .unwrap();
        let item = doc.create_element("li", &[("id", "item")]).unwrap();
        let link = doc.create_element("a", &[("href", "/")]).unwrap();
        for (parent, child) in [
            (doc.root(), html),
            (html, body),
            (body, list),
            (list, item),
            (item, link),
        ] {
            doc.append_child(parent, child).unwrap();
        }
        let sheets = [
            "html { font-size: 20px; --gap: 3px } .dark { color: #eee; line-height: 1.5 }",
            "#item { padding: var(--gap); width: 2rem } li { padding: 9px } a { color: inherit !important }",
        ]
        .map(|css| parse_stylesheet(css, &limits).unwrap());

        let whole = compute_styles(&doc, &sheets, &limits).unwrap();
        let mut single = ElementStyles::new(&sheets, MediaContext::default(), &limits);
        for node in [link, html, item, body, list] {
            let style = single.style(&doc, &sheets, node, &limits).unwrap();
            assert_eq!(
                style,
                whole.get(node.0 as usize),
                "{:?}",
                doc.tag_name(node)
            );
        }
        assert_eq!(
            single.style(&doc, &sheets, doc.root(), &limits).unwrap(),
            None
        );

        // A changed document needs the styles computed again.
        doc.set_attribute(body, "class", "").unwrap();
        single.clear();
        let whole = compute_styles(&doc, &sheets, &limits).unwrap();
        let style = single.style(&doc, &sheets, link, &limits).unwrap();
        assert_eq!(style, whole.get(link.0 as usize));
    }
}
