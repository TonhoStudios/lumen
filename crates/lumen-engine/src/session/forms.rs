//! HTML form ownership, required controls and URL-encoded document navigation.
use super::*;
use crate::net_loader::NavigationRequest;
use std::collections::HashSet;

fn ancestor(doc: &Document, id: NodeId, tag: &str) -> Option<NodeId> {
    std::iter::successors(Some(id), |n| doc.parent_element(*n))
        .find(|n| doc.tag_name(*n) == Some(tag))
}

pub(super) fn owner(doc: &Document, id: NodeId) -> Option<NodeId> {
    if let Some(name) = doc.get_attribute(id, "form") {
        return doc
            .get_element_by_id(name)
            .filter(|n| doc.tag_name(*n) == Some("form"));
    }
    ancestor(doc, id, "form")
}

fn controls(doc: &Document, form: NodeId) -> Vec<NodeId> {
    let form_id = doc
        .get_attribute(form, "id")
        .filter(|name| !name.is_empty() && doc.get_element_by_id(name) == Some(form));
    doc.descendants(doc.root())
        .into_iter()
        .filter(|id| {
            matches!(
                doc.tag_name(*id),
                Some("input" | "select" | "button" | "textarea")
            ) && match doc.get_attribute(*id, "form") {
                Some(explicit) => Some(explicit) == form_id,
                None => ancestor(doc, *id, "form") == Some(form),
            }
        })
        .collect()
}

pub(super) fn disabled(doc: &Document, id: NodeId) -> bool {
    if doc.get_attribute(id, "disabled").is_some() {
        return true;
    }
    let mut child = id;
    while let Some(parent) = doc.parent_element(child) {
        if doc.tag_name(parent) == Some("fieldset")
            && doc.get_attribute(parent, "disabled").is_some()
        {
            let first_legend = doc
                .children(parent)
                .into_iter()
                .find(|n| doc.tag_name(*n) == Some("legend"));
            if Some(child) != first_legend {
                return true;
            }
        }
        child = parent;
    }
    false
}

pub(super) fn label_target(doc: &Document, start: NodeId) -> Option<NodeId> {
    let label = ancestor(doc, start, "label")?;
    let target = if let Some(name) = doc.get_attribute(label, "for") {
        doc.get_element_by_id(name)?
    } else {
        doc.descendants(label)
            .into_iter()
            .find(|n| is_form_control_focusable(doc, *n))?
    };
    is_form_control_focusable(doc, target).then_some(target)
}

pub(super) fn is_submit_button(doc: &Document, id: NodeId) -> bool {
    let kind = doc.get_attribute(id, "type").unwrap_or("");
    match doc.tag_name(id) {
        Some("button") => {
            !kind.eq_ignore_ascii_case("button") && !kind.eq_ignore_ascii_case("reset")
        }
        Some("input") => kind.eq_ignore_ascii_case("submit"),
        _ => false,
    }
}

pub(super) fn submit_button_form(doc: &Document, id: NodeId) -> Option<NodeId> {
    if !is_submit_button(doc, id) || disabled(doc, id) {
        return None;
    }
    owner(doc, id)
}

fn selected_values(doc: &Document, select: NodeId) -> Vec<String> {
    let multiple = doc.get_attribute(select, "multiple").is_some();
    let current = doc.get_attribute(select, "value");
    let mut selected = Vec::new();
    let mut fallback = None;
    let mut explicit = false;
    for id in doc.descendants(select) {
        if doc.tag_name(id) != Some("option") {
            continue;
        }
        let value = doc
            .get_attribute(id, "value")
            .map(str::to_owned)
            .unwrap_or_else(|| doc.text_content(id).trim().to_owned());
        let enabled = doc.get_attribute(id, "disabled").is_none()
            && !doc.parent_element(id).is_some_and(|p| {
                doc.tag_name(p) == Some("optgroup") && doc.get_attribute(p, "disabled").is_some()
            });
        if enabled && !multiple && fallback.is_none() {
            fallback = Some(value.clone());
        }
        let chosen = if let Some(v) = current.filter(|_| !multiple) {
            v == value
        } else {
            doc.get_attribute(id, "selected").is_some()
        };
        if chosen {
            explicit = true;
            if !multiple {
                selected.clear();
            }
            if enabled {
                selected.push(value);
            }
        }
    }
    if !multiple && !explicit {
        selected.extend(fallback);
    }
    selected
}

