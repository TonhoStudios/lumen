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

#[test]
fn outer_html_uses_the_native_tree_without_cloning_or_running_page_hooks() {
    let (mut ctx, mut doc) = page();
    ctx.eval_script(
        &mut doc,
        r#"
        var box = document.createElement('section');
        box.innerHTML = '<template><b>ok</b></template><!--c--><br>';
        box.setAttribute('title', 'a&b');
        var calls = 0;
        box.cloneNode = function() { calls++; return this.outerHTML; };
        var saved = Object.getOwnPropertyDescriptor(Element.prototype, 'outerHTML').get;
    "#,
    )
    .unwrap();
    let count = doc.node_count();
    let html = r#"<section title="a&amp;b"><template><b>ok</b></template><!--c--><br></section>"#;
    assert_eq!(
        show(ctx.eval_script(
            &mut doc,
            "for(let i=0;i<50;i++) box.outerHTML; box.outerHTML"
        )),
        html
    );
    assert_eq!(show(ctx.eval_script(&mut doc, "saved.call(box)")), html);
    assert_eq!(show(ctx.eval_script(&mut doc, "String(calls)")), "0");
    assert_eq!(doc.node_count(), count);
}

#[test]
fn outer_html_checks_escaped_bytes_and_rejects_cyclic_template_content() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("outer_html_limits");
    let mut limits = ResourceLimits::strict_for_tests();
    limits.max_inner_html_bytes = Some(24);
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    for setup in ["el.textContent = '&&&&';", "el.setAttribute('a', '&&&&');"] {
        let source = format!("var el = document.createElement('div'); {setup} el.outerHTML;");
        assert_eq!(
            ctx.eval_script(&mut doc, &source).unwrap_err().code,
            "STRING_BYTES"
        );
    }
    let (mut ctx, mut doc) = page();
    let node = doc.create_element("template", &[]).unwrap();
    let fragment = doc.create_element("div", &[]).unwrap();
    doc.append_child(fragment, node).unwrap();
    ctx.template_contents.insert(node, fragment);
    assert_eq!(
        crate::dom_api::outer_html(&ctx, &doc, node)
            .unwrap_err()
            .code,
        "DOM_CYCLE"
    );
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
fn blank_frame_navigator_is_separate_and_restricted_after_navigation() {
    assert_eq!(run(
        "var f = document.createElement('iframe'); document.body.appendChild(f); \
         var n = f.contentWindow.navigator; n.extra = 1; \
         var same = n === f.contentWindow.navigator; f.src = 'https://other.example/'; \
         var error = ''; try { void f.contentWindow.navigator; } catch(e) { error = e.name; } \
         return [same, n !== navigator, n.userAgent === navigator.userAgent, navigator.extra, error].join('|');"
    ), "true|true|true||SecurityError");
}

