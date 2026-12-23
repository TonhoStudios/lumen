//! Sheets that scripts change through the CSSOM (`style.sheet.insertRule(...)`).
//!
//! CSS-in-JS libraries add their rules this way in production instead of writing text into
//! the element. The first change gives the sheet a list of rules of its own, which from then
//! on styles the page in place of the element's text or of the linked file. As in browsers,
//! the list lasts until the element's text (or the link's address) changes.

use std::hash::{DefaultHasher, Hash, Hasher};

use lumen_error::{ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind};

use super::{Document, NodeId};

/// The rules of a sheet that scripts changed.
#[derive(Debug, Clone, Default)]
pub(super) struct SheetRules {
    /// A hash of the text or address the sheet had when the list was made.
    source: u64,
    rules: Vec<String>,
    /// The id of each rule, which it keeps while others come and go. The rules the sheet was
    /// written with have their places in it as ids.
    ids: Vec<usize>,
    next_id: usize,
}

impl Document {
    /// A hash of what gives the sheet of `node` its rules: the text of a `<style>` element or
    /// the address of a `<link>`.
    #[must_use]
    pub fn sheet_source(&self, node: NodeId) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.collect_text_children(node).hash(&mut hasher);
        self.get_attribute(node, "href")
            .map(str::trim)
            .hash(&mut hasher);
        hasher.finish()
    }

    /// The text a `<style>` element was written with.
    #[must_use]
    pub fn style_text(&self, node: NodeId) -> String {
        self.collect_text_children(node)
    }

    /// The rules of the sheet of `node` when scripts changed it, `None` while the sheet is
    /// what the element's text or the linked file says.
    #[must_use]
    pub fn changed_sheet_rules(&self, node: NodeId) -> Option<&[String]> {
        self.sheet_rules
            .get(&node)
            .filter(|sheet| sheet.source == self.sheet_source(node))
            .map(|sheet| sheet.rules.as_slice())
    }

    /// The ids of the rules [`Self::changed_sheet_rules`] gives. While that is `None`, the id
    /// of a rule is its place in the sheet.
    #[must_use]
    pub fn changed_sheet_rule_ids(&self, node: NodeId) -> Option<&[usize]> {
        self.sheet_rules
            .get(&node)
            .filter(|sheet| sheet.source == self.sheet_source(node))
            .map(|sheet| sheet.ids.as_slice())
    }

    /// The rule with `id` in the list scripts changed, `None` once it is gone. `source` is what
    /// [`Self::sheet_source`] gives now: a list made from another one no longer counts.
    #[must_use]
    pub fn changed_sheet_rule(&self, node: NodeId, source: u64, id: usize) -> Option<&str> {
        let sheet = self
            .sheet_rules
            .get(&node)
            .filter(|sheet| sheet.source == source)?;
        let at = sheet.ids.iter().position(|known| *known == id)?;
        sheet.rules.get(at).map(String::as_str)
    }

    /// How often scripts replaced the text of a rule. While it stays the same, the text a rule
    /// was read with holds.
    #[must_use]
    pub const fn rule_edits(&self) -> u64 {
        self.rule_edits
    }

    /// Replaces the text of the rule with `id` in `node`'s sheet, which has a list of its own.
    /// Returns whether there is such a rule.
    ///
    /// # Errors
    ///
    /// The `CSS_BYTES` limit error when the sheet would grow beyond the document's budget.
    pub fn replace_sheet_rule(
        &mut self,
        node: NodeId,
        id: usize,
        rule: String,
    ) -> Result<bool, LumenError> {
        let Some((at, count, old)) = self.sheet_rules.get(&node).and_then(|sheet| {
            let at = sheet.ids.iter().position(|known| *known == id)?;
            Some((at, sheet.rules.len(), sheet.rules.get(at)?.len()))
        }) else {
            return Ok(false);
        };
        self.check_sheet_budget(count, rule.len().saturating_sub(old))?;
        self.sheet_rule_bytes = self
            .sheet_rule_bytes
            .saturating_sub(old)
            .saturating_add(rule.len());
        if let Some(sheet) = self.sheet_rules.get_mut(&node) {
            sheet.rules[at] = rule;
        }
        self.revision += 1;
        self.rule_edits += 1;
        Ok(true)
    }

    /// Gives the sheet of `node` its own list of rules, for scripts to change.
    ///
    /// # Errors
    ///
    /// The `CSS_RULES` or `CSS_BYTES` limit errors when the rules exceed the document's budgets.
    pub fn set_sheet_rules(&mut self, node: NodeId, rules: Vec<String>) -> Result<(), LumenError> {
        self.drop_sheet_rules(node);
        let bytes = rules.iter().map(String::len).sum::<usize>();
        self.check_sheet_budget(rules.len(), bytes)?;
        self.sheet_rule_bytes = self.sheet_rule_bytes.saturating_add(bytes);
        self.revision += 1;
        let source = self.sheet_source(node);
        let next_id = rules.len();
        let sheet = SheetRules {
            source,
            rules,
            ids: (0..next_id).collect(),
            next_id,
        };
        self.sheet_rules.insert(node, sheet);
        Ok(())
    }

    /// Checks that a sheet may have `rules` rules, `added` bytes more than now.
    fn check_sheet_budget(&self, rules: usize, added: usize) -> Result<(), LumenError> {
        check_limit(LimitKind::CssRules, rules, self.limits.max_css_rules)
            .and_then(|()| {
                check_limit(
                    LimitKind::CssBytes,
                    self.sheet_rule_bytes.saturating_add(added),
                    self.limits.max_css_bytes,
                )
            })
            .map_err(|violation| {
                lumen_error::record(
                    ErrorTier::Medium,
                    Subsystem::Dom,
                    violation.kind.as_str(),
                    format!("inserted CSS rules: {violation}"),
                )
            })
    }

    /// Inserts `rule` at `index` of the rules of `node`'s sheet and returns the index. A sheet
    /// with no list of its own starts one that is empty (see [`Self::set_sheet_rules`]).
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
        let rules = self.changed_sheet_rules(node).map(<[String]>::len);
        if index > rules.unwrap_or(0) {
            return Err(lumen_error::record(
                ErrorTier::Low,
                Subsystem::Dom,
                "CSSOM_INDEX_SIZE",
                format!(
                    "insertRule index {index} is past the {} rules of the sheet",
                    rules.unwrap_or(0)
                ),
            ));
        }
        if rules.is_none() {
            self.set_sheet_rules(node, Vec::new())?;
        }
        self.check_sheet_budget(rules.unwrap_or(0) + 1, rule.len())?;
        if let Some(sheet) = self.sheet_rules.get_mut(&node) {
            sheet.rules.insert(index, rule.to_string());
            sheet.ids.insert(index, sheet.next_id);
            sheet.next_id += 1;
            self.sheet_rule_bytes = self.sheet_rule_bytes.saturating_add(rule.len());
            self.revision += 1;
        }
        Ok(index)
    }

    /// Removes the rule at `index` of `node`'s sheet, which has a list of its own.
    ///
    /// # Errors
    ///
    /// `CSSOM_INDEX_SIZE` when there is no rule at `index`.
    pub fn delete_sheet_rule(&mut self, node: NodeId, index: usize) -> Result<(), LumenError> {
        let present = self
            .changed_sheet_rules(node)
            .is_some_and(|rules| index < rules.len());
        let Some(sheet) = self.sheet_rules.get_mut(&node).filter(|_| present) else {
            return Err(lumen_error::record(
                ErrorTier::Low,
                Subsystem::Dom,
                "CSSOM_INDEX_SIZE",
                format!("deleteRule index {index} is past the end of the sheet"),
            ));
        };
        let removed = sheet.rules.remove(index);
        sheet.ids.remove(index);
        self.sheet_rule_bytes = self.sheet_rule_bytes.saturating_sub(removed.len());
        self.revision += 1;
        Ok(())
    }

    /// Forgets the list of rules of a node's sheet.
    pub(super) fn drop_sheet_rules(&mut self, node: NodeId) {
        if let Some(sheet) = self.sheet_rules.remove(&node) {
            let bytes: usize = sheet.rules.iter().map(String::len).sum();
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

    /// The CSS of a sheet scripts changed.
    pub(super) fn changed_sheet_css(&self, node: NodeId) -> Option<String> {
        self.changed_sheet_rules(node).map(|rules| rules.join("\n"))
    }

    /// The CSS a `<style>` element contributes: its text, or its rules once scripts changed them.
    pub(super) fn style_element_css(&self, node: NodeId) -> String {
        self.changed_sheet_css(node)
            .unwrap_or_else(|| self.collect_text_children(node))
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
            doc.changed_sheet_rules(style).expect("rules"),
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
        assert_eq!(
            doc.changed_sheet_rules(style).expect("rules"),
            ["b { color: red }"]
        );
        assert!(doc.delete_sheet_rule(style, 3).is_err());

        // A rule keeps its id, and an id is not used again.
        assert_eq!(doc.changed_sheet_rule_ids(style), Some(&[0][..]));
        doc.insert_sheet_rule(style, 0, "c {}").expect("insert");
        assert_eq!(doc.changed_sheet_rule_ids(style), Some(&[2, 0][..]));
        let edits = doc.rule_edits();
        assert_eq!(doc.replace_sheet_rule(style, 0, "d {}".into()), Ok(true));
        assert_eq!(doc.replace_sheet_rule(style, 1, "e {}".into()), Ok(false));
        assert_eq!(doc.rule_edits(), edits + 1);
        let source = doc.sheet_source(style);
        assert_eq!(doc.changed_sheet_rule(style, source, 0), Some("d {}"));
        assert_eq!(doc.changed_sheet_rule(style, source ^ 1, 0), None);
        doc.delete_sheet_rule(style, 0).expect("delete");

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
    fn a_new_text_or_address_replaces_the_changed_rules() {
        let mut doc = Document::new(ResourceLimits::strict_for_tests());
        let root = doc.root();
        let style = doc.create_element("style", &[]).expect("style");
        let link = doc
            .create_element("link", &[("rel", "stylesheet"), ("href", "a.css")])
            .expect("link");
        doc.append_child(root, style).expect("append");
        doc.append_child(root, link).expect("append link");
        doc.set_text_content(style, "a {} b {}").expect("text");
        doc.set_sheet_rules(style, vec!["b {}".into()])
            .expect("set");
        doc.set_sheet_rules(link, vec!["c {}".into()]).expect("set");
        assert_eq!(
            doc.collect_stylesheet_sources(),
            [
                StylesheetSource::Inline("b {}".into()),
                StylesheetSource::Inline("c {}".into())
            ]
        );

        let before = doc.revision();
        doc.set_text_content(style, "d {}").expect("text");
        assert!(doc.revision() > before);
        doc.set_attribute(link, "href", "b.css").expect("href");
        assert_eq!(
            doc.collect_stylesheet_sources(),
            [
                StylesheetSource::Inline("d {}".into()),
                StylesheetSource::ExternalHref("b.css".into())
            ]
        );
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
