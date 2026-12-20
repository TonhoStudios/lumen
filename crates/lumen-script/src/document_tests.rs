//! Tests of the document parts site scripts and template libraries rely on: node lists, frames,
//! tree walkers, raw text elements, fragments and modules.
use std::sync::Arc;

use lumen_dom::Document;
use lumen_limits::ResourceLimits;

use crate::{ScriptContext, ScriptFetchResponse, ScriptValue};

fn page() -> (ScriptContext, Document) {
    let limits = ResourceLimits::browsing();
    let mut doc = Document::new(limits);
    let html = doc.create_element("html", &[]).unwrap();
    let body = doc.create_element("body", &[]).unwrap();
    doc.append_child(doc.root(), html).unwrap();
    doc.append_child(html, body).unwrap();
    let mut ctx = ScriptContext::new(limits);
    ctx.set_location_href("https://example.com/app/index.html");
    (ctx, doc)
}

fn show(result: Result<ScriptValue, lumen_error::LumenError>) -> String {
    match result {
        Ok(ScriptValue::String(text)) => text.to_string(),
        Ok(other) => format!("{other:?}"),
        Err(err) => format!("error: {}", err.message),
    }
}

/// The value of `body`, the body of a function, as text.
fn run(body: &str) -> String {
    let (mut ctx, mut doc) = page();
    show(ctx.eval_script(&mut doc, &format!("String((() => {{ {body} }})())")))
}

/// Runs `setup` with the files of `modules`, then reads `out`.
fn run_with_modules(modules: &'static [(&str, &str)], setup: &str) -> String {
    let (mut ctx, mut doc) = page();
    ctx.set_fetch_resolver(Some(Arc::new(move |_origin, request| {
        let body = modules
            .iter()
            .find(|(url, _)| *url == request.url)
            .unwrap_or_else(|| panic!("unexpected module fetch: {}", request.url))
            .1;
        Ok(ScriptFetchResponse {
            status: 200,
            headers: Vec::new(),
            body: body.to_owned(),
            binary_body: None,
        })
    })));
    if let Err(err) = ctx.eval_script(&mut doc, setup) {
        return format!("error: {}", err.message);
    }
    show(ctx.eval_script(&mut doc, "String(out)"))
}

#[test]
fn node_lists_are_not_arrays() {
    assert_eq!(
        run(
            "document.body.innerHTML = '<p></p><p></p>'; var list = document.querySelectorAll('p'); \
             return [list instanceof NodeList, Array.isArray(list), Object.prototype.toString.call(list), \
             typeof list.item, typeof list.map, [...list].length, \
             Object.prototype.toString.call(document.body.children), typeof list.forEach, \
             typeof document.body.children.forEach, 'map' in list, [].map.call(list, n => n.nodeName).join('+')];"
        ),
        "true,false,[object NodeList],function,undefined,2,[object HTMLCollection],function,undefined,false,P+P"
    );
}

#[test]
fn collections_give_items_by_name() {
    assert_eq!(
        run(
            "document.body.innerHTML = '<form id=f name=g><input name=q value=3></form>'; \
             return [document.forms.f === document.forms[0], document.forms.g === document.forms[0], \
             document.forms.f.elements.q.value, document.forms.none === undefined, \
             Object.keys(document.forms)];"
        ),
        "true,true,3,true,0"
    );
}

#[test]
fn attributes_are_a_named_node_map() {
    assert_eq!(
        run(
            "var d = document.createElement('div'); d.setAttribute('onfocusin', 't'); d.title = 'x'; \
             var a = d.attributes; a.onfocusin.expando = 'kept'; \
             return [a instanceof NamedNodeMap, Array.isArray(a), a.title.value, a.length, \
             a.getNamedItem('title').value, a.item(0).name, a.missing === undefined];"
        ),
        "true,false,x,2,x,onfocusin,true"
    );
}

