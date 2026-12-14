//! `URL` and `URLSearchParams` state.

use super::*;

impl ScriptContext {
    pub(crate) fn url_state(&self, url_id: usize) -> Option<&UrlState> {
        self.urls.get(url_id)
    }

    pub(crate) fn alloc_url_state(
        &mut self,
        parsed: ParsedUrl,
        entries: Vec<(String, String)>,
    ) -> Result<usize, LumenError> {
        let entry_bytes = entries
            .iter()
            .map(|(k, v)| k.len().saturating_add(v.len()).saturating_add(16))
            .fold(24usize, usize::saturating_add);
        self.alloc_heap(
            parsed
                .href
                .len()
                .saturating_add(entry_bytes)
                .saturating_add(48),
        )?;
        let url_id = self.urls.len();
        let sp_id = self.search_params.len();
        self.search_params.push(SearchParamsState {
            entries,
            linked_url_id: Some(url_id),
        });
        self.urls.push(UrlState {
            parsed,
            search_params_id: sp_id,
        });
        Ok(url_id)
    }

    pub(crate) fn update_url_parsed(&mut self, url_id: usize, parsed: ParsedUrl) {
        if let Some(slot) = self.urls.get_mut(url_id) {
            slot.parsed = parsed;
        }
    }

    pub(crate) fn alloc_search_params_state(
        &mut self,
        entries: Vec<(String, String)>,
    ) -> Result<usize, LumenError> {
        let bytes = entries
            .iter()
            .map(|(k, v)| k.len().saturating_add(v.len()).saturating_add(16))
            .fold(24usize, usize::saturating_add);
        self.alloc_heap(bytes)?;
        let sp_id = self.search_params.len();
        self.search_params.push(SearchParamsState {
            entries,
            linked_url_id: None,
        });
        Ok(sp_id)
    }

    pub(crate) fn search_params_len(&self, sp_id: usize) -> usize {
        self.search_params.get(sp_id).map_or(0, |s| s.entries.len())
    }

    pub(crate) fn search_params_entries(&self, sp_id: usize) -> Option<&[(String, String)]> {
        self.search_params.get(sp_id).map(|s| s.entries.as_slice())
    }

    pub(crate) fn replace_search_params_entries(
        &mut self,
        sp_id: usize,
        entries: Vec<(String, String)>,
    ) {
        if let Some(slot) = self.search_params.get_mut(sp_id) {
            slot.entries = entries;
        }
    }

    pub(crate) fn mutate_search_params(
        &mut self,
        sp_id: usize,
        mutator: impl FnOnce(&mut Vec<(String, String)>),
    ) -> Result<(), LumenError> {
        let Some(state) = self.search_params.get(sp_id) else {
            return Ok(());
        };
        let mut next_entries = state.entries.clone();
        let linked_url_id = state.linked_url_id;
        mutator(&mut next_entries);

        let serialized = serialize_query_entries(&next_entries);
        if let Some(url_id) = linked_url_id {
            if let Some(url_state) = self.urls.get(url_id) {
                let mut next_parsed = url_state.parsed.clone();
                next_parsed.search = if serialized.is_empty() {
                    String::new()
                } else {
                    format!("?{serialized}")
                };
                next_parsed.recompute_href();
                if let Err(violation) = check_limit(
                    LimitKind::UrlBytes,
                    next_parsed.href.len(),
                    self.limits.max_url_bytes,
                ) {
                    return Err(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        violation.kind.as_str(),
                        violation.to_string(),
                    ));
                }
                self.urls[url_id].parsed = next_parsed;
            }
        } else if let Err(violation) = check_limit(
            LimitKind::UrlBytes,
            serialized.len(),
            self.limits.max_url_bytes,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }

        if let Some(slot) = self.search_params.get_mut(sp_id) {
            slot.entries = next_entries;
        }
        Ok(())
    }
}

pub(super) fn resolve_relative_http_url(base: &str, rel: &str) -> Option<String> {
    let lower_base = base.to_ascii_lowercase();
    if !(lower_base.starts_with("http://") || lower_base.starts_with("https://")) {
        return None;
    }
    let parsed_base = parse_absolute_url(base, 65_536).ok()?;
    let origin = &parsed_base.origin;
    if origin == "null" {
        return None;
    }
    if rel.starts_with("//") {
        return Some(format!("{}{rel}", parsed_base.protocol));
    }
    if rel.starts_with('/') {
        return Some(format!("{origin}{rel}"));
    }
    if rel.starts_with('?') {
        return Some(format!("{origin}{}{rel}", parsed_base.pathname));
    }
    let dir = match parsed_base.pathname.rfind('/') {
        Some(idx) => &parsed_base.pathname[..=idx],
        None => "/",
    };
    let (rel_path, rel_suffix) = match rel.find(['?', '#']) {
        Some(idx) => (&rel[..idx], &rel[idx..]),
        None => (rel, ""),
    };
    let combined = format!("{dir}{rel_path}");
    let normalized = normalize_url_path(&combined);
    Some(format!("{origin}{normalized}{rel_suffix}"))
}

fn normalize_url_path(path: &str) -> String {
    let mut stack: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            s => stack.push(s),
        }
    }
    let trailing_slash = path.ends_with('/') || path.ends_with("/.") || path.ends_with("/..");
    let mut out = String::from("/");
    out.push_str(&stack.join("/"));
    if trailing_slash && !stack.is_empty() {
        out.push('/');
    }
    out
}
