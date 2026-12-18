//! Reports standard DOM members that Lumen does not provide.
//!
//! A page that reads such a member gets `undefined`, and libraries take that as "this browser
//! lacks the feature": they switch to a polyfill or a fallback path, and whatever goes wrong
//! afterwards no longer points at the cause. Each missing member is logged once per script
//! context, at the low tier, naming the member and where it was read.
use std::collections::HashSet;
use std::sync::Mutex;

use lumen_dom::{Document, NodeId};
use lumen_error::{report_error, ErrorTier, LumenError, Subsystem};

use super::ScriptContext;

/// Standard methods of `Node`, `Element`, `HTMLElement` and `EventTarget`. Reading one of them,
/// on an element or on the interface prototype, never gives `undefined` in a browser.
pub(crate) const STANDARD_ELEMENT_METHODS: &[&str] = &[
    "addEventListener",
    "after",
    "animate",
    "append",
    "appendChild",
    "ariaNotify",
    "attachShadow",
    "before",
    "blur",
    "click",
    "cloneNode",
    "closest",
    "compareDocumentPosition",
    "contains",
    "dispatchEvent",
    "focus",
    "getAnimations",
    "getAttribute",
    "getAttributeNames",
    "getBoundingClientRect",
    "getClientRects",
    "getElementsByClassName",
    "getElementsByTagName",
    "getRootNode",
    "hasAttribute",
    "hasAttributes",
    "hasChildNodes",
    "hasPointerCapture",
    "insertAdjacentElement",
    "insertAdjacentHTML",
    "insertAdjacentText",
    "insertBefore",
    "isEqualNode",
    "isSameNode",
    "lookupNamespaceURI",
    "matches",
    "normalize",
    "prepend",
    "querySelector",
    "querySelectorAll",
    "releasePointerCapture",
    "remove",
    "removeAttribute",
    "removeChild",
    "removeEventListener",
    "replaceChild",
    "replaceChildren",
    "replaceWith",
    "requestFullscreen",
    "scroll",
    "scrollBy",
    "scrollIntoView",
    "scrollTo",
    "setAttribute",
    "setPointerCapture",
    "toggleAttribute",
];

/// Standard properties of `Node`, `Element` and `HTMLElement` that never read as `undefined`
/// on an element in a browser (`shadowRoot` and `assignedSlot`, for example, are `null`).
pub(crate) const STANDARD_ELEMENT_PROPERTIES: &[&str] = &[
    "assignedSlot",
    "attributes",
    "baseURI",
    "childElementCount",
    "childNodes",
    "children",
    "classList",
    "className",
    "clientHeight",
    "clientLeft",
    "clientTop",
    "clientWidth",
    "dataset",
    "dir",
    "firstChild",
    "firstElementChild",
    "hidden",
    "id",
    "innerHTML",
    "innerText",
    "isConnected",
    "lang",
    "lastChild",
    "lastElementChild",
    "localName",
    "namespaceURI",
    "nextElementSibling",
    "nextSibling",
    "nodeName",
    "nodeType",
    "offsetHeight",
    "offsetLeft",
    "offsetParent",
    "offsetTop",
    "offsetWidth",
    "outerHTML",
    "ownerDocument",
    "parentElement",
    "parentNode",
    "previousElementSibling",
    "previousSibling",
    "scrollHeight",
    "scrollLeft",
    "scrollTop",
    "scrollWidth",
    "shadowRoot",
    "slot",
    "style",
    "tabIndex",
    "tagName",
    "textContent",
    "title",
];

/// DOM diagnostics already reported by one script context. Keys are static,
/// so the set cannot grow with page-supplied names or attribute values.
#[derive(Debug, Default)]
pub(crate) struct ReportedDomMembers(Mutex<HashSet<(&'static str, &'static str)>>);

impl Clone for ReportedDomMembers {
    fn clone(&self) -> Self {
        let reported = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        Self(Mutex::new(reported))
    }
}

