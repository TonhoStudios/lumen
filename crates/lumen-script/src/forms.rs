//! What a click does by default (its activation behavior) and the form tree it needs: owners,
//! disabled controls, checked groups and `<details>`.
//!
//! Everything here reads or changes the document alone. [`ScriptContext::click`] uses it for
//! the clicks of the user and `dispatchEvent` for those of scripts, so both do the same.
//!
//! [`ScriptContext::click`]: crate::ScriptContext::click

use lumen_dom::{Document, NodeId};

/// `node` and its ancestors.
fn ancestors(doc: &Document, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    std::iter::successors(Some(node), |at| doc.parent_element(*at))
        .take(doc.node_count().saturating_add(1))
}

fn closest(doc: &Document, node: NodeId, tag: &str) -> Option<NodeId> {
    ancestors(doc, node).find(|at| doc.tag_name(*at) == Some(tag))
}

fn input_type(doc: &Document, node: NodeId) -> Option<String> {
    (doc.tag_name(node) == Some("input")).then(|| {
        doc.get_attribute(node, "type")
            .unwrap_or("text")
            .trim()
            .to_ascii_lowercase()
    })
}

/// The form a control belongs to.
#[must_use]
pub fn form_owner(doc: &Document, control: NodeId) -> Option<NodeId> {
    if let Some(name) = doc.get_attribute(control, "form") {
        return doc
            .get_element_by_id(name)
            .filter(|node| doc.tag_name(*node) == Some("form"));
    }
    closest(doc, control, "form")
}

/// Whether a form control is disabled, by itself or by a `<fieldset>` around it.
#[must_use]
pub fn is_disabled(doc: &Document, control: NodeId) -> bool {
    if !matches!(
        doc.tag_name(control),
        Some("button" | "input" | "select" | "textarea" | "fieldset")
    ) {
        return false;
    }
    if doc.get_attribute(control, "disabled").is_some() {
        return true;
    }
    let mut child = control;
    for parent in ancestors(doc, control).skip(1) {
        if doc.tag_name(parent) == Some("fieldset")
            && doc.get_attribute(parent, "disabled").is_some()
        {
            let first_legend = doc
                .children(parent)
                .into_iter()
                .find(|node| doc.tag_name(*node) == Some("legend"));
            if Some(child) != first_legend {
                return true;
            }
        }
        child = parent;
    }
    false
}

/// Whether `node` is a button that submits its form.
#[must_use]
pub fn is_submit_button(doc: &Document, node: NodeId) -> bool {
    match doc.tag_name(node) {
        Some("button") => {
            let kind = doc.get_attribute(node, "type").unwrap_or("");
            !kind.eq_ignore_ascii_case("button") && !kind.eq_ignore_ascii_case("reset")
        }
        Some("input") => {
            input_type(doc, node).is_some_and(|kind| kind == "submit" || kind == "image")
        }
        _ => false,
    }
}

/// The control a click on `label` clicks too.
#[must_use]
pub fn label_control(doc: &Document, label: NodeId) -> Option<NodeId> {
    let labelable = |node: &NodeId| match doc.tag_name(*node) {
        Some("button" | "select" | "textarea" | "output" | "meter" | "progress") => true,
        Some("input") => input_type(doc, *node).is_some_and(|kind| kind != "hidden"),
        _ => false,
    };
    if let Some(name) = doc.get_attribute(label, "for") {
        return doc.get_element_by_id(name).filter(labelable);
    }
    doc.descendants(label).into_iter().find(labelable)
}

/// The `<details>` that `summary` opens and closes: its parent, when it is the first
/// `<summary>` there.
#[must_use]
pub fn details_of(doc: &Document, summary: NodeId) -> Option<NodeId> {
    let is = |node: NodeId, name: &str| doc.tag_name(node) == Some(name);
    let details = doc
        .parent_element(summary)
        .filter(|parent| is(*parent, "details"))?;
    let first = doc
        .children(details)
        .into_iter()
        .find(|child| is(*child, "summary"))?;
    (first == summary).then_some(details)
}

/// The address an `<a>` or `<area>` leads to.
pub(crate) fn link_href(doc: &Document, node: NodeId) -> Option<&str> {
    matches!(doc.tag_name(node), Some("a" | "area"))
        .then(|| doc.get_attribute(node, "href"))
        .flatten()
}

