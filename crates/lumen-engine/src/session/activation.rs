//! Clicks of the user, and what pages ask the session for: other pages, submitted forms and
//! the focus.
//!
//! What a click does is decided by [`ScriptContext::click`], the same code that runs for the
//! clicks of scripts. The session moves the focus, steps `<select>` boxes and loads pages.

use lumen_script::{forms, ClickOutcome, FormSubmission, PageNavigation};

use super::*;
use crate::net_loader::NavigationRequest;

/// How many pages scripts may load one after the other without a click or key of the user.
const MAX_SCRIPT_NAVIGATIONS: u32 = 20;

/// How many warnings a document keeps.
const MAX_WARNINGS: usize = 256;

impl NavigatorSession {
    fn warn(&mut self, err: LumenError) {
        if self.document_warnings.len() < MAX_WARNINGS {
            self.document_warnings.push(err);
        }
    }

    /// Notes that the user clicked or typed: the page may load others again.
    pub(super) fn note_user_input(&mut self) {
        self.script_navigations = 0;
        self.failed_script_navigations.clear();
        self.page_had_input = true;
    }

    /// Runs `work` as a task of the page's scripts, whose failure becomes a warning. Returns
    /// its result and whether the document changed. Without `what`, the name of the task, no
    /// script code runs and it needs no thread.
    fn page_task<T: Send>(
        &mut self,
        what: Option<&str>,
        work: impl FnOnce(&mut ScriptContext, &mut Document) -> Result<T, LumenError> + Send,
    ) -> (Option<T>, bool) {
        let origin = self.document_origin(self.base_url.as_ref());
        let (Some(doc), Some(ctx)) = (self.current_doc.as_mut(), self.script_ctx.as_mut()) else {
            return (None, false);
        };
        ctx.set_origin(&origin);
        ctx.set_viewport_size(self.options.width, self.options.height);
        ctx.clear_dom_mutated();
        let result = match what {
            Some(what) => {
                with_script_stack(ctx, what, |ctx| work(ctx, doc)).and_then(|result| result)
            }
            None => work(ctx, doc),
        };
        self.local_storage_snapshot = ctx.local_storage_snapshot();
        let mutated = ctx.dom_mutated();
        ctx.clear_dom_mutated();
        if mutated {
            self.document_mutated();
        }
        match result {
            Ok(value) => (Some(value), mutated),
            Err(err) => {
                self.warn(err);
                (None, mutated)
            }
        }
    }

    /// Clicks `target` for the user. Returns how it went and whether the document changed.
    pub(super) fn click_node(&mut self, target: NodeId) -> (ClickOutcome, bool) {
        let scripted = match (self.script_ctx.as_ref(), self.current_doc.as_ref()) {
            (Some(ctx), Some(doc)) => ctx.click_runs_scripts(doc, target),
            _ => return Default::default(),
        };
        if scripted {
            self.ensure_layout_rects_synced();
        }
        let (outcome, mutated) = self.page_task(scripted.then_some("a click"), |ctx, doc| {
            ctx.click(doc, target)
        });
        let outcome = outcome.unwrap_or_default();
        if let Some(doc) = self.current_doc.as_ref() {
            for &node in &outcome.checked {
                let checked = doc.get_attribute(node, "checked").is_some();
                self.checked_overrides.insert(node, checked);
            }
        }
        (outcome, mutated)
    }

    /// Clicks `node` with the keyboard and shows what that did.
    pub(super) fn press_node(
        &mut self,
        node: NodeId,
        include_png: bool,
    ) -> Result<bool, LumenError> {
        let (outcome, mutated) = self.click_node(node);
        if self.follow_page_requests(include_png, true)? {
            return Ok(true);
        }
        let changed = mutated || outcome.activated;
        if changed {
            self.render_current_internal(include_png, true)?;
        }
        Ok(changed)
    }

