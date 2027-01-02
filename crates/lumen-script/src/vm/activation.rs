//! Clicks, and what an element does when it is clicked.
//!
//! A click of the user ([`ScriptContext::click`]), `element.click()` and
//! `dispatchEvent(new MouseEvent("click"))` go through the same steps: a checkbox or radio
//! button changes before the listeners run and changes back when one of them cancels the event;
//! otherwise the nearest element with an activation behavior does its part. Loading another
//! page is left to the host, which reads what the page asked for with
//! [`ScriptContext::take_navigation`].

use super::*;
use crate::forms::{self, Activation, ActivationKind, CheckedBefore};
use lumen_url::ReferrerPolicy;

/// How long after a click a page may still open other windows, in milliseconds.
const USER_ACTIVATION_MS: u64 = 5000;

/// The elements whose name can be the target of a link or form.
const FRAME_TAGS: &[&str] = &["iframe", "frame", "object"];

/// A page that a script or a click asks the host to load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageNavigation {
    /// A link: the address as written, and as the page resolves it when it has a web address.
    Link {
        href: String,
        url: Option<String>,
        /// What the server may see of this page, when the link itself says it.
        policy: Option<ReferrerPolicy>,
    },
    /// A navigation requested by scripts via `location.href = ...`, `location.assign(...)`,
    /// `location.replace(...)`, `location.reload()`, `location.pathname = ...`, or
    /// `location.search = ...`.
    Location {
        href: String,
        url: Option<String>,
        /// Whether this replaces the current history entry (`location.replace` / `reload`).
        replace: bool,
    },
    /// A part of the page already shown. The context has updated `location`.
    Fragment(String),
    /// A form that was submitted.
    Form(FormSubmission),
}

/// What a submitted form sends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormSubmission {
    /// The address, with the fields in its query when the method is GET.
    pub url: String,
    /// The fields, when the method is POST.
    pub body: Option<Vec<u8>>,
    /// The media type of `body`.
    pub content_type: String,
    /// What the server may see of this page, when the form itself says it.
    pub policy: Option<ReferrerPolicy>,
}

/// How a click of the user went.
#[derive(Debug, Clone, Default)]
pub struct ClickOutcome {
    /// A listener cancelled it, or it was on a disabled control.
    pub prevented: bool,
    /// The checkboxes and radio buttons it changed.
    pub checked: Vec<NodeId>,
    /// The control of the label that was clicked.
    pub label_control: Option<NodeId>,
    /// Whether the clicked element did something itself.
    pub activated: bool,
}

/// What the page asked the host for, until the host takes it.
#[derive(Debug, Clone, Default)]
pub(super) struct PageRequests {
    navigation: Option<PageNavigation>,
    focus: Option<NodeId>,
    /// The virtual time until which the page acts for the user.
    user_active_until: Option<u64>,
    /// The click of the user being handled.
    click: Option<ClickOutcome>,
}

impl PageRequests {
    /// The nodes the host may still ask about.
    pub(super) fn nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        let checked = self.click.iter().flat_map(|click| &click.checked);
        self.focus.iter().chain(checked).copied()
    }
}

/// A click whose listeners are about to run.
pub(super) struct StartedClick {
    activation: Activation,
    checked: Option<CheckedBefore>,
}

impl ScriptContext {
    /// The page this one asked to load since the last call; the last request wins.
    #[must_use = "the request is forgotten"]
    pub fn take_navigation(&mut self) -> Option<PageNavigation> {
        self.page_requests.navigation.take()
    }

    /// The control a failed form validation asks the host to focus.
    #[must_use = "the request is forgotten"]
    pub fn take_focus_request(&mut self) -> Option<NodeId> {
        self.page_requests.focus.take()
    }