#[test]
fn frames_of_other_pages_hide_their_document() {
    assert_eq!(
        run(
            "var f = document.createElement('iframe'); f.src = 'https://other.example/'; \
             document.body.appendChild(f); \
             var errName = ''; try { void f.contentWindow.document; } catch (e) { errName = e.name; } \
             return [f.contentDocument === null, typeof f.contentWindow.postMessage, errName];"
        ),
        "true,function,SecurityError"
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

/// A page at `https://site.test/app/` that links `sheets` and holds one `<style>` with `css`.
fn page_with_sheets(css: &str, sheets: &[(&str, &str)]) -> (Document, ScriptContext) {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let root = doc.root();
    let html = doc.create_element("html", &[]).expect("html");
    doc.append_child(root, html).expect("append");
    let style = doc.create_element("style", &[]).expect("style");
    doc.append_child(html, style).expect("append");
    doc.set_text_content(style, css).expect("text");
    for (href, _) in sheets {
        let link = doc
            .create_element("link", &[("rel", "stylesheet"), ("href", href)])
            .expect("link");
        doc.append_child(html, link).expect("append");
    }
    let mut ctx = ScriptContext::new(limits);
    ctx.set_origin("https://site.test");
    ctx.set_location_href("https://site.test/app/");
    ctx.set_external_stylesheets(
        &sheets
            .iter()
            .map(|(href, css)| ((*href).to_string(), (*css).to_string()))
            .collect(),
    );
    (doc, ctx)
}

#[test]
fn css_rules_list_the_rules_written_in_style_elements() {
    let (mut doc, mut ctx) = page_with_sheets(
        "/* note */ .a, .b { color: red; margin-top: 2px !important }\n\
         @media (min-width: 1px) { .c { --gap: 4px } .d {} } @keyframes spin { to { top: 0 } }",
        &[],
    );
    let out = ctx.eval_script(
        &mut doc,
        "var rules = document.styleSheets[0].cssRules, a = rules[0], m = rules[1], k = rules[2]; \
         [rules.length, rules === document.styleSheets[0].cssRules, a === rules[0], a.selectorText, \
          a.style.color, a.style.marginTop, a.style.getPropertyPriority('margin-top'), \
          a.style.getPropertyValue('width') === '', a.style.width === '', a.style.length, a.style[1], \
          a.style.cssText, a instanceof CSSStyleRule, m instanceof CSSMediaRule, m.conditionText, \
          m.media.mediaText, m.cssRules.length, m.cssRules[0].style.getPropertyValue('--gap'), \
          k.name, k.cssRules[0].type, k.cssRules[0].keyText].join('|')",
    );
    assert_eq!(
        show(out),
        ".a, .b|red|2px|important|true|true|2|margin-top|color: red; margin-top: 2px !important;|\
         true|true|(min-width: 1px)|(min-width: 1px)|2|4px|spin|8|to"
            .split_once('|')
            .map(|(first, rest)| format!("3|true|true|{first}|{rest}"))
            .unwrap()
    );
}

#[test]
fn inserting_and_deleting_count_the_rules_written_in_the_text() {
    let (mut doc, mut ctx) = page_with_sheets(".a {} .b {}", &[]);
    let out = ctx.eval_script(
        &mut doc,
        "var sheet = document.styleSheets[0], style = sheet.ownerNode, \
             list = () => [...sheet.cssRules].map(r => r.selectorText).join(''); \
         var out = [sheet.insertRule('.c {}', 1), list()]; sheet.deleteRule(0); out.push(list()); \
         sheet.insertRule('.d {}', sheet.cssRules.length); out.push(list()); \
         try { sheet.deleteRule(3); } catch (e) { out.push(e.name); } \
         style.textContent = '.e {}'; out.push(list()); \
         style.firstChild.data = '.f {}'; out.push(list()); out.join('|')",
    );
    assert_eq!(show(out), "1|.a.c.b|.c.b|.c.b.d|IndexSizeError|.e|.f");
}

#[test]
fn writing_to_the_style_of_a_rule_changes_its_sheet() {
    let (mut doc, mut ctx) = page_with_sheets(
        ".a { color: red; top: 0 !important } @media screen { .b {} .c { left: 0 } } \
         @media screen { .b {} } @keyframes k { from { top: 0 } }",
        &[("own.css", ".own { margin: 1px }")],
    );
    let out = ctx.eval_script(
        &mut doc,
        "var sheet = document.styleSheets[0], a = sheet.cssRules[0], style = a.style, out = []; \
         style.color = 'blue'; style.marginTop = {toString() { return '2px' }}; style['left'] = 3; \
         style.color = 'nocolor'; style.width = '1px } .x { top: 0'; style.top = null; \
         style.setProperty('--Gap', '4px', 'IMPORTANT'); style.setProperty('color', 'red', 'no'); \
         out.push(style.removeProperty('margin-top'), style.color, a.style.cssText, \
                  a === sheet.cssRules[0], a.style === style, style.length); \
         var inner = sheet.cssRules[1].cssRules, c = inner[1]; \
         c.style.left = '5px'; c.selectorText = '.d, .e'; c.selectorText = '.f {'; \
         out.push(inner[1] === c, sheet.cssRules[1].cssText, sheet.cssRules[2].cssText); \
         sheet.insertRule('.first {}', 0); a.style.cssText = 'left: 7px'; \
         out.push(sheet.cssRules[1].cssText, sheet.cssRules[1] === a); \
         sheet.cssRules[4].cssRules[0].keyText = '50%'; sheet.cssRules[4].cssRules[0].style = 'top: 9px'; \
         out.push(sheet.cssRules[4].cssText); \
         sheet.deleteRule(1); a.style.left = '8px'; out.push(sheet.cssRules.length); \
         document.styleSheets[1].cssRules[0].style.margin = '2px'; \
         out.push(document.styleSheets[1].cssRules[0].cssText); \
         sheet.ownerNode.textContent = '.a {}'; a.style.left = '8px'; \
         out.push(sheet.cssRules[0].cssText); out.join('|')",
    );
    assert_eq!(
        show(out),
        "2px|blue|color: blue; left: 3; --Gap: 4px !important;|true|true|3|\
         true|@media screen { .b {} .d, .e { left: 5px; } }|@media screen { .b {} }|\
         .a { left: 7px; }|true|@keyframes k { 50% { top: 9px; } }|4|.own { margin: 2px; }|.a {}"
    );
}

#[test]
fn handlers_run_as_properties_and_as_attributes() {
    let (mut doc, mut ctx) = page_with_sheets("", &[]);
    let out = ctx.eval_script(
        &mut doc,
        "var out = [], body = document.body || document.documentElement.appendChild(document.createElement('body')); \
         var fire = (el, type) => el.dispatchEvent(new Event(type, { bubbles: true, cancelable: true })); \
         var d = body.appendChild(document.createElement('div')); \
         out.push(d.onclick, 'onclick' in d, 'ontouchstart' in d); \
         d.addEventListener('click', () => out.push('one')); \
         d.onclick = function (e) { out.push('prop', this === d, e.type); return false; }; \
         d.addEventListener('click', () => out.push('two')); \
         out.push(fire(d, 'click')); d.onclick = null; out.push(fire(d, 'click')); \
         d.onthing = () => out.push('never'); fire(d, 'thing'); \
         out.push('|'); d.id = 'x'; d.setAttribute('onmouseup', 'out.push(id, this === d, event.type) // end'); \
         out.push(typeof d.onmouseup); fire(d, 'mouseup'); \
         d.onmouseup = () => out.push('newer'); fire(d, 'mouseup'); \
         d.setAttribute('onmouseup', 'return false'); out.push(fire(d, 'mouseup')); \
         d.removeAttribute('onmouseup'); out.push(d.onmouseup, fire(d, 'mouseup')); \
         d.setAttribute('onmouseup', 'out.push('); out.push(d.onmouseup, fire(d, 'mouseup')); \
         out.push('|'); document.onkeyup = function () { out.push(this === document); }; \
         window.onkeyup = function () { out.push(this === window); }; fire(d, 'keyup'); \
         out.map(String).join(' ')",
    );
    assert_eq!(
        show(out),
        "null true false one prop true click two false one two true | \
         function x true mouseup newer false null true null true | true true"
    );
}

#[test]
fn click_runs_listeners_and_what_the_element_does() {
    let (mut doc, mut ctx) = page_with_sheets("", &[]);
    let mut run = |script: &str| show(ctx.eval_script(&mut doc, script));
    run(
        "var out = [], $ = id => document.getElementById(id), \
             body = document.body || document.documentElement.appendChild(document.createElement('body')); \
         var said = () => out.splice(0).join(' '); \
         body.innerHTML = '<form onsubmit=\"out.push(`submit`, event.submitter.id); return false\">' \
           + '<input id=c type=checkbox><input id=r type=radio name=n checked><input id=s type=radio name=n>' \
           + '<label id=l for=c>x</label><button id=b><i id=i></i></button><button id=off disabled></button></form>' \
           + '<details id=d><summary id=m>x</summary></details>'; \
         body.addEventListener('change', e => out.push('change', e.target.id)); \
         body.addEventListener('click', e => out.push(e.target.id));",
    );
    assert_eq!(
        run("$('c').click(); said() + $('c').checked"),
        "c change ctrue"
    );
    assert_eq!(
        run("$('l').click(); said() + $('c').checked"),
        "l c change cfalse"
    );
    // The listener sees the new state, which goes back when it cancels the click.
    assert_eq!(
        run(
            "$('c').onclick = function () { out.push(this.checked); return false; }; \
             $('c').click(); said() + $('c').checked"
        ),
        "true cfalse"
    );
    assert_eq!(
        run("$('s').click(); $('s').click(); said() + $('r').checked + $('s').checked"),
        "s change s sfalsetrue"
    );
    assert_eq!(run("$('i').click(); said()"), "i submit b");
    assert_eq!(
        run("$('off').click(); $('m').click(); said() + $('d').open"),
        "mtrue"
    );
    assert_eq!(
        run("$('b').onclick = function () { this.click(); return false; }; $('b').click(); said()"),
        "b"
    );
}

#[test]
fn linked_sheets_list_rules_only_of_their_own_origin() {
    let moved = format!("{}.moved {{}}", crate::REDIRECTED_SHEET_MARK);
    let (mut doc, mut ctx) = page_with_sheets(
        "",
        &[
            ("own.css", ".own {}"),
            ("https://site.test:443/abs.css", ".abs {}"),
            ("https://cdn.test/a.css", ".cdn {}"),
            ("//cdn.test/b.css", ".cdn {}"),
            ("http://site.test/c.css", ".plain {}"),
            ("moved.css", &moved),
        ],
    );
    let script = "[...document.styleSheets].slice(1).map(sheet => { \
           try { return sheet.cssRules.length + sheet.cssRules[0].selectorText; } \
           catch (e) { return e.name; } }).join('|')";
    let refused = "SecurityError|SecurityError|SecurityError|SecurityError";
    assert_eq!(
        show(ctx.eval_script(&mut doc, script)),
        format!("1.own|1.abs|{refused}")
    );
    let out = ctx.eval_script(
        &mut doc,
        "var own = document.styleSheets[1], cdn = document.styleSheets[3], out = []; \
         own.insertRule('.new {}', 1); out.push(own.cssRules.length); \
         try { cdn.insertRule('.x {}'); } catch (e) { out.push(e.name); } \
         cdn.ownerNode.setAttribute('crossorigin', ''); out.push(cdn.cssRules.length); out.join('|')",
    );
    assert_eq!(show(out), "2|SecurityError|0");
    assert!(doc
        .collect_stylesheet_sources()
        .contains(&lumen_dom::StylesheetSource::Inline(
            ".own {}\n.new {}".to_string()
        )));

    // A sandboxed frame has an origin of its own, and a local file reads what lies beside it.
    ctx.set_origin("null");
    assert!(show(ctx.eval_script(&mut doc, script)).starts_with("SecurityError|SecurityError"));
    let (mut doc, mut ctx) =
        page_with_sheets("", &[("a.css", ".a {}"), ("http://x.test/b.css", "")]);
    ctx.set_origin("local://document");
    ctx.set_location_href("local://document");
    assert_eq!(show(ctx.eval_script(&mut doc, script)), "1.a|SecurityError");
}

#[test]
fn template_inner_html_preserves_inert_script_without_executing() {
    let (mut ctx, mut doc) = page();
    let out = ctx.eval_script(
        &mut doc,
        "window.ran = false; \
         var t = document.createElement('template'); \
         t.innerHTML = '<script type=\"application/json\" data-id=\"7\">window.ran = true;</script>'; \
         var s = t.content.children[0]; \
         var attrs = Array.from(s.attributes).map(function(a) { return a.name + '=' + a.value; }).sort().join(','); \
         document.body.appendChild(s); \
         [s.tagName, attrs, s.innerHTML, window.ran].join('|')",
    );
    assert_eq!(
        show(out),
        "SCRIPT|data-id=7,type=application/json|window.ran = true;|false"
    );
    let ran = ctx.eval_script(&mut doc, "window.ran").unwrap();
    assert_eq!(ran, ScriptValue::Bool(false));
}

#[test]
fn instance_non_enumerable_properties_are_hidden_and_prevent_observer_recursion() {
    let (mut ctx, mut doc) = page();
    let out = ctx.eval_script(
        &mut doc,
        "class Boxed { constructor() { this.a = 1; } } \
         function Legacy() { this.b = 2; } \
         var c = new Boxed(), l = new Legacy(); \
         Object.defineProperty(c, '__ob__', { value: 99, enumerable: false, writable: true, configurable: true }); \
         Object.defineProperty(c, 'implicitHidden', { value: 7 }); \
         Object.defineProperty(l, '__ob__', { value: 88, enumerable: false, writable: true, configurable: true }); \
         var forInC = []; for (var k in c) { if (Object.prototype.hasOwnProperty.call(c, k)) forInC.push(k); } \
         var spreadC = Object.keys({ ...c }); \
         var assignC = Object.keys(Object.assign({}, c)); \
         var jsonC = JSON.stringify(c); \
         var descC = Object.getOwnPropertyDescriptor(c, '__ob__'); \
         delete c.__ob__; c.__ob__ = 123; \
         var afterDelete = Object.keys(c); \
         var depth = 0; \
         function Observer(obj) { \
           depth++; \
           Object.defineProperty(obj, '__ob__', { value: this, enumerable: false, writable: true, configurable: true }); \
           this.value = obj; \
           var keys = Object.keys(obj); \
           for (var i = 0; i < keys.length; i++) { observe(obj[keys[i]]); } \
         } \
         function observe(v) { \
           if (!v || typeof v !== 'object') return; \
           if (Object.prototype.hasOwnProperty.call(v, '__ob__') && v.__ob__ instanceof Observer) return v.__ob__; \
           return new Observer(v); \
         } \
         var root = new Boxed(); root.self = root; \
         observe(root); \
         [ \
           forInC.join(','), \
           spreadC.join(','), \
           assignC.join(','), \
           jsonC, \
           String(descC && descC.enumerable), \
           String(l.propertyIsEnumerable('__ob__')), \
           Object.keys(l).join(','), \
           afterDelete.join(','), \
           String(depth) \
         ].join('|')",
    );
    assert_eq!(show(out), "a|a|a|{\"a\":1}|false|false|b|a,__ob__|1");
}

#[test]
fn iframe_content_document_html_inner_html_preserves_head_and_body() {
    let (mut ctx, mut doc) = page();
    let out = ctx.eval_script(
        &mut doc,
        "var f = document.createElement('iframe'); \
         document.body.appendChild(f); \
         var same = f.contentWindow.document === f.contentDocument; \
         f.contentDocument.documentElement.innerHTML = '<!DOCTYPE html>\\n<html lang=\"en\"><head></head><body><p id=\"inside\">ok</p></body></html>'; \
         var s = f.contentDocument.createElement('script'); \
         s.id = 'injected'; \
         f.contentDocument.head.appendChild(s); \
         [ \
           String(same), \
           f.contentDocument.head ? f.contentDocument.head.tagName : 'null', \
           f.contentDocument.body ? f.contentDocument.body.tagName : 'null', \
           f.contentDocument.head.querySelector('#injected') ? 'yes' : 'no', \
           f.contentDocument.body.querySelector('#inside') ? f.contentDocument.body.querySelector('#inside').textContent : 'null', \
           document.querySelector('#injected') ? 'leaked' : 'isolated' \
         ].join('|')",
    );
    assert_eq!(show(out), "true|HEAD|BODY|yes|ok|isolated");
}

#[test]
fn dom_constructors_document_fragment_text_and_comment() {
    let (mut ctx, mut doc) = page();
    let out = ctx.eval_script(
        &mut doc,
        "var f = new DocumentFragment(); \
         var span = document.createElement('span'); \
         var t = new Text('hello'); \
         var tEmpty = new Text(); \
         var c = new Comment('note'); \
         var cEmpty = new Comment(); \
         span.appendChild(t); \
         f.appendChild(span); \
         f.appendChild(c); \
         var host = document.createElement('div'); \
         host.appendChild(f); \
         [ \
           String(f instanceof DocumentFragment), \
           String(f instanceof Node), \
           String(f.nodeType), \
           String(t instanceof Text), \
           String(t.nodeType), \
           t.data, \
           String(tEmpty.data.length), \
           String(c instanceof Comment), \
           String(c.nodeType), \
           c.data, \
           String(cEmpty.data.length), \
           host.textContent, \
           String(host.childNodes.length) \
         ].join('|')",
    );
    assert_eq!(
        show(out),
        "true|true|11|true|3|hello|0|true|8|note|0|hello|2"
    );
}

#[test]
fn event_target_methods_default_null_and_undefined_receiver_to_window() {
    let (mut ctx, mut doc) = page();
    let out = ctx.eval_script(
        &mut doc,
        "'use strict'; \
         var fn = function () {}; \
         EventTarget.prototype.addEventListener.call(undefined, 'w7ping', fn); \
         var dispatchedNull = EventTarget.prototype.dispatchEvent.call(null, new Event('w7ping')); \
         EventTarget.prototype.removeEventListener.call(undefined, 'w7ping', fn); \
         var dispatchedUndef = EventTarget.prototype.dispatchEvent.call(undefined, new Event('w7ping')); \
         var bad = 'no-error'; \
         try { EventTarget.prototype.addEventListener.call(42, 'w7ping', fn); } catch (e) { bad = e.name; } \
         [String(dispatchedNull), String(dispatchedUndef), bad].join('|')",
    );
    assert_eq!(show(out), "true|true|TypeError");
}

#[test]
fn offscreen_canvas_get_context_2d_returns_working_context() {
    let (mut ctx, mut doc) = page();
    let out = ctx.eval_script(
        &mut doc,
        "var oc = new OffscreenCanvas(120, 40); \
         var before = oc.width + 'x' + oc.height; \
         var g = oc.getContext('2d'); \
         var gUpper = oc.getContext('2D'); \
         var webgl = oc.getContext('webgl'); \
         g.fillStyle = '#ff0000'; \
         g.fillRect(0, 0, 10, 10); \
         oc.width = 64; \
         [ \
           before, \
           String(g !== null && typeof g === 'object'), \
           String(gUpper !== null && typeof gUpper === 'object'), \
           String(webgl === null), \
           String(oc.width) \
         ].join('|')",
    );
    assert_eq!(show(out), "120x40|true|true|true|64");
}

#[test]
fn offscreen_canvas_transfer_to_image_bitmap_returns_image_bitmap() {
    let (mut ctx, mut doc) = page();
    let out = ctx.eval_script(
        &mut doc,
        "var oc = new OffscreenCanvas(120, 40); \
         var g = oc.getContext('2d'); \
         g.fillStyle = '#00ff00'; \
         g.fillRect(0, 0, 12, 12); \
         var bm = oc.transferToImageBitmap(); \
         var before = [bm instanceof ImageBitmap, Object.prototype.toString.call(bm), bm.width, bm.height].join(','); \
         bm.close(); \
         before + '|' + bm.width + 'x' + bm.height",
    );
    assert_eq!(show(out), "true,[object ImageBitmap],120,40|0x0");
}

#[test]
fn iterator_own_properties_persist_across_calls_and_aliases() {
    let (mut ctx, mut doc) = page();
    let out = ctx.eval_script(
        &mut doc,
        "function makeIter() { var it = [].entries(); makeIter = function() { return it; }; return it; } \
         makeIter().tag = 'ok'; \
         makeIter().k0 = function(x) { return this.tag + ':' + x; }; \
         var alias = makeIter(); \
         var r1 = makeIter().k0(42); \
         var r2 = alias.k0(7); \
         Object.defineProperty(makeIter(), 'def', { value: function() { return 'defined'; } }); \
         var r3 = alias.def(); \
         delete makeIter().tag; \
         var r4 = String(alias.tag); \
         var it2 = [10, 20].values(); \
         it2.next = function() { return { value: 99, done: false }; }; \
         var r5 = it2.next().value; \
         [r1, r2, r3, r4, r5].join('|')",
    );
    assert_eq!(show(out), "ok:42|ok:7|defined|undefined|99");
}

#[test]
fn compiled_builtin_map_set_array_methods_preserve_semantics_and_patching() {
    let (mut ctx, mut doc) = page();
    let out = ctx.eval_script(
        &mut doc,
        "var m = new Map(); var s = new Set(); var base = [10, 20, 30, 40]; \
         function work(i) { \
           m.set('k' + i, i * 3); \
           s.add('k' + i); \
           var hit = m.has('k' + i) && s.has('k' + i) ? m.get('k' + i) : -1; \
           var sl = base.slice(1, 3); \
           sl.push(hit); \
           var popped = sl.pop(); \
           var delM = m.delete('k' + i); \
           var delS = s.delete('k' + i); \
           return popped + (delM && delS ? 1 : 0); \
         } \
         var sum = 0; \
         for (var i = 0; i < 20; i++) sum += work(i); \
         var m2 = new Map([['a', 1]]); \
         m2.get = function() { return 777; }; \
         function readM(x) { return x.get('a'); } \
         var patched = 0; \
         for (var j = 0; j < 12; j++) patched = readM(m2); \
         sum + '|' + patched",
    );
    assert_eq!(show(out), "590|777");
}