    /// Submits `form` as Enter in one of its text fields does: with its first submit button,
    /// or without one when it has a single text field.
    pub(super) fn submit_implicitly(
        &mut self,
        form: NodeId,
        include_png: bool,
    ) -> Result<bool, LumenError> {
        let Some(doc) = self.current_doc.as_ref() else {
            return Ok(false);
        };
        let fields = || {
            doc.descendants(doc.root()).into_iter().filter(|node| {
                matches!(doc.tag_name(*node), Some("input" | "button"))
                    && forms::form_owner(doc, *node) == Some(form)
            })
        };
        if let Some(button) = fields().find(|node| forms::is_submit_button(doc, *node)) {
            if forms::is_disabled(doc, button) {
                return Ok(false);
            }
            return self.press_node(button, include_png);
        }
        let texts = fields().filter(|node| {
            doc.tag_name(*node) == Some("input") && is_editable_text_control(doc, *node)
        });
        if texts.count() > 1 {
            return Ok(false);
        }
        let (_, mutated) = self.page_task(Some("a form"), |ctx, doc| ctx.submit_form(doc, form));
        if self.follow_page_requests(include_png, true)? {
            return Ok(true);
        }
        if mutated {
            self.render_current_internal(include_png, true)?;
        }
        Ok(mutated)
    }

    /// Whether the page asked for something that [`Self::follow_page_requests`] does.
    pub(super) fn has_page_requests(&self) -> bool {
        self.script_ctx
            .as_ref()
            .is_some_and(ScriptContext::has_page_requests)
    }

    /// Does what the page asked for since the last call: moves the focus and loads another
    /// page. Returns whether it showed a new frame. The failure of what the user asked for is
    /// returned; that of a script becomes a warning.
    pub(super) fn follow_page_requests(
        &mut self,
        include_png: bool,
        by_user: bool,
    ) -> Result<bool, LumenError> {
        let Some(ctx) = self.script_ctx.as_mut() else {
            return Ok(false);
        };
        let (focus, navigation) = (ctx.take_focus_request(), ctx.take_navigation());
        let focused = match focus {
            Some(node) => self.focus_node(Some(node))?,
            None => false,
        };
        let Some(navigation) = navigation else {
            if focused && include_png {
                self.render_current_internal(true, false)?;
            }
            return Ok(focused);
        };
        if let PageNavigation::Fragment(fragment) = &navigation {
            self.scroll_to_fragment(fragment);
            self.render_current_internal(include_png, true)?;
            return Ok(true);
        }
        let target = match &navigation {
            PageNavigation::Link { href, url, .. } | PageNavigation::Location { href, url, .. } => {
                Some(url.as_ref().unwrap_or(href).clone())
            }
            PageNavigation::Form(form) if form.body.is_none() => Some(form.url.clone()),
            PageNavigation::Form(_) | PageNavigation::Fragment(_) => None,
        };
        if !by_user {
            // The page that stayed would only fail again at the same address.
            if target
                .as_ref()
                .is_some_and(|target| self.failed_script_navigations.contains(target))
            {
                self.warn(record(
                    ErrorTier::Low,
                    Subsystem::Engine,
                    "SCRIPT_NAVIGATION_REPEATED",
                    "a script asked again for a page that failed to load; it was not loaded",
                ));
                return Ok(focused);
            }
            if self.script_navigations >= MAX_SCRIPT_NAVIGATIONS {
                self.warn(record(
                    ErrorTier::Medium,
                    Subsystem::Engine,
                    "SCRIPT_NAVIGATION_LIMIT",
                    "scripts loaded too many pages in a row; the last one was not loaded",
                ));
                return Ok(focused);
            }
            self.script_navigations += 1;
        }
        // A page that leaves before the user did anything is not one to come back to.
        let passing = !by_user && !self.page_had_input;
        let replace = matches!(navigation, PageNavigation::Location { replace: true, .. });
        let back = self.back_stack.len();
        let loaded = match navigation {
            PageNavigation::Link { href, url, policy } => {
                let href = if self.virtual_pages.contains_key(href.trim()) {
                    href
                } else {
                    url.unwrap_or(href)
                };
                let policy = self.navigation_policy(policy);
                self.navigate_href_with_png(&href, policy, by_user, include_png)
            }
            PageNavigation::Location { href, url, .. } => {
                let href = if self.virtual_pages.contains_key(href.trim()) {
                    href
                } else {
                    url.unwrap_or(href)
                };
                let policy = self.navigation_policy(None);
                self.navigate_href_with_png(&href, policy, by_user, include_png)
            }
            PageNavigation::Form(form) => self.send_form(&form, by_user, include_png),
            PageNavigation::Fragment(_) => Ok(()),
        };
        match loaded {
            Ok(()) => {
                if (passing || replace) && self.back_stack.len() > back {
                    self.back_stack.pop();
                }
                Ok(true)
            }
            Err(err) if by_user => Err(err),
            Err(err) => {
                if let Some(target) = target {
                    self.failed_script_navigations.push(target);
                }
                self.warn(err);
                Ok(focused)
            }
        }
    }