#[test]
fn tree_walkers_can_stand_on_the_document() {
    assert_eq!(
        run(
            "var t = document.createElement('template'); t.innerHTML = '<b><!--one--></b><i></i>'; \
             var w = document.createTreeWalker(document, 129); w.currentNode = t.content; var seen = []; \
             for (var n = w.nextNode(); n; n = w.nextNode()) seen.push(n.nodeName); \
             w.currentNode = document; return seen.join('+') + (w.currentNode === document);"
        ),
        "B+#comment+Itrue"
    );
}

#[test]
fn template_markers_survive_as_comments() {
    assert_eq!(
        run(
            "var t = document.createElement('template'); t.innerHTML = '<?part$1$><b><?x></b>'; \
             return [...t.content.childNodes].map(n => n.nodeName + n.data).join('|') + t.innerHTML;"
        ),
        "#comment?part$1$|Bundefined<!--?part$1$--><b><!--?x--></b>"
    );
}

#[test]
fn raw_text_elements_keep_their_text_as_written() {
    assert_eq!(
        run(
            "var s = document.createElement('script'); s.type = 'x'; s.innerHTML = 'a<b&&c>d;&amp;'; \
             var c = document.createElement('style'); c.innerHTML = 'a>b{}'; \
             var t = document.createElement('textarea'); t.innerHTML = '<b>&amp;'; \
             var p = document.createElement('p'); p.innerHTML = 'x&lt;y'; \
             return [s.textContent, s.innerHTML, c.outerHTML, c.children.length, t.value, p.innerHTML].join('|');"
        ),
        "a<b&&c>d;&amp;|a<b&&c>d;&amp;|<style>a>b{}</style>|0|<b>&|x&lt;y"
    );
}

#[test]
fn blank_frames_have_a_document_of_their_own() {
    assert_eq!(
        run(
            "var f = document.createElement('iframe'), before = f.contentWindow; document.body.appendChild(f); \
             var w = f.contentWindow; w.mine = 1; w.document.open(); w.document.write('<p id=z>hi</p>'); \
             w.document.close(); \
             return [before, w === f.contentWindow, w.document === f.contentDocument, w.parent === window, \
             w.document.getElementById('z').textContent, document.getElementById('z'), window.mine].join('|');"
        ),
        "|true|true|true|hi||"
    );
}

#[test]
fn frames_of_other_pages_hide_their_document() {
    assert_eq!(
        run(
            "var f = document.createElement('iframe'); f.src = 'https://other.example/'; \
             document.body.appendChild(f); \
             return [f.contentDocument === null, typeof f.contentWindow.postMessage, f.contentWindow.document];"
        ),
        "true,function,"
    );
}

#[test]
fn document_fragments_and_text_have_the_parent_and_child_methods() {
    assert_eq!(
        run(
            "var f = document.createDocumentFragment(); f.append('b', document.createElement('i')); f.prepend('a'); \
             f.lastChild.id = 'x'; var found = f.getElementById('x').nodeName; \
             var d = document.createElement('div'); d.append('mid'); var t = d.firstChild; \
             t.before('1'); t.after('2'); t.replaceWith('+'); \
             var first = f.textContent; f.replaceChildren('z'); \
             return [first, found, d.textContent, f.textContent, document.getRootNode() === document];"
        ),
        "ab,I,1+2,z,true"
    );
}

#[test]
fn svg_elements_have_their_interfaces() {
    assert_eq!(
        run(
            "var p = document.createElementNS('http://www.w3.org/2000/svg', 'path'); \
             return [p instanceof SVGElement, p instanceof HTMLElement, p.tagName];"
        ),
        "true,false,path"
    );
}