/// What activating an element does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActivationKind {
    Link,
    /// A checkbox or a radio button.
    Checkable,
    Submit,
    Reset,
    Label,
    /// The `<summary>` of a `<details>`.
    Summary,
    /// A control that does nothing by itself (`<button type="button">`, a text field). It still
    /// keeps the click from activating what is around it.
    Nothing,
}

/// The element a click activates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Activation {
    pub(crate) node: NodeId,
    pub(crate) kind: ActivationKind,
}

fn activation_kind(doc: &Document, node: NodeId) -> Option<ActivationKind> {
    match doc.tag_name(node)? {
        "a" | "area" => link_href(doc, node).map(|_| ActivationKind::Link),
        "button" | "input" if is_submit_button(doc, node) => Some(ActivationKind::Submit),
        "button" => Some(
            if doc
                .get_attribute(node, "type")
                .is_some_and(|kind| kind.eq_ignore_ascii_case("reset"))
            {
                ActivationKind::Reset
            } else {
                ActivationKind::Nothing
            },
        ),
        "input" => Some(match input_type(doc, node).as_deref() {
            Some("checkbox" | "radio") => ActivationKind::Checkable,
            Some("reset") => ActivationKind::Reset,
            _ => ActivationKind::Nothing,
        }),
        "label" => Some(ActivationKind::Label),
        "summary" => details_of(doc, node).map(|_| ActivationKind::Summary),
        _ => None,
    }
}

/// What a click on `target` activates (DOM Standard, "dispatch"): the target, or its nearest
/// ancestor that can be activated when the event bubbles.
pub(crate) fn activation_of(doc: &Document, target: NodeId, bubbles: bool) -> Option<Activation> {
    ancestors(doc, target)
        .take(if bubbles { usize::MAX } else { 1 })
        .find_map(|node| activation_kind(doc, node).map(|kind| Activation { node, kind }))
}

/// Whether a click on `target` is for something interactive inside `label`, which the label
/// then leaves alone.
pub(crate) fn is_interactive_in_label(doc: &Document, label: NodeId, target: NodeId) -> bool {
    ancestors(doc, target)
        .take_while(|node| *node != label)
        .any(|node| match doc.tag_name(node) {
            Some("button" | "select" | "textarea" | "iframe" | "embed" | "details") => true,
            Some("input") => input_type(doc, node).is_some_and(|kind| kind != "hidden"),
            Some("a") => link_href(doc, node).is_some(),
            _ => false,
        })
}

/// The checked state a click changed before its listeners ran, to put back when one of them
/// cancels it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CheckedBefore {
    pub(crate) node: NodeId,
    was_checked: bool,
    /// The radio button of the group that was checked.
    other: Option<NodeId>,
    pub(crate) is_radio: bool,
}

impl CheckedBefore {
    /// Whether the click gave the control another state.
    pub(crate) fn changed(&self) -> bool {
        !(self.is_radio && self.was_checked)
    }

    pub(crate) fn nodes(&self) -> impl Iterator<Item = NodeId> {
        std::iter::once(self.node).chain(self.other)
    }
}

fn set_checked(doc: &mut Document, node: NodeId, checked: bool) {
    // An element with as many attributes as the limit allows keeps its state.
    let _ = if checked {
        doc.set_attribute(node, "checked", "").map(|_| ())
    } else {
        doc.remove_attribute(node, "checked").map(|_| ())
    };
}

/// The checked radio button of the group of `radio`, other than `radio`.
fn checked_in_group(doc: &Document, radio: NodeId) -> Option<NodeId> {
    let name = doc
        .get_attribute(radio, "name")
        .filter(|name| !name.is_empty())?;
    let owner = form_owner(doc, radio);
    let root = ancestors(doc, radio).last()?;
    let root = doc.node(root).and_then(|node| node.parent).unwrap_or(root);
    doc.descendants(root).into_iter().find(|node| {
        *node != radio
            && doc.get_attribute(*node, "checked").is_some()
            && doc.get_attribute(*node, "name") == Some(name)
            && input_type(doc, *node).as_deref() == Some("radio")
            && form_owner(doc, *node) == owner
    })
}

/// Changes a checkbox or radio button as a click does before its listeners run.
pub(crate) fn check_before_click(doc: &mut Document, node: NodeId) -> CheckedBefore {
    let is_radio = input_type(doc, node).as_deref() == Some("radio");
    let was_checked = doc.get_attribute(node, "checked").is_some();
    let other = if is_radio {
        checked_in_group(doc, node)
    } else {
        None
    };
    if let Some(other) = other {
        set_checked(doc, other, false);
    }
    set_checked(doc, node, is_radio || !was_checked);
    CheckedBefore {
        node,
        was_checked,
        other,
        is_radio,
    }
}