fn first_invalid(doc: &Document, form: NodeId, submitter: Option<NodeId>) -> Option<NodeId> {
    if doc.get_attribute(form, "novalidate").is_some()
        || submitter.is_some_and(|n| doc.get_attribute(n, "formnovalidate").is_some())
    {
        return None;
    }
    let enabled: Vec<_> = controls(doc, form)
        .into_iter()
        .filter(|n| !disabled(doc, *n))
        .collect();
    let required_groups: HashSet<_> = enabled
        .iter()
        .filter(|n| is_radio_element(doc, **n) && doc.get_attribute(**n, "required").is_some())
        .filter_map(|n| doc.get_attribute(*n, "name"))
        .filter(|s| !s.is_empty())
        .collect();
    let checked_groups: HashSet<_> = enabled
        .iter()
        .filter(|n| is_radio_element(doc, **n) && doc.get_attribute(**n, "checked").is_some())
        .filter_map(|n| doc.get_attribute(*n, "name"))
        .filter(|s| !s.is_empty())
        .collect();
    enabled.into_iter().find(|&id| {
        let required = doc.get_attribute(id, "required").is_some();
        if is_radio_element(doc, id) {
            let name = doc.get_attribute(id, "name").unwrap_or("");
            return if name.is_empty() {
                required && doc.get_attribute(id, "checked").is_none()
            } else {
                required_groups.contains(name) && !checked_groups.contains(name)
            };
        }
        if !required {
            return false;
        }
        if is_checkbox_element(doc, id) {
            return doc.get_attribute(id, "checked").is_none();
        }
        if is_select_element(doc, id) {
            return !selected_values(doc, id)
                .iter()
                .any(|value| !value.is_empty());
        }
        if doc.get_attribute(id, "readonly").is_some() {
            return false;
        }
        if doc.tag_name(id) == Some("textarea") {
            return doc.textarea_value(id).is_empty();
        }
        is_editable_text_control(doc, id) && doc.get_attribute(id, "value").unwrap_or("").is_empty()
    })
}

mod encoding;

impl NavigatorSession {
    pub(super) fn submit_implicitly(
        &mut self,
        form: NodeId,
        include_png: bool,
    ) -> Result<bool, LumenError> {
        let doc = self.current_doc.as_ref().expect("active form");
        let fields = controls(doc, form);
        let submitter = fields.iter().copied().find(|n| is_submit_button(doc, *n));
        if let Some(button) = submitter {
            if disabled(doc, button) {
                return Ok(false);
            }
            let (allow, mutated) = self.dispatch_ui_event(&ScriptEvent {
                kind: ScriptEventKind::Click,
                target: button,
                key: None,
                value: None,
            });
            if !allow {
                if mutated {
                    self.render_current_internal(include_png, true)?;
                }
                return Ok(mutated);
            }
        } else if fields
            .iter()
            .filter(|n| doc.tag_name(**n) == Some("input") && is_editable_text_control(doc, **n))
            .count()
            > 1
        {
            return Ok(false);
        }
        self.submit_form(form, submitter, include_png)?;
        Ok(true)
    }

    pub(super) fn submit_form(
        &mut self,
        form: NodeId,
        submitter: Option<NodeId>,
        include_png: bool,
    ) -> Result<(), LumenError> {
        let doc = self.current_doc.as_ref().expect("active form");
        if let Some(id) = first_invalid(doc, form, submitter) {
            self.focus_node(Some(id))?;
            self.render_current_internal(include_png, true)?;
            return Ok(());
        }
        let (allowed, _) = self.dispatch_ui_event(&ScriptEvent {
            kind: ScriptEventKind::Submit,
            target: form,
            key: None,
            value: None,
        });
        if !allowed {
            self.render_current_internal(include_png, true)?;
            return Ok(());
        }
        let doc = self.current_doc.as_ref().expect("active form");
        let attr = |button_attr, form_attr| {
            submitter
                .and_then(|n| doc.get_attribute(n, button_attr))
                .or_else(|| doc.get_attribute(form, form_attr))
                .unwrap_or("")
                .trim()
        };
        self.check_navigation_allowed()?;
        let action = attr("formaction", "action");
        let post = attr("formmethod", "method").eq_ignore_ascii_case("post");
        let enctype = attr("formenctype", "enctype");
        if post
            && !enctype.is_empty()
            && !enctype.eq_ignore_ascii_case("application/x-www-form-urlencoded")
        {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Engine,
                "FORM_ENCODING_UNSUPPORTED",
                "unsupported form encoding",
            ));
        }
        let limits = &self.options.limits;
        let mut url = if let Some(base) = &self.base_url {
            base.resolve(action, limits)?
        } else if has_http_scheme(action) {
            ParsedUrl::parse(action, limits)?
        } else {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Engine,
                "FORM_ACTION_UNSUPPORTED",
                "form submission requires an HTTP or HTTPS target",
            ));
        };
        if !matches!(url.scheme(), UrlScheme::Http | UrlScheme::Https) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Engine,
                "FORM_ACTION_UNSUPPORTED",
                "form submission requires an HTTP or HTTPS target",
            ));
        }
        let (limit, kind) = if post {
            (limits.max_http_body_bytes, LimitKind::HttpBodyBytes)
        } else {
            (limits.max_url_bytes, LimitKind::UrlBytes)
        };
        let data = encoding::encode(doc, form, submitter, limit, kind)?;
        if !post {
            url = url.resolve(&format!("?{data}"), limits)?;
        }
        let request = NavigationRequest {
            images: Default::default(),
            post_body: post.then_some(data.as_str()),
            referrer_policy: self.image_state.referrer_policy(doc),
            initiator: Some(
                self.base_url
                    .as_ref()
                    .filter(|u| u.scheme() != UrlScheme::File)
                    .map_or_else(|| "null".into(), ParsedUrl::origin_string),
            ),
        };
        self.cancel_active_loads();
        let assets = load_assets_for_parsed_url_with_cookies(
            &url,
            request,
            None,
            &self.active_cancel,
            &mut self.next_request_id,
            &self.options,
            Some(&self.cookie_jar),
        )?;
        self.load_entry_internal(entry_from_assets(assets), true, include_png)?;
        Ok(())
    }
}