    /// Records a navigation requested via `location.href = ...`, `location.assign(...)`,
    /// `location.replace(...)`, `location.pathname = ...`, or `location.search = ...`.
    pub(crate) fn request_location_navigation(
        &mut self,
        raw: &str,
        replace: bool,
    ) -> Result<(), LumenError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        let resolved = resolve_url(
            trimmed,
            None,
            &self.location_href,
            self.limits.max_url_bytes,
        )?;
        let current = self.location_href.clone();
        let is_same_page_hash = resolved.href.contains('#')
            && without_fragment(&resolved.href) == without_fragment(&current);
        if is_same_page_hash {
            let fragment = resolved
                .href
                .split_once('#')
                .map_or("", |(_, f)| f)
                .to_owned();
            if resolved.href != current
                && (replace
                    || self
                        .push_history_state(ScriptValue::Null, resolved.href.clone())
                        .is_err())
            {
                self.replace_history_state(ScriptValue::Null, resolved.href)?;
            }
            self.page_requests.navigation = Some(PageNavigation::Fragment(fragment));
            return Ok(());
        }
        let is_web = |url: &str| url.starts_with("http://") || url.starts_with("https://");
        let url = is_web(&resolved.href).then_some(resolved.href);
        self.page_requests.navigation = Some(PageNavigation::Location {
            href: trimmed.to_owned(),
            url,
            replace,
        });
        Ok(())
    }

    /// Records a fragment scroll for `location.hash = ...`.
    pub(crate) fn request_fragment_navigation(&mut self, fragment: String) {
        self.page_requests.navigation = Some(PageNavigation::Fragment(fragment));
    }

    /// Records a reload requested via `location.reload()`.
    pub(crate) fn request_location_reload(&mut self) {
        let current = self.location_href.clone();
        let is_web = current.starts_with("http://") || current.starts_with("https://");
        self.page_requests.navigation = Some(PageNavigation::Location {
            href: current.clone(),
            url: is_web.then_some(current),
            replace: true,
        });
    }

    /// Whether the page asked for something the host has not taken yet.
    #[must_use]
    pub fn has_page_requests(&self) -> bool {
        self.page_requests.navigation.is_some() || self.page_requests.focus.is_some()
    }

    /// Notes that the user acted on the page, which may open other windows for a while.
    pub fn note_user_activation(&mut self) {
        self.page_requests.user_active_until =
            Some(self.virtual_time_ms.saturating_add(USER_ACTIVATION_MS));
    }

    /// Forgets which options scripts chose in a `<select>` (`nodes`: it and its options),
    /// since the user chose another one, which the attributes say.
    pub fn forget_selection(&mut self, nodes: impl IntoIterator<Item = NodeId>) {
        for node in nodes {
            if let Some(properties) = self.node_properties.get_mut(&node) {
                properties.retain(|(key, _)| key != "__lib_selected" && key != "__lib_cleared");
            }
        }
    }

    /// Clicks `target` for the user: runs the listeners, then what the element does unless one
    /// of them cancelled the event.
    pub fn click(
        &mut self,
        doc: &mut Document,
        target: NodeId,
    ) -> Result<ClickOutcome, LumenError> {
        let in_disabled = std::iter::successors(Some(target), |node| doc.parent_element(*node))
            .take(doc.node_count())
            .any(|node| doc.tag_name(node) != Some("fieldset") && forms::is_disabled(doc, node));
        if in_disabled {
            return Ok(ClickOutcome {
                prevented: true,
                ..ClickOutcome::default()
            });
        }
        self.note_user_activation();
        let outer = self.page_requests.click.replace(ClickOutcome::default());
        let result = if self.click_runs_scripts(doc, target) {
            // One task from the listeners to the default action: what the listeners detach is
            // not collected in between.
            self.gc.entries += 1;
            let result = self.click_for_user(doc, target);
            self.leave_script_task();
            result
        } else {
            self.click_for_user(doc, target)
        };
        let mut outcome = self.page_requests.click.take().unwrap_or_default();
        self.page_requests.click = outer;
        outcome.prevented = result?;
        if let Some(outer) = self.page_requests.click.as_mut() {
            outer.checked.extend(&outcome.checked);
        }
        Ok(outcome)
    }

    /// Whether a click of the user on `target` runs any script code. In a page where it does
    /// not, [`Self::click`] needs neither the layout nor the stack that scripts get.
    #[must_use]
    pub fn click_runs_scripts(&self, doc: &Document, target: NodeId) -> bool {
        let event = ScriptEvent {
            kind: ScriptEventKind::Click,
            target,
            key: None,
            value: None,
        };
        self.may_handle(doc, &event)
            || forms::activation_of(doc, target, true).is_some_and(|activation| {
                // A label clicks its control too.
                let control = (activation.kind == ActivationKind::Label)
                    .then(|| forms::label_control(doc, activation.node))
                    .flatten()
                    .and_then(|control| forms::activation_of(doc, control, true));
                self.activation_runs_scripts(doc, &activation)
                    || control.is_some_and(|control| self.activation_runs_scripts(doc, &control))
            })
    }

    fn click_for_user(&mut self, doc: &mut Document, target: NodeId) -> Result<bool, LumenError> {
        let started = self.start_click(doc, target, true);
        let event = ScriptEvent {
            kind: ScriptEventKind::Click,
            target,
            key: None,
            value: None,
        };
        let prevented = if self.may_handle(doc, &event) {
            match self.dispatch_event(doc, &event) {
                Ok(prevented) => prevented,
                Err(err) => {
                    // The click still counts, as when a listener throws.
                    self.end_user_click(doc, started, target, false)?;
                    return Err(err);
                }
            }
        } else {
            false
        };
        self.end_user_click(doc, started, target, prevented)?;
        Ok(prevented)
    }

    fn end_user_click(
        &mut self,
        doc: &mut Document,
        started: Option<StartedClick>,
        target: NodeId,
        prevented: bool,
    ) -> Result<(), LumenError> {
        let Some(started) = started else {
            return Ok(());
        };
        if prevented || !self.activation_runs_scripts(doc, &started.activation) {
            let mut fuel = self.begin_step_budget();
            return self
                .finish_click(doc, started, target, prevented, &mut fuel, 0)
                .map_err(|abort| abort_to_lumen_error(self, abort));
        }
        self.enter_script_task(doc);
        let mut fuel = self.begin_step_budget();
        let mut micro_budget =
            BudgetCounter::new(LimitKind::Microtasks, self.limits.max_microtasks);
        let result = self
            .finish_click(doc, started, target, false, &mut fuel, 0)
            .map_err(|abort| abort_to_lumen_error(self, abort))
            .and_then(|()| {
                self.drain_microtasks_and_observers(doc, &mut fuel, &mut micro_budget, None)
            });
        self.leave_script_task();
        result.map(|_| ())
    }

    /// Whether what the click does involves script code. A page without scripts can follow a
    /// link or check a box without loading the built-in library.
    fn activation_runs_scripts(&self, doc: &Document, activation: &Activation) -> bool {
        let handles = |kind| {
            let event = ScriptEvent {
                kind,
                target: activation.node,
                key: None,
                value: None,
            };
            self.may_handle(doc, &event)
        };
        self.prelude_loaded
            || match activation.kind {
                ActivationKind::Submit | ActivationKind::Reset => true,
                ActivationKind::Checkable => {
                    handles(ScriptEventKind::Input) || handles(ScriptEventKind::Change)
                }
                _ => false,
            }
    }

    /// Submits `form` for the user, as Enter in one of its fields does when it has no submit
    /// button.
    pub fn submit_form(&mut self, doc: &mut Document, form: NodeId) -> Result<(), LumenError> {
        self.enter_script_task(doc);
        self.note_user_activation();
        let mut fuel = self.begin_step_budget();
        let mut micro_budget =
            BudgetCounter::new(LimitKind::Microtasks, self.limits.max_microtasks);
        let args = vec![ScriptValue::Element(form), ScriptValue::Null];
        let result = self
            .call_library(doc, "submit", args, &mut fuel, 0)
            .map_err(|abort| abort_to_lumen_error(self, abort))
            .and_then(|_| {
                self.drain_microtasks_and_observers(doc, &mut fuel, &mut micro_budget, None)
            });
        self.leave_script_task();
        result.map(|_| ())
    }

    /// The steps of a click before its listeners run. `None` when it activates nothing.
    fn start_click(
        &mut self,
        doc: &mut Document,
        target: NodeId,
        bubbles: bool,
    ) -> Option<StartedClick> {
        let activation = forms::activation_of(doc, target, bubbles)?;
        let checked = (activation.kind == ActivationKind::Checkable).then(|| {
            self.mark_dom_mutated();
            forms::check_before_click(doc, activation.node)
        });
        Some(StartedClick {
            activation,
            checked,
        })
    }

    /// [`Self::start_click`] for an event a script dispatches: only a `MouseEvent` called
    /// `click` activates anything.
    pub(super) fn start_script_click(
        &mut self,
        doc: &mut Document,
        target: NodeId,
        event: &ScriptValue,
        event_type: &str,
        bubbles: bool,
    ) -> Option<StartedClick> {
        if event_type != "click" || !self.is_library_instance(event, "MouseEvent") {
            return None;
        }
        self.start_click(doc, target, bubbles)
    }

    /// The steps of a click after its listeners ran.
    pub(super) fn finish_click(
        &mut self,
        doc: &mut Document,
        click: StartedClick,
        target: NodeId,
        prevented: bool,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<(), EvalAbort> {
        let StartedClick {
            activation: Activation { node, kind },
            checked,
        } = click;
        if prevented {
            if let Some(before) = &checked {
                forms::uncheck_cancelled(doc, before);
                self.mark_dom_mutated();
            }
            return Ok(());
        }
        if let Some(outcome) = self.page_requests.click.as_mut() {
            outcome.activated |= kind != ActivationKind::Nothing;
            if let Some(before) = &checked {
                outcome.checked.extend(before.nodes());
            }
        }
        match kind {
            ActivationKind::Nothing => {}
            ActivationKind::Checkable => {
                let changed = checked.is_some_and(|before| before.changed());
                if changed && doc.is_connected(node) && self.prelude_loaded {
                    for name in ["input", "change"] {
                        self.fire_simple_event(doc, node, name, fuel, depth)?;
                    }
                }
            }
            ActivationKind::Submit | ActivationKind::Reset => {
                let form = forms::form_owner(doc, node).filter(|form| doc.is_connected(*form));
                let (Some(form), false) = (form, forms::is_disabled(doc, node)) else {
                    return Ok(());
                };
                let name = if kind == ActivationKind::Submit {
                    "submit"
                } else {
                    "reset"
                };
                let args = vec![ScriptValue::Element(form), ScriptValue::Element(node)];
                self.call_library(doc, name, args, fuel, depth)?;
            }
            ActivationKind::Label => {
                let Some(control) = forms::label_control(doc, node) else {
                    return Ok(());
                };
                if forms::is_interactive_in_label(doc, node, target) {
                    return Ok(());
                }
                if let Some(outcome) = self.page_requests.click.as_mut() {
                    outcome.label_control = Some(control);
                }
                if self.prelude_loaded {
                    let args = vec![ScriptValue::Element(control)];
                    self.call_library(doc, "click", args, fuel, depth)?;
                } else {
                    self.click(doc, control)?;
                }
            }
            ActivationKind::Summary => {
                let Some(details) = forms::details_of(doc, node) else {
                    return Ok(());
                };
                let toggled = forms::toggle_details(doc, details);
                self.mark_dom_mutated();
                self.tell_toggled(doc, &toggled, fuel, depth)?;
            }
            ActivationKind::Link => self.follow_link(doc, node, fuel, depth)?,
        }
        Ok(())
    }

    /// Fires the `toggle` event of the `<details>` a click opened or closed. Scripts see it in
    /// a later task, and the user's click ends the current one.
    fn tell_toggled(
        &mut self,
        doc: &mut Document,
        toggled: &[NodeId],
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<(), EvalAbort> {
        for &details in toggled {
            if self.page_requests.click.is_some() {
                let event = ScriptEvent {
                    kind: ScriptEventKind::Toggle,
                    target: details,
                    key: None,
                    value: None,
                };
                if self.may_handle(doc, &event) {
                    self.dispatch_event(doc, &event)?;
                }
            } else {
                let args = vec![ScriptValue::Element(details)];
                self.call_library(doc, "toggled", args, fuel, depth)?;
            }
        }
        Ok(())
    }

    fn fire_simple_event(
        &mut self,
        doc: &mut Document,
        target: NodeId,
        name: &str,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<(), EvalAbort> {
        let id = self.alloc_script_event(name.to_owned(), true, false, None)?;
        let event = crate::dom_api::make_script_event_object(id);
        self.dispatch_script_event(doc, target, &[event], fuel, depth, None)?;
        Ok(())
    }

    fn follow_link(
        &mut self,
        doc: &mut Document,
        link: NodeId,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<(), EvalAbort> {
        let Some(href) = forms::link_href(doc, link).map(|href| href.trim().to_owned()) else {
            return Ok(());
        };
        let script = href
            .get(..11)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("javascript:"));
        if script && self.page_requests.click.is_none() {
            return Ok(());
        }
        if doc.get_attribute(link, "download").is_some() {
            let _logged = record(
                ErrorTier::Low,
                Subsystem::Script,
                "DOWNLOAD_UNSUPPORTED",
                "a link that downloads a file was not followed",
            );
            return Ok(());
        }
        let target = doc.get_attribute(link, "target").map(str::to_owned);
        if !self.may_navigate(doc, target.as_deref()) {
            return Ok(());
        }
        let is_web = |url: &str| url.starts_with("http://") || url.starts_with("https://");
        let base = document_base(doc, &self.location_href, self.limits.max_url_bytes);
        let resolved = is_web(&self.location_href)
            .then(|| resolve_url(&href, None, &base, self.limits.max_url_bytes))
            .and_then(Result::ok)
            .map(|url| url.href);
        let current = self.location_href.clone();
        let same_page = match &resolved {
            Some(url) => url.contains('#') && without_fragment(url) == without_fragment(&current),
            None => href.starts_with('#'),
        };
        if !same_page {
            self.page_requests.navigation = Some(PageNavigation::Link {
                href,
                url: resolved,
                policy: own_policy(doc, link),
            });
            return Ok(());
        }
        let next = resolved.unwrap_or_else(|| format!("{}{href}", without_fragment(&current)));
        let fragment = next
            .split_once('#')
            .map_or("", |(_, fragment)| fragment)
            .to_owned();
        if next != current {
            // A full history still moves to the new address.
            if self
                .push_history_state(ScriptValue::Null, next.clone())
                .is_err()
            {
                self.replace_history_state(ScriptValue::Null, next.clone())?;
            }
            if self.prelude_loaded {
                let args = vec![
                    ScriptValue::String(current.into()),
                    ScriptValue::String(next.into()),
                ];
                self.call_library(doc, "hashChanged", args, fuel, depth)?;
            }
        }
        self.page_requests.navigation = Some(PageNavigation::Fragment(fragment));
        Ok(())
    }

    /// Whether a link or form with this `target` loads its page here. Frames do not load pages
    /// of their own, and only the user opens other windows, which take the place of this one.
    fn may_navigate(&self, doc: &Document, target: Option<&str>) -> bool {
        let base = || {
            doc.elements_by_tag_name("base")
                .into_iter()
                .find_map(|node| doc.get_attribute(node, "target"))
        };
        let Some(target) = target.or_else(base).filter(|name| !name.is_empty()) else {
            return true;
        };
        if ["_self", "_top", "_parent"]
            .iter()
            .any(|name| target.eq_ignore_ascii_case(name))
        {
            return true;
        }
        let is_frame = FRAME_TAGS.iter().any(|tag| {
            doc.elements_by_tag_name(tag)
                .into_iter()
                .any(|node| doc.get_attribute(node, "name") == Some(target))
        });
        let (code, message) = if is_frame {
            (
                "FRAME_NAVIGATION_UNSUPPORTED",
                "a page meant for a frame was not loaded",
            )
        } else if self
            .page_requests
            .user_active_until
            .is_some_and(|until| self.virtual_time_ms <= until)
        {
            return true;
        } else {
            (
                "POPUP_BLOCKED",
                "a script tried to open another window without a click of the user",
            )
        };
        let _logged = record(ErrorTier::Low, Subsystem::Script, code, message);
        false
    }

    /// What the built-in library asks of the engine, by the name in the first argument.
    pub(super) fn library_request(
        &mut self,
        doc: &Document,
        args: &[ScriptValue],
    ) -> Result<ScriptValue, LumenError> {
        let text = |index: usize| args.get(index).map(ScriptValue::to_js_string);
        let node = match args.get(1) {
            Some(ScriptValue::Element(node)) => Some(*node),
            _ => None,
        };
        match text(0).unwrap_or_default().as_str() {
            "observeViewport" => {
                let Some(ScriptValue::Number(count)) = args.get(1) else {
                    return Ok(ScriptValue::Bool(false));
                };
                if !count.is_finite()
                    || *count < 0.0
                    || *count > self.limits.max_mutation_observers as f64
                {
                    let _ = record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_INTERSECTION_LIMIT",
                        "active intersection observer limit exceeded",
                    );
                    return Ok(ScriptValue::Bool(false));
                }
                self.intersection_active = *count > 0.0;
                self.intersection_pending = self.intersection_active;
                return Ok(ScriptValue::Bool(true));
            }
            "hasLayoutBox" => {
                return Ok(ScriptValue::Bool(node.is_some_and(|node| {
                    doc.is_connected(node)
                        && (!doc.is_layout_current() || doc.layout_rect(node).is_some())
                })));
            }
            "hasInstance" => {
                let value = args.get(1).cloned().unwrap_or(ScriptValue::Undefined);
                let Some(&ScriptValue::Function(fid)) = args.get(2) else {
                    return Ok(ScriptValue::Bool(false));
                };
                if let ScriptValue::Element(node) = value {
                    return Ok(ScriptValue::Bool(self.node_is_instance_of(doc, node, fid)));
                }
                let on_chain = self.prototype_chain_has(doc, &value, fid);
                if on_chain || self.linked_prototypes.contains_key(&fid) {
                    return Ok(ScriptValue::Bool(on_chain));
                }
                return self.eval_binary(
                    crate::ast::BinaryOp::Instanceof,
                    value,
                    ScriptValue::Function(fid),
                );
            }
            "isDisabled" => {
                return Ok(ScriptValue::Bool(
                    node.is_some_and(|node| forms::is_disabled(doc, node)),
                ))
            }
            "isSubmitButton" => {
                return Ok(ScriptValue::Bool(
                    node.is_some_and(|node| forms::is_submit_button(doc, node)),
                ))
            }
            "focus" => self.page_requests.focus = node,
            "send" => {
                let target = args.get(4).and_then(|value| match value {
                    ScriptValue::String(name) => Some(name.to_string()),
                    _ => None,
                });
                if !self.may_navigate(doc, target.as_deref()) {
                    return Ok(ScriptValue::Undefined);
                }
                let body = match args.get(2) {
                    None | Some(ScriptValue::Null | ScriptValue::Undefined) => None,
                    Some(body) => Some(
                        self.bytes_of(body)
                            .unwrap_or_else(|| body.to_js_string().into_bytes()),
                    ),
                };
                self.page_requests.navigation = Some(PageNavigation::Form(FormSubmission {
                    url: text(1).unwrap_or_default(),
                    body,
                    content_type: text(3).unwrap_or_default(),
                    policy: match args.get(5) {
                        Some(ScriptValue::Element(form)) => own_policy(doc, *form),
                        _ => None,
                    },
                }));
            }
            _ => {}
        }
        Ok(ScriptValue::Undefined)
    }
}

/// The referrer policy that the link or form `node` sets for the page it loads: `rel` comes
/// first, and only links have a `referrerpolicy`.
fn own_policy(doc: &Document, node: NodeId) -> Option<ReferrerPolicy> {
    let unnamed = doc.get_attribute(node, "rel").is_some_and(|rel| {
        rel.split_ascii_whitespace()
            .any(|token| token.eq_ignore_ascii_case("noreferrer"))
    });
    if unnamed {
        return Some(ReferrerPolicy::NoReferrer);
    }
    if doc.tag_name(node) == Some("form") {
        return None;
    }
    ReferrerPolicy::from_keyword(doc.get_attribute(node, "referrerpolicy")?)
}

fn without_fragment(url: &str) -> &str {
    url.split('#').next().unwrap_or_default()
}

/// The address relative links resolve against: that of `<base href>`, or of the document.
fn document_base(doc: &Document, location: &str, max_url_bytes: usize) -> String {
    doc.elements_by_tag_name("base")
        .into_iter()
        .find_map(|node| doc.get_attribute(node, "href"))
        .and_then(|href| resolve_url(href, None, location, max_url_bytes).ok())
        .map_or_else(|| location.to_owned(), |url| url.href)
}