/// Puts back what [`check_before_click`] changed.
pub(crate) fn uncheck_cancelled(doc: &mut Document, before: &CheckedBefore) {
    set_checked(doc, before.node, before.was_checked);
    if let Some(other) = before.other {
        set_checked(doc, other, true);
    }
}

/// Opens or closes `details`. Opening one closes the others with its `name`, of which one at
/// most is open. Returns every element that changed.
pub(crate) fn toggle_details(doc: &mut Document, details: NodeId) -> Vec<NodeId> {
    let mut toggled = vec![details];
    if doc.get_attribute(details, "open").is_some() {
        let _ = doc.remove_attribute(details, "open");
        return toggled;
    }
    let group = doc
        .get_attribute(details, "name")
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    if let Some(group) = group {
        let others = doc
            .elements_by_tag_name("details")
            .into_iter()
            .filter(|node| {
                *node != details
                    && doc.get_attribute(*node, "name") == Some(group.as_str())
                    && doc.get_attribute(*node, "open").is_some()
            });
        toggled.extend(others.collect::<Vec<_>>());
    }
    for other in toggled.iter().skip(1) {
        let _ = doc.remove_attribute(*other, "open");
    }
    let _ = doc.set_attribute(details, "open", "");
    toggled
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_limits::ResourceLimits;

    fn page(html: &str) -> Document {
        lumen_html::parse_html(html, &ResourceLimits::default())
            .unwrap()
            .document
    }

    fn kind(doc: &Document, id: &str, bubbles: bool) -> Option<ActivationKind> {
        activation_of(doc, doc.get_element_by_id(id).unwrap(), bubbles).map(|found| found.kind)
    }

    #[test]
    fn a_click_activates_the_nearest_element_that_can_be() {
        let doc = page(
            "<a href=x><b id=in_link></b><button type=button id=inert></button></a>\
             <a><i id=no_link></i></a><button><i id=in_button></i></button>\
             <label><i id=in_label></i><input id=text></label>\
             <details><summary><i id=first></i></summary><summary id=second></summary></details>",
        );
        assert_eq!(kind(&doc, "in_link", true), Some(ActivationKind::Link));
        assert_eq!(kind(&doc, "in_link", false), None);
        assert_eq!(kind(&doc, "inert", true), Some(ActivationKind::Nothing));
        assert_eq!(kind(&doc, "no_link", true), None);
        assert_eq!(kind(&doc, "in_button", true), Some(ActivationKind::Submit));
        assert_eq!(kind(&doc, "in_label", true), Some(ActivationKind::Label));
        assert_eq!(kind(&doc, "text", true), Some(ActivationKind::Nothing));
        assert_eq!(kind(&doc, "first", true), Some(ActivationKind::Summary));
        assert_eq!(kind(&doc, "second", true), None);
    }

    #[test]
    fn a_fieldset_disables_all_but_its_first_legend() {
        let doc = page(
            "<fieldset disabled><legend><input id=a></legend><legend><input id=b></legend>\
             <input id=c></fieldset><input id=d disabled><p id=e disabled></p>",
        );
        let disabled = |id: &str| is_disabled(&doc, doc.get_element_by_id(id).unwrap());
        assert_eq!(
            ["a", "b", "c", "d", "e"].map(disabled),
            [false, true, true, true, false]
        );
    }

    #[test]
    fn a_cancelled_click_puts_the_radio_group_back() {
        let mut doc = page(
            "<form><input type=radio name=n id=a checked><input type=radio name=n id=b></form>\
             <form><input type=radio name=n id=c checked></form>",
        );
        let find = |doc: &Document, id: &str| doc.get_element_by_id(id).unwrap();
        let state = |doc: &Document| {
            ["a", "b", "c"].map(|id| doc.get_attribute(find(doc, id), "checked").is_some())
        };
        let clicked = find(&doc, "b");
        let before = check_before_click(&mut doc, clicked);
        assert_eq!(state(&doc), [false, true, true]);
        assert!(before.changed());
        uncheck_cancelled(&mut doc, &before);
        assert_eq!(state(&doc), [true, false, true]);
        let clicked = find(&doc, "a");
        assert!(!check_before_click(&mut doc, clicked).changed());
    }
}
