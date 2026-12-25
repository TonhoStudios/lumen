//! DOM interface objects beyond the core ones (`SVGElement`, `Text`, `ShadowRoot`, ...).
//!
//! Each is a global constructor whose `prototype` inherits from its parent interface, so pages
//! can read and patch `X.prototype` as they do in browsers. Polyfills and frameworks walk such
//! lists at startup (`window[name].prototype`), and a missing one stops the whole script.
//! Instances are not tagged with these interfaces: `instanceof` answers for the core ones.
use std::collections::HashSet;

use super::NameTable;
use super::{HostBuiltin, HostFnIds};

/// The interface a listed one inherits from.
#[derive(Debug, Clone, Copy)]
enum Parent {
    Element,
    HtmlElement,
    CharacterData,
    DocumentFragment,
    /// `Node`.
    Node,
    /// `EventTarget`.
    EventTarget,
    /// Another interface of this list, declared before it.
    Listed(&'static str),
    /// No DOM parent: a plain constructor.
    None,
}

const INTERFACES: &[(&str, Parent)] = &[
    ("SVGElement", Parent::Element),
    ("HTMLAnchorElement", Parent::HtmlElement),
    ("HTMLAreaElement", Parent::HtmlElement),
    ("HTMLBRElement", Parent::HtmlElement),
    ("HTMLBaseElement", Parent::HtmlElement),
    ("HTMLBodyElement", Parent::HtmlElement),
    ("HTMLButtonElement", Parent::HtmlElement),
    ("HTMLCanvasElement", Parent::HtmlElement),
    ("HTMLDataElement", Parent::HtmlElement),
    ("HTMLDataListElement", Parent::HtmlElement),
    ("HTMLDetailsElement", Parent::HtmlElement),
    ("HTMLDialogElement", Parent::HtmlElement),
    ("HTMLDirectoryElement", Parent::HtmlElement),
    ("HTMLDivElement", Parent::HtmlElement),
    ("HTMLDListElement", Parent::HtmlElement),
    ("HTMLEmbedElement", Parent::HtmlElement),
    ("HTMLFieldSetElement", Parent::HtmlElement),
    ("HTMLFontElement", Parent::HtmlElement),
    ("HTMLFormElement", Parent::HtmlElement),
    ("HTMLFrameElement", Parent::HtmlElement),
    ("HTMLFrameSetElement", Parent::HtmlElement),
    ("HTMLHRElement", Parent::HtmlElement),
    ("HTMLHeadElement", Parent::HtmlElement),
    ("HTMLHeadingElement", Parent::HtmlElement),
    ("HTMLHtmlElement", Parent::HtmlElement),
    ("HTMLIFrameElement", Parent::HtmlElement),
    ("HTMLImageElement", Parent::HtmlElement),
    ("HTMLInputElement", Parent::HtmlElement),
    ("HTMLLabelElement", Parent::HtmlElement),
    ("HTMLLegendElement", Parent::HtmlElement),
    ("HTMLLIElement", Parent::HtmlElement),
    ("HTMLLinkElement", Parent::HtmlElement),
    ("HTMLMapElement", Parent::HtmlElement),
    ("HTMLMarqueeElement", Parent::HtmlElement),
    ("HTMLMediaElement", Parent::HtmlElement),
    ("HTMLMenuElement", Parent::HtmlElement),
    ("HTMLMetaElement", Parent::HtmlElement),
    ("HTMLMeterElement", Parent::HtmlElement),
    ("HTMLModElement", Parent::HtmlElement),
    ("HTMLObjectElement", Parent::HtmlElement),
    ("HTMLOListElement", Parent::HtmlElement),
    ("HTMLOptGroupElement", Parent::HtmlElement),
    ("HTMLOptionElement", Parent::HtmlElement),
    ("HTMLOutputElement", Parent::HtmlElement),
    ("HTMLParagraphElement", Parent::HtmlElement),
    ("HTMLParamElement", Parent::HtmlElement),
    ("HTMLPictureElement", Parent::HtmlElement),
    ("HTMLPreElement", Parent::HtmlElement),
    ("HTMLProgressElement", Parent::HtmlElement),
    ("HTMLQuoteElement", Parent::HtmlElement),
    ("HTMLScriptElement", Parent::HtmlElement),
    ("HTMLSelectElement", Parent::HtmlElement),
    ("HTMLSlotElement", Parent::HtmlElement),
    ("HTMLSourceElement", Parent::HtmlElement),
    ("HTMLSpanElement", Parent::HtmlElement),
    ("HTMLStyleElement", Parent::HtmlElement),
    ("HTMLTableCaptionElement", Parent::HtmlElement),
    ("HTMLTableCellElement", Parent::HtmlElement),
    ("HTMLTableColElement", Parent::HtmlElement),
    ("HTMLTableElement", Parent::HtmlElement),
    ("HTMLTableRowElement", Parent::HtmlElement),
    ("HTMLTableSectionElement", Parent::HtmlElement),
    ("HTMLTemplateElement", Parent::HtmlElement),
    ("HTMLTextAreaElement", Parent::HtmlElement),
    ("HTMLTimeElement", Parent::HtmlElement),
    ("HTMLTitleElement", Parent::HtmlElement),
    ("HTMLTrackElement", Parent::HtmlElement),
    ("HTMLUListElement", Parent::HtmlElement),
    ("HTMLUnknownElement", Parent::HtmlElement),
    ("HTMLAudioElement", Parent::Listed("HTMLMediaElement")),
    ("HTMLVideoElement", Parent::Listed("HTMLMediaElement")),
    ("Text", Parent::CharacterData),
    ("Comment", Parent::CharacterData),
    ("CDATASection", Parent::Listed("Text")),
    ("ProcessingInstruction", Parent::CharacterData),
    ("DocumentType", Parent::Node),
    ("ShadowRoot", Parent::DocumentFragment),
    ("Window", Parent::EventTarget),
    ("AbortSignal", Parent::EventTarget),
    ("History", Parent::None),
    ("DOMImplementation", Parent::None),
    ("CSSStyleSheet", Parent::None),
    ("File", Parent::None),
    ("DOMTokenList", Parent::None),
    ("Range", Parent::None),
    ("NodeList", Parent::None),
    ("HTMLCollection", Parent::None),
    ("CSSStyleDeclaration", Parent::None),
    ("DOMRect", Parent::None),
    ("NamedNodeMap", Parent::None),
    ("Attr", Parent::Node),
    ("Location", Parent::None),
    ("Navigator", Parent::None),
    ("Storage", Parent::None),
    ("DOMMatrixReadOnly", Parent::None),
    ("DOMMatrix", Parent::Listed("DOMMatrixReadOnly")),
    ("SVGAnimatedString", Parent::None),
    ("SVGAnimatedLength", Parent::None),
    ("SVGAnimatedRect", Parent::None),
    ("SVGAnimatedNumber", Parent::None),
    ("SVGAnimatedBoolean", Parent::None),
    ("SVGGraphicsElement", Parent::Listed("SVGElement")),
    ("SVGSVGElement", Parent::Listed("SVGGraphicsElement")),
    ("SVGGeometryElement", Parent::Listed("SVGGraphicsElement")),
    ("SVGGradientElement", Parent::Listed("SVGElement")),
    (
        "SVGTextContentElement",
        Parent::Listed("SVGGraphicsElement"),
    ),
    (
        "SVGTextPositioningElement",
        Parent::Listed("SVGTextContentElement"),
    ),
    ("SVGAElement", Parent::Listed("SVGGraphicsElement")),
    ("SVGCircleElement", Parent::Listed("SVGGeometryElement")),
    ("SVGClipPathElement", Parent::Listed("SVGElement")),
    ("SVGDefsElement", Parent::Listed("SVGGraphicsElement")),
    ("SVGDescElement", Parent::Listed("SVGElement")),
    ("SVGEllipseElement", Parent::Listed("SVGGeometryElement")),
    ("SVGFilterElement", Parent::Listed("SVGElement")),
    (
        "SVGForeignObjectElement",
        Parent::Listed("SVGGraphicsElement"),
    ),
    ("SVGGElement", Parent::Listed("SVGGraphicsElement")),
    ("SVGImageElement", Parent::Listed("SVGGraphicsElement")),
    ("SVGLineElement", Parent::Listed("SVGGeometryElement")),
    (
        "SVGLinearGradientElement",
        Parent::Listed("SVGGradientElement"),
    ),
    ("SVGMarkerElement", Parent::Listed("SVGElement")),
    ("SVGMaskElement", Parent::Listed("SVGElement")),
    ("SVGPatternElement", Parent::Listed("SVGElement")),
    ("SVGPolygonElement", Parent::Listed("SVGGeometryElement")),
    ("SVGPolylineElement", Parent::Listed("SVGGeometryElement")),
    (
        "SVGRadialGradientElement",
        Parent::Listed("SVGGradientElement"),
    ),
    ("SVGRectElement", Parent::Listed("SVGGeometryElement")),
    ("SVGStopElement", Parent::Listed("SVGElement")),
    ("SVGSymbolElement", Parent::Listed("SVGGraphicsElement")),
    (
        "SVGTSpanElement",
        Parent::Listed("SVGTextPositioningElement"),
    ),
    (
        "SVGTextElement",
        Parent::Listed("SVGTextPositioningElement"),
    ),
    ("SVGUseElement", Parent::Listed("SVGGraphicsElement")),
    ("SVGPathElement", Parent::Listed("SVGGeometryElement")),
    (
        "HTMLFormControlsCollection",
        Parent::Listed("HTMLCollection"),
    ),
    ("HTMLOptionsCollection", Parent::Listed("HTMLCollection")),
    ("DOMRectReadOnly", Parent::None),
    ("Selection", Parent::None),
    ("MediaQueryList", Parent::EventTarget),
    ("Screen", Parent::EventTarget),
    ("XMLDocument", Parent::None),
    ("ElementInternals", Parent::None),
    ("Performance", Parent::EventTarget),
    ("CustomElementRegistry", Parent::None),
    ("CanvasRenderingContext2D", Parent::None),
    ("DOMStringMap", Parent::None),
];

/// The interface of each HTML element tag that has its own (`<button>` is an
/// `HTMLButtonElement`); other tags are `HTMLElement`s.
const TAG_INTERFACES: &[(&str, &str)] = &[
    ("a", "HTMLAnchorElement"),
    ("area", "HTMLAreaElement"),
    ("audio", "HTMLAudioElement"),
    ("br", "HTMLBRElement"),
    ("base", "HTMLBaseElement"),
    ("body", "HTMLBodyElement"),
    ("button", "HTMLButtonElement"),
    ("canvas", "HTMLCanvasElement"),
    ("data", "HTMLDataElement"),
    ("datalist", "HTMLDataListElement"),
    ("details", "HTMLDetailsElement"),
    ("dialog", "HTMLDialogElement"),
    ("div", "HTMLDivElement"),
    ("dl", "HTMLDListElement"),
    ("embed", "HTMLEmbedElement"),
    ("fieldset", "HTMLFieldSetElement"),
    ("form", "HTMLFormElement"),
    ("hr", "HTMLHRElement"),
    ("head", "HTMLHeadElement"),
    ("h1", "HTMLHeadingElement"),
    ("h2", "HTMLHeadingElement"),
    ("h3", "HTMLHeadingElement"),
    ("h4", "HTMLHeadingElement"),
    ("h5", "HTMLHeadingElement"),
    ("h6", "HTMLHeadingElement"),
    ("html", "HTMLHtmlElement"),
    ("iframe", "HTMLIFrameElement"),
    ("img", "HTMLImageElement"),
    ("input", "HTMLInputElement"),
    ("label", "HTMLLabelElement"),
    ("legend", "HTMLLegendElement"),
    ("li", "HTMLLIElement"),
    ("link", "HTMLLinkElement"),
    ("map", "HTMLMapElement"),
    ("menu", "HTMLMenuElement"),
    ("meta", "HTMLMetaElement"),
    ("meter", "HTMLMeterElement"),
    ("del", "HTMLModElement"),
    ("ins", "HTMLModElement"),
    ("object", "HTMLObjectElement"),
    ("ol", "HTMLOListElement"),
    ("optgroup", "HTMLOptGroupElement"),
    ("option", "HTMLOptionElement"),
    ("output", "HTMLOutputElement"),
    ("p", "HTMLParagraphElement"),
    ("picture", "HTMLPictureElement"),
    ("pre", "HTMLPreElement"),
    ("progress", "HTMLProgressElement"),
    ("blockquote", "HTMLQuoteElement"),
    ("q", "HTMLQuoteElement"),
    ("script", "HTMLScriptElement"),
    ("select", "HTMLSelectElement"),
    ("slot", "HTMLSlotElement"),
    ("source", "HTMLSourceElement"),
    ("span", "HTMLSpanElement"),
    ("style", "HTMLStyleElement"),
    ("caption", "HTMLTableCaptionElement"),
    ("td", "HTMLTableCellElement"),
    ("th", "HTMLTableCellElement"),
    ("col", "HTMLTableColElement"),
    ("colgroup", "HTMLTableColElement"),
    ("table", "HTMLTableElement"),
    ("tr", "HTMLTableRowElement"),
    ("tbody", "HTMLTableSectionElement"),
    ("thead", "HTMLTableSectionElement"),
    ("tfoot", "HTMLTableSectionElement"),
    ("template", "HTMLTemplateElement"),
    ("textarea", "HTMLTextAreaElement"),
    ("time", "HTMLTimeElement"),
    ("title", "HTMLTitleElement"),
    ("track", "HTMLTrackElement"),
    ("ul", "HTMLUListElement"),
    ("video", "HTMLVideoElement"),
];

/// The interface of each SVG element whose tag no HTML element shares, by lowercase tag.
const SVG_TAG_INTERFACES: &[(&str, &str)] = &[
    ("animate", "SVGElement"),
    ("circle", "SVGCircleElement"),
    ("clippath", "SVGClipPathElement"),
    ("defs", "SVGDefsElement"),
    ("desc", "SVGDescElement"),
    ("ellipse", "SVGEllipseElement"),
    ("feblend", "SVGElement"),
    ("fecolormatrix", "SVGElement"),
    ("fecomposite", "SVGElement"),
    ("feflood", "SVGElement"),
    ("fegaussianblur", "SVGElement"),
    ("femerge", "SVGElement"),
    ("femergenode", "SVGElement"),
    ("feoffset", "SVGElement"),
    ("filter", "SVGFilterElement"),
    ("foreignobject", "SVGForeignObjectElement"),
    ("g", "SVGGElement"),
    ("line", "SVGLineElement"),
    ("lineargradient", "SVGLinearGradientElement"),
    ("marker", "SVGMarkerElement"),
    ("mask", "SVGMaskElement"),
    ("path", "SVGPathElement"),
    ("pattern", "SVGPatternElement"),
    ("polygon", "SVGPolygonElement"),
    ("polyline", "SVGPolylineElement"),
    ("radialgradient", "SVGRadialGradientElement"),
    ("rect", "SVGRectElement"),
    ("stop", "SVGStopElement"),
    ("svg", "SVGSVGElement"),
    ("symbol", "SVGSymbolElement"),
    ("text", "SVGTextElement"),
    ("tspan", "SVGTSpanElement"),
    ("use", "SVGUseElement"),
];

/// Whether `tag` names an SVG element. Such elements keep the spelling of their tag in
/// `tagName`, where HTML elements show theirs in uppercase.
pub(crate) fn is_svg_tag(tag: &str) -> bool {
    SVG_TAG_INTERFACES
        .iter()
        .any(|(svg, _)| svg.eq_ignore_ascii_case(tag))
}

/// The registered interfaces: their global names, their prototype parents, and which of them
/// descend from `Node` (their prototypes resolve the native node and element methods).
pub(super) struct Interfaces {
    pub(super) globals: Vec<(&'static str, usize)>,
    pub(super) prototype_parents: Vec<(usize, usize)>,
    pub(super) node_interfaces: HashSet<usize>,
    /// Lowercase tag name to the interface its elements are instances of.
    pub(super) tag_interfaces: NameTable,
    /// The `Text` and `Comment` interfaces.
    pub(super) text: Option<usize>,
    pub(super) comment: Option<usize>,
}

/// Registers a constructor for every listed interface.
pub(super) fn register(
    reg_host: &mut impl FnMut(HostBuiltin) -> usize,
    host_fns: &HostFnIds,
) -> Interfaces {
    let mut ids: NameTable = NameTable::default();
    let mut registered = Interfaces {
        globals: Vec::with_capacity(INTERFACES.len()),
        prototype_parents: Vec::new(),
        node_interfaces: HashSet::new(),
        tag_interfaces: NameTable::default(),
        text: None,
        comment: None,
    };
    for &(name, parent) in INTERFACES {
        let id = reg_host(HostBuiltin::Object);
        ids.insert(name, id);
        registered.globals.push((name, id));
        let (parent_id, is_node) = match parent {
            Parent::Element => (Some(host_fns.element), true),
            Parent::HtmlElement => (Some(host_fns.html_element), true),
            Parent::CharacterData => (Some(host_fns.character_data), true),
            Parent::DocumentFragment => (Some(host_fns.document_fragment), true),
            Parent::Node => (Some(host_fns.node), true),
            Parent::EventTarget => (Some(host_fns.event_target), false),
            Parent::Listed(other) => {
                let other_id = ids.get(other).copied();
                let other_is_node =
                    other_id.is_some_and(|id| registered.node_interfaces.contains(&id));
                (other_id, other_is_node)
            }
            Parent::None => (None, false),
        };
        if let Some(parent_id) = parent_id {
            registered.prototype_parents.push((id, parent_id));
        }
        if is_node {
            registered.node_interfaces.insert(id);
        }
    }
    for &(tag, interface) in TAG_INTERFACES.iter().chain(SVG_TAG_INTERFACES) {
        if let Some(&id) = ids.get(interface) {
            registered.tag_interfaces.insert(tag, id);
        }
    }
    registered.text = ids.get("Text").copied();
    registered.comment = ids.get("Comment").copied();
    registered
}

#[cfg(test)]
mod tests {
    use lumen_dom::Document;
    use lumen_limits::ResourceLimits;