    /// Scrolls to the part of the page a `#fragment` names; the top for an empty one or `top`.
    fn scroll_to_fragment(&mut self, fragment: &str) {
        let (Some(doc), Some(output)) = (self.current_doc.as_ref(), self.last_output.as_ref())
        else {
            return;
        };
        let find = |name: &str| {
            doc.get_element_by_id(name).or_else(|| {
                doc.elements_by_tag_name("a")
                    .into_iter()
                    .find(|node| doc.get_attribute(*node, "name") == Some(name))
            })
        };
        let decoded =
            String::from_utf8_lossy(&crate::data_url::percent_decode(fragment.as_bytes()))
                .into_owned();
        let top = if fragment.is_empty() {
            Some(0.0)
        } else if let Some(node) = find(fragment).or_else(|| find(&decoded)) {
            output
                .layout_tree
                .find_by_node(node)
                .map(|found| found.geometry.border_rect.y)
        } else {
            decoded.eq_ignore_ascii_case("top").then_some(0.0)
        };
        if let Some(top) = top {
            self.scroll.scroll_y = top;
            self.clamp_scroll();
        }
    }

    /// Loads the page a submitted form asks for.
    fn send_form(
        &mut self,
        form: &FormSubmission,
        by_user: bool,
        include_png: bool,
    ) -> Result<(), LumenError> {
        let limits = &self.options.limits;
        let unsupported = || {
            record(
                ErrorTier::Medium,
                Subsystem::Engine,
                "FORM_ACTION_UNSUPPORTED",
                "form submission requires an HTTP or HTTPS target",
            )
        };
        if !has_http_scheme(&form.url) {
            self.check_navigation_allowed()?;
            return Err(unsupported());
        }
        if let Some(body) = &form.body {
            check_limit(
                LimitKind::HttpBodyBytes,
                body.len(),
                limits.max_http_body_bytes,
            )
            .map_err(|v| {
                record(
                    ErrorTier::Medium,
                    Subsystem::Engine,
                    v.kind.as_str(),
                    v.to_string(),
                )
            })?;
        }
        // The address is absolute; the page's own address limits what it may reach.
        let url = match &self.base_url {
            Some(base) => base.resolve(&form.url, limits)?,
            None => ParsedUrl::parse(&form.url, limits)?,
        };
        if !matches!(url.scheme(), UrlScheme::Http | UrlScheme::Https) {
            return Err(unsupported());
        }
        let policy = self.navigation_policy(form.policy);
        if self.embedded {
            // The host of a view loads its pages, by address alone.
            if form.body.is_none() && self.base_url.is_some() {
                self.pending_navigation = url.as_str().to_owned();
                self.pending_policy = policy;
                return Ok(());
            }
            return self.check_navigation_allowed();
        }
        let request = NavigationRequest {
            post_body: form.body.as_deref(),
            post_type: Some(&form.content_type),
            ..self.link_request(policy, by_user)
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