#[test]
fn response_bodies_can_be_read_as_streams() {
    let (mut ctx, mut doc) = page();
    ctx.eval_script(
        &mut doc,
        "var out = ''; (async () => { var reader = new Response('abc').body.getReader(), part; \
         while (!(part = await reader.read()).done) out += new TextDecoder().decode(part.value); out += '.'; \
         var own = new ReadableStream({ start(c) { c.enqueue(1); c.enqueue(2); c.close(); } }); \
         for await (var n of own) out += n; })();",
    )
    .unwrap();
    assert_eq!(show(ctx.eval_script(&mut doc, "out")), "abc.12");
}

#[test]
fn modules_may_import_each_other() {
    let out = run_with_modules(
        &[
            (
                "https://example.com/app/a.js",
                "import { b } from './b.js'; export function a() { return 'a'; } export const both = () => a() + b();",
            ),
            (
                "https://example.com/app/b.js",
                "import { a } from './a.js'; export function b() { return 'b' + a(); }",
            ),
        ],
        "var out = 'pending'; import('./a.js').then(m => { out = m.both(); }, e => { out = e.message; });",
    );
    assert_eq!(out, "aba");
}

#[test]
fn modules_wait_at_the_top_level() {
    let out = run_with_modules(
        &[(
            "https://example.com/app/slow.js",
            "const value = await Promise.resolve('ready'); export default value;",
        )],
        "var out = 'pending'; import('./slow.js').then(m => { out = m.default; }, e => { out = e.message; });",
    );
    assert_eq!(out, "ready");
}

#[test]
fn styles_of_created_documents_have_sheets() {
    let mut doc = Document::new(ResourceLimits::strict_for_tests());
    let mut ctx = ScriptContext::new(ResourceLimits::strict_for_tests());
    let out = ctx.eval_script(
        &mut doc,
        "var made = document.implementation.createHTMLDocument(''), style = made.createElement('style'); \
         var before = style.sheet; made.head.appendChild(style); var sheet = style.sheet; \
         sheet.insertRule('a { color: red }', 0); var rule = sheet.cssRules[0]; \
         [before, sheet.cssRules.length, rule instanceof CSSStyleRule, rule instanceof CSSMediaRule, \
          rule instanceof CSSRule, document.styleSheets.length].join()",
    );
    assert_eq!(show(out), ",1,true,false,true,0");
}

#[test]
fn the_dom_uses_the_text_objects_give_themselves() {
    let mut doc = Document::new(ResourceLimits::strict_for_tests());
    let mut ctx = ScriptContext::new(ResourceLimits::strict_for_tests());
    let out = ctx.eval_script(
        &mut doc,
        "var f = () => 1; f.toString = () => 'f'; class K { toString() { return 'k'; } } \
         var k = new K(), e = document.createElement('div'), out = []; \
         e.textContent = f; out.push(e.textContent); e.innerHTML = k; out.push(e.innerHTML); \
         e.className = k; out.push(e.className); e.classList.add(f); out.push(e.className); \
         e.setAttribute('x', k); out.push(e.getAttribute('x')); e.dataset.q = f; out.push(e.dataset.q); \
         e.append(f, k, document.createElement('i')); out.push(e.innerHTML); \
         var t = document.createTextNode(k); t.data += f; out.push(t.data); \
         Element.prototype.setAttribute.call(e, 'x', f); out.push(e.getAttribute('x')); \
         e.style.setProperty('--x', k); out.push(e.style.getPropertyValue('--x')); \
         var own = document.createElement('my-el'); own.value = k; out.push(own.value === k); \
         e.held = k; out.push(e.held === k); out.join()",
    );
    assert_eq!(show(out), "f,k,k,k f,k,f,kfk<i></i>,kf,f,k,true,true");
}

#[test]
fn documents_lack_the_methods_of_elements() {
    assert_eq!(
        run(
            "return [document.getAttribute, document.hasAttribute, document.closest, \
             document.click, typeof document.querySelector, typeof document.append, \
             typeof document.contains, typeof document.body.hasAttribute]"
        ),
        ",,,,function,function,function,function"
    );
}