    use crate::{ScriptContext, ScriptValue};

    #[test]
    fn interface_objects_exist_and_inherit_from_their_parents() {
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let mut ctx = ScriptContext::new(limits);
        let value = ctx
            .eval_script(
                &mut doc,
                "var names = ['SVGElement', 'Text', 'Comment', 'CDATASection', \
                 'ProcessingInstruction', 'ShadowRoot', 'Window', 'HTMLTemplateElement']; \
                 var missing = names.filter(function (n) { return typeof window[n] !== 'function'; }); \
                 [missing.length, \
                  Object.getPrototypeOf(Text.prototype) === CharacterData.prototype, \
                  Object.getPrototypeOf(CDATASection.prototype) === Text.prototype, \
                  Object.getPrototypeOf(SVGElement.prototype) === Element.prototype, \
                  typeof SVGElement.prototype.getAttribute, \
                  typeof NodeFilter.SHOW_ALL].join();",
            )
            .unwrap();
        assert_eq!(
            value,
            ScriptValue::String("0,true,true,true,function,number".into())
        );
    }

    #[test]
    fn elements_are_instances_of_their_tag_interface() {
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let mut ctx = ScriptContext::new(limits);
        let value = ctx
            .eval_script(
                &mut doc,
                "var b = document.createElement('button');                  var d = document.createElement('dialog');                  var x = document.createElement('x-thing');                  Object.defineProperty(HTMLButtonElement.prototype, 'kind',                    { get: function () { return 'btn:' + this.localName; } });                  [b instanceof HTMLButtonElement, b instanceof HTMLElement, b instanceof Element,                   b instanceof HTMLInputElement, d instanceof HTMLDialogElement,                   x instanceof HTMLElement, x instanceof HTMLDivElement, b.kind,                   document.createTextNode('t') instanceof Text,                   Object.getPrototypeOf(HTMLVideoElement.prototype) === HTMLMediaElement.prototype,                   typeof b.getAttribute].join();",
            )
            .unwrap();
        assert_eq!(
            value,
            ScriptValue::String(
                "true,true,true,false,true,true,false,btn:button,true,true,function".into()
            )
        );
    }
}