impl ScriptContext {
    pub(crate) fn reflected_url(
        &self,
        attribute: &'static str,
        raw: &str,
    ) -> Result<Option<crate::url_api::ParsedUrl>, LumenError> {
        crate::url_api::reflected_url(
            raw,
            self.location_href(),
            self.limits().max_url_bytes,
            |reason| {
                let first = self
                    .reported_dom_members
                    .0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert((attribute, reason));
                if first {
                    report_error(&LumenError::new(
                        ErrorTier::Low,
                        Subsystem::Script,
                        "DOM_URL_FALLBACK",
                        format!(
                            "reading {attribute} used the attribute fallback ({reason}) {}",
                            self.describe_origin()
                        ),
                    ));
                }
            },
        )
    }
    /// Logs, once per member, that a script read a standard element member Lumen lacks.
    pub(super) fn note_unsupported_element_member(
        &self,
        doc: &Document,
        node: NodeId,
        member: &str,
    ) {
        // Document fragments (and shadow roots) are not elements: most listed members are
        // legitimately absent on them.
        if self.document_fragments.contains(&node) {
            return;
        }
        // Text and comment nodes do not implement the Element interface.
        let Some(tag) = doc.tag_name(node) else {
            return;
        };
        let name = STANDARD_ELEMENT_METHODS
            .iter()
            .chain(STANDARD_ELEMENT_PROPERTIES)
            .find(|name| **name == member);
        if let Some(name) = name {
            let owner = format!("<{}>", tag.to_ascii_lowercase());
            self.note_unsupported_dom_member(&owner, name);
        }
    }

    /// Logs, once per member, that a script read a standard method of a DOM interface
    /// prototype (`Element.prototype.animate`, for example) that Lumen lacks.
    pub(super) fn note_unsupported_prototype_member(&self, interface: &str, member: &str) {
        if let Some(name) = STANDARD_ELEMENT_METHODS
            .iter()
            .find(|name| **name == member)
        {
            self.note_unsupported_dom_member(&format!("{interface}.prototype"), name);
        }
    }

