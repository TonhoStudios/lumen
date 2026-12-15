//! Rules that scripts insert into a `<style>` element's sheet through the CSSOM
//! (`style.sheet.insertRule(...)`).
//!
//! CSS-in-JS libraries add their rules this way in production instead of writing text into
//! the element. The rules live beside the element's text: the sheet that styles the page is
//! the element's text followed by its inserted rules, and `cssRules` lists the inserted
//! rules. Replacing a `<style>` element's text keeps them.

use lumen_error::{ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind};

use super::{Document, NodeId};

impl Document {
    /// The rules inserted into the sheet of `node`, in order.
    #[must_use]
    pub fn sheet_rules(&self, node: NodeId) -> &[String] {
        self.sheet_rules.get(&node).map_or(&[], Vec::as_slice)
    }

    /// Inserts `rule` at `index` of the inserted rules of `node` and returns the index.
    ///
    /// # Errors
    ///
    /// `CSSOM_INDEX_SIZE` when `index` is past the end, and the `CSS_RULES` or `CSS_BYTES`
    /// limit errors when the sheet would grow beyond the document's budgets.
    pub fn insert_sheet_rule(
        &mut self,
        node: NodeId,
        index: usize,
        rule: &str,
    ) -> Result<usize, LumenError> {
        let rules = self.sheet_rules.get(&node).map_or(0, Vec::len);
        if index > rules {
            return Err(lumen_error::record(
                ErrorTier::Low,
                Subsystem::Dom,
                "CSSOM_INDEX_SIZE",
                format!("insertRule index {index} is past the {rules} rules of the sheet"),
            ));
        }
        if let Err(violation) =
            check_limit(LimitKind::CssRules, rules + 1, self.limits.max_css_rules)
        {
            return Err(lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Dom,
                violation.kind.as_str(),
                format!("inserted CSS rules: {violation}"),
            ));
        }
        let bytes = self.sheet_rule_bytes.saturating_add(rule.len());
        if let Err(violation) = check_limit(LimitKind::CssBytes, bytes, self.limits.max_css_bytes) {
            return Err(lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Dom,
                violation.kind.as_str(),
                format!("inserted CSS rules: {violation}"),
            ));
        }
        self.sheet_rule_bytes = bytes;
        self.sheet_rules
            .entry(node)
            .or_default()
            .insert(index, rule.to_string());
        Ok(index)
    }

    /// Removes the inserted rule at `index` of `node`'s sheet.
    ///
    /// # Errors
    ///
    /// `CSSOM_INDEX_SIZE` when there is no rule at `index`.
    pub fn delete_sheet_rule(&mut self, node: NodeId, index: usize) -> Result<(), LumenError> {
        let Some(rules) = self.sheet_rules.get_mut(&node).filter(|r| index < r.len()) else {
            return Err(lumen_error::record(
                ErrorTier::Low,
                Subsystem::Dom,
                "CSSOM_INDEX_SIZE",
                format!("deleteRule index {index} is past the end of the sheet"),
            ));
        };
        let removed = rules.remove(index);
        self.sheet_rule_bytes = self.sheet_rule_bytes.saturating_sub(removed.len());
        Ok(())
    }

    /// Forgets the inserted rules of a node that is being freed.
    pub(super) fn drop_sheet_rules(&mut self, node: NodeId) {
        if let Some(rules) = self.sheet_rules.remove(&node) {
            let bytes: usize = rules.iter().map(String::len).sum();
            self.sheet_rule_bytes = self.sheet_rule_bytes.saturating_sub(bytes);
        }
    }

    /// The elements whose sheets `document.styleSheets` lists, in document order: every
    /// `<style>` and every `<link rel="stylesheet" href>`, outside shadow trees.
    #[must_use]
    pub fn stylesheet_owner_nodes(&self) -> Vec<NodeId> {
        self.active_descendants(self.root)
            .into_iter()
            .filter(|&id| match self.tag_name(id) {
                Some(tag) if tag.eq_ignore_ascii_case("style") => true,
                Some(tag) if tag.eq_ignore_ascii_case("link") => {
                    self.get_attribute(id, "rel").is_some_and(|rel| {
                        rel.split_whitespace()
                            .any(|token| token.eq_ignore_ascii_case("stylesheet"))
                    }) && self
                        .get_attribute(id, "href")
                        .is_some_and(|href| !href.trim().is_empty())
                }
                _ => false,
            })
            .collect()
    }

    /// The CSS a `<style>` element contributes: its text, then its inserted rules.
    pub(super) fn style_element_css(&self, node: NodeId) -> String {
        let mut css = self.collect_text_children(node);
        for rule in self.sheet_rules(node) {
            if !css.is_empty() {
                css.push('\n');
            }
            css.push_str(rule);
        }
        css
    }
}

#[cfg(test)]
mod tests {
    use lumen_limits::ResourceLimits;

    use crate::{Document, StylesheetSource};

    #[test]
    fn inserted_rules_join_the_style_element_sheet() {
        let mut doc = Document::new(ResourceLimits::strict_for_tests());
        let root = doc.root();
        let style = doc.create_element("style", &[]).expect("style");
        doc.append_child(root, style).expect("append");
        assert_eq!(doc.collect_stylesheet_sources(), Vec::new());

        assert_eq!(doc.insert_sheet_rule(style, 0, "b { color: red }"), Ok(0));
        assert_eq!(doc.insert_sheet_rule(style, 0, "a { color: blue }"), Ok(0));
        assert_eq!(
            doc.sheet_rules(style),
            ["a { color: blue }", "b { color: red }"]
        );
        assert_eq!(
            doc.collect_stylesheet_sources(),
            vec![StylesheetSource::Inline(
                "a { color: blue }\nb { color: red }".to_string()
            )]
        );

        assert!(doc.insert_sheet_rule(style, 5, "c {}").is_err());
        doc.delete_sheet_rule(style, 0).expect("delete");
        assert_eq!(doc.sheet_rules(style), ["b { color: red }"]);
        assert!(doc.delete_sheet_rule(style, 3).is_err());

        let link = doc
            .create_element("link", &[("rel", "stylesheet"), ("href", "a.css")])
            .expect("link");
        let icon = doc
            .create_element("link", &[("rel", "icon"), ("href", "a.ico")])
            .expect("icon");
        doc.append_child(root, link).expect("append link");
        doc.append_child(root, icon).expect("append icon");
        assert_eq!(doc.stylesheet_owner_nodes(), vec![style, link]);
    }

    #[test]
    fn inserted_rules_respect_the_rule_budget() {
        let mut limits = ResourceLimits::strict_for_tests();
        limits.max_css_rules = 2;
        let mut doc = Document::new(limits);
        let style = doc.create_element("style", &[]).expect("style");
        doc.insert_sheet_rule(style, 0, "a {}").expect("first");
        doc.insert_sheet_rule(style, 1, "b {}").expect("second");
        let err = doc
            .insert_sheet_rule(style, 2, "c {}")
            .expect_err("over budget");
        assert_eq!(err.code, "CSS_RULES");
    }
}
