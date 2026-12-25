//! `<link rel="stylesheet">` elements that scripts insert into the document, which is how
//! bundles load the CSS of their chunks before rendering the components that use it.
//!
//! The sheet is fetched through the host's fetch resolver as a no-cors style request, then the
//! element's `load` handlers run (`error` when the server refuses it). The host takes the loaded
//! sheets with [`ScriptContext::take_inserted_stylesheets`] and styles the document with them.
//! Each sheet is bounded by `max_css_bytes`, and the count of sheets by
//! `max_subresources_per_document`.

use lumen_dom::{Document, NodeId};
use lumen_error::{ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind};

use super::{ScriptContext, ScriptFetchKind, ScriptFetchRequest, ScriptReferrer};

/// Sheets loaded for inserted `<link>` elements.
#[derive(Debug, Clone, Default)]
pub(crate) struct InsertedStylesheets {
    /// `(href, css)` pairs not yet taken by the host.
    loaded: Vec<(String, String)>,
    count: usize,
    limit_logged: bool,
}

impl InsertedStylesheets {
    /// How many sheets inserted links asked for.
    pub(super) fn count(&self) -> usize {
        self.count
    }
}

/// The address of the sheet `node` loads, when it is a stylesheet link with one.
pub(super) fn stylesheet_href(doc: &Document, node: NodeId) -> Option<&str> {
    let is_stylesheet = doc.get_attribute(node, "rel").is_some_and(|rel| {
        rel.split_whitespace()
            .any(|token| token.eq_ignore_ascii_case("stylesheet"))
    });
    doc.get_attribute(node, "href")
        .map(str::trim)
        .filter(|href| is_stylesheet && !href.is_empty())
}

/// What became of an inserted `<link>`.
pub(super) enum LinkOutcome {
    /// Not a stylesheet link, or one with nothing to load: it fires `load` as before.
    Other,
    Loaded,
    Failed,
}

impl ScriptContext {
    /// Sheets of inserted `<link rel="stylesheet">` elements loaded since the last call, as
    /// `(href, css)` with `href` as the element gives it.
    pub fn take_inserted_stylesheets(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.inserted_stylesheets.loaded)
    }

    /// Whether sheets of inserted links wait for [`Self::take_inserted_stylesheets`].
    pub fn has_inserted_stylesheets(&self) -> bool {
        !self.inserted_stylesheets.loaded.is_empty()
    }

    /// The text of the linked sheet at `href`, once loaded.
    pub(crate) fn linked_sheet_text(&self, href: &str) -> Option<&str> {
        self.inserted_stylesheets
            .loaded
            .iter()
            .rev()
            .find(|(loaded, _)| loaded == href)
            .map(|(_, css)| css.as_str())
            .or_else(|| self.computed_styles.external_text(href))
    }

    /// Loads the sheet of an inserted `<link>` when it is a stylesheet link.
    pub(super) fn load_inserted_link(&mut self, doc: &Document, node: NodeId) -> LinkOutcome {
        let Some(href) = stylesheet_href(doc, node) else {
            return LinkOutcome::Other;
        };
        let Some(resolver) = self.fetch_resolver.0.clone() else {
            return LinkOutcome::Other;
        };
        let href = href.to_owned();
        let number = self.inserted_stylesheets.count.saturating_add(1);
        if let Err(violation) = check_limit(
            LimitKind::SubresourcesPerDocument,
            number,
            self.limits.max_subresources_per_document,
        ) {
            if !self.inserted_stylesheets.limit_logged {
                self.inserted_stylesheets.limit_logged = true;
                self.note_inserted_error(LumenError::new(
                    ErrorTier::Medium,
                    Subsystem::Css,
                    violation.kind.as_str(),
                    format!("an inserted stylesheet was not loaded: {violation}"),
                ));
            }
            return LinkOutcome::Failed;
        }
        self.inserted_stylesheets.count = number;
        let request = ScriptFetchRequest {
            url: href.clone(),
            method: "GET".to_string(),
            headers: Vec::new(),
            body: None,
            kind: ScriptFetchKind::Style,
            referrer: ScriptReferrer::of_element(doc, node),
            document_url: Some(self.location_href.clone()),
        };
        let response = match self.load_for_element(&resolver, &request) {
            Ok(response) => response,
            Err(err) => {
                self.note_inserted_error(LumenError::new(
                    ErrorTier::Low,
                    err.subsystem,
                    err.code,
                    format!("an inserted stylesheet did not load: {}", err.message),
                ));
                return LinkOutcome::Failed;
            }
        };
        if !(200..300).contains(&response.status) {
            self.note_inserted_error(LumenError::new(
                ErrorTier::Medium,
                Subsystem::Css,
                "INSERTED_STYLESHEET_HTTP_STATUS",
                format!("the server answered HTTP {}", response.status),
            ));
            return LinkOutcome::Failed;
        }
        if let Err(violation) = check_limit(
            LimitKind::CssBytes,
            response.body.len(),
            self.limits.max_css_bytes,
        ) {
            self.note_inserted_error(LumenError::new(
                ErrorTier::Medium,
                Subsystem::Css,
                violation.kind.as_str(),
                format!("an inserted stylesheet was not used: {violation}"),
            ));
            return LinkOutcome::Failed;
        }
        self.inserted_stylesheets.loaded.push((href, response.body));
        self.rule_lists.clear();
        LinkOutcome::Loaded
    }
}