    fn note_unsupported_dom_member(&self, owner: &str, name: &'static str) {
        let first_time = {
            let mut reported = self
                .reported_dom_members
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            reported.insert((name, "unsupported member"))
        };
        if first_time {
            report_error(&LumenError::new(
                ErrorTier::Low,
                Subsystem::Script,
                "SCRIPT_UNSUPPORTED_DOM_MEMBER",
                format!(
                    "a script read '{name}' on {owner}, a standard DOM member Lumen does not \
                     provide: the page got undefined and may switch to a fallback or polyfill"
                ),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use lumen_dom::Document;
    use lumen_error::ScopedThreadLogDir;
    use lumen_limits::ResourceLimits;

    use crate::{ScriptContext, ScriptValue};

    fn page(limits: ResourceLimits) -> Document {
        let mut doc = Document::new(limits);
        let root = doc.root();
        let html = doc.create_element("html", &[]).unwrap();
        let body = doc.create_element("body", &[]).unwrap();
        doc.append_child(root, html).unwrap();
        doc.append_child(html, body).unwrap();
        doc
    }

    fn unsupported_reports(logs: &ScopedThreadLogDir) -> Vec<String> {
        std::fs::read_to_string(logs.path().join("low.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter(|line| line.contains("SCRIPT_UNSUPPORTED_DOM_MEMBER"))
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn url_attribute_fallbacks_are_private_and_distinct_from_constructor_errors() {
        let logs = ScopedThreadLogDir::new_temp("reflected_urls");
        let mut limits = ResourceLimits::strict_for_tests();
        limits.max_url_bytes = 64;
        let mut doc = page(limits);
        let mut ctx = ScriptContext::new(limits);
        let value = ctx
            .eval_script(
                &mut doc,
                r#"
            var a=document.createElement('a'), img=document.createElement('img');
            a.setAttribute('href','javascript:privateMarker()');
            img.setAttribute('src','https://');
            a.href === a.getAttribute('href') && a.protocol === '' &&
            a.host === '' && img.src === 'https://' && !URL.canParse(a.href)
        "#,
            )
            .unwrap();
        assert_eq!(value, ScriptValue::Bool(true));
        let low = std::fs::read_to_string(logs.path().join("low.jsonl")).unwrap();
        assert_eq!(low.matches("DOM_URL_FALLBACK").count(), 2);
        assert!(!low.contains("privateMarker"));
        assert!(!logs.path().join("medium.jsonl").exists());
        assert_eq!(
            ctx.eval_script(&mut doc, "new URL(a.href)")
                .unwrap_err()
                .code,
            "INVALID_URL"
        );
        assert_eq!(
            ctx.eval_script(&mut doc, "img.setAttribute('src','x'.repeat(65));img.src")
                .unwrap_err()
                .code,
            "URL_BYTES"
        );
    }

    #[test]
    fn missing_standard_members_are_logged_once_with_where_they_were_read() {
        let logs = ScopedThreadLogDir::new_temp("dom_member_missing");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = page(limits);
        let mut ctx = ScriptContext::new(limits);
        let value = ctx
            .eval_script(
                &mut doc,
                "var b = document.body; \
                 [typeof b.ariaNotify, typeof b.ariaNotify, typeof Element.prototype.ariaNotify].join();",
            )
            .unwrap();
        assert_eq!(
            value,
            ScriptValue::String("undefined,undefined,undefined".into())
        );
        let reports = unsupported_reports(&logs);
        assert_eq!(reports.len(), 1, "{reports:?}");
        assert!(reports[0].contains("'ariaNotify' on <body>"), "{reports:?}");
    }

    #[test]
    fn probing_text_and_comment_nodes_does_not_hide_real_element_warnings() {
        let logs = ScopedThreadLogDir::new_temp("dom_element_probes");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = page(limits);
        let mut ctx = ScriptContext::new(limits);
        let value = ctx.eval_script(&mut doc,
            "var t = document.createTextNode('a'), c = document.createComment('b'); \
             [typeof t.getElementsByTagName, typeof c.querySelectorAll, typeof t.ariaNotify].join();"
        ).unwrap();
        assert_eq!(
            value,
            ScriptValue::String("undefined,undefined,undefined".into())
        );
        assert!(unsupported_reports(&logs).is_empty());
        ctx.eval_script(&mut doc, "typeof document.body.ariaNotify;")
            .unwrap();
        let reports = unsupported_reports(&logs);
        assert_eq!(reports.len(), 1);
        assert!(reports[0].contains("'ariaNotify' on <body>"));
    }

    #[test]
    fn page_expandos_fragments_and_provided_members_are_not_reported() {
        let logs = ScopedThreadLogDir::new_temp("dom_member_quiet");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = page(limits);
        let mut ctx = ScriptContext::new(limits);
        ctx.eval_script(
            &mut doc,
            "var b = document.body; var f = document.createDocumentFragment(); \
             [b.__myFlag, b.tagName, typeof b.matches, f.tagName, typeof Node.prototype.animate];",
        )
        .unwrap();
        let reports = unsupported_reports(&logs);
        assert!(reports.is_empty(), "{reports:?}");
    }

    #[test]
    fn box_metrics_come_from_layout_and_the_root_client_box_is_the_viewport_size() {
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = page(limits);
        let mut ctx = ScriptContext::new(limits);
        let value = ctx
            .eval_script(
                &mut doc,
                "var h = document.documentElement; \
                 var d = document.createElement('div'); d.setAttribute('style', 'width: 120.4px; height: 30px'); \
                 [h.clientWidth === innerWidth, h.clientHeight === window.innerHeight, typeof notDeclaredAnywhere, \
                  screen.availWidth === innerWidth, devicePixelRatio, \
                  d.offsetWidth, d.clientHeight, d.clientTop].join();",
            )
            .unwrap();
        assert_eq!(
            value,
            ScriptValue::String("true,true,undefined,true,1,120,30,0".into())
        );
    }
}
