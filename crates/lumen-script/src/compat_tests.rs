//! Tests of web platform behavior that many sites depend on to start.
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

fn run(source: &str) -> String {
    let (mut ctx, mut doc) = page();
    show(ctx.eval_script(&mut doc, source))
}

/// Runs `setup` with the files of `files`, lets its promises settle and reads `out`.
fn settle(files: &'static [(&str, &str)], setup: &str) -> String {
    let (mut ctx, mut doc) = page();
    ctx.set_fetch_resolver(Some(Arc::new(move |_origin, request| {
        let body = files
            .iter()
            .find(|(url, _)| *url == request.url)
            .unwrap_or_else(|| panic!("unexpected fetch: {}", request.url))
            .1;
        Ok(ScriptFetchResponse::from_bytes(
            200,
            Vec::new(),
            body.as_bytes().to_vec(),
        ))
    })));
    if let Err(err) = ctx.eval_script(&mut doc, setup) {
        return format!("error: {}", err.message);
    }
    for _ in 0..4 {
        let _ = ctx.tick_timers(&mut doc, 50);
    }
    show(ctx.eval_script(&mut doc, "String(out)"))
}

#[test]
fn inline_css_text_replaces_the_whole_block() {
    let value = run(
        "var el = document.createElement('div'); el.setAttribute('style', 'margin: 0'); \
         el.style.cssText = 'color: red; display: block'; \
         var r = [el.getAttribute('style'), el.style.cssText, el.style.color, el.style.margin]; \
         el.style.cssText = ''; r.push(el.hasAttribute('style'), el.style.cssText); \
         el.style.cssText = 'color: blue'; el.style.cssText = null; r.push(el.hasAttribute('style')); \
         r.join('|')",
    );
    assert_eq!(
        value,
        "color: red; display: block;|color: red; display: block;|red||false||false"
    );
}

#[test]
fn null_and_empty_values_remove_inline_style_properties() {
    let value = run(
        "var el = document.createElement('div'); el.setAttribute('style', 'display: none; color: red'); \
         el.style.display = null; var r = [el.getAttribute('style')]; \
         el.style.color = ''; r.push(el.hasAttribute('style')); \
         el.style.setProperty('display', 'flex'); el.style.setProperty('display', null); \
         r.push(el.hasAttribute('style')); \
         el.style.setProperty('color', 'red', 'important'); r.push(el.getAttribute('style')); \
         r.join('|')",
    );
    assert_eq!(value, "color: red|false|false|color: red !important");
}

#[test]
fn custom_elements_construct_through_repeated_es5_adapters() {
    let value = run(
        "function adapt() { var f = HTMLElement; \
           window.HTMLElement = function () { return Reflect.construct(f, [], this.constructor); }; \
           HTMLElement.prototype = f.prototype; HTMLElement.prototype.constructor = HTMLElement; \
           Object.setPrototypeOf(HTMLElement, f); } \
         adapt(); adapt(); adapt(); \
         function Widget() { var self = Reflect.construct(HTMLElement, [], Widget); \
           self.attachShadow({ mode: 'open' }); self.made = true; return self; } \
         Widget.prototype = Object.create(HTMLElement.prototype); Widget.prototype.constructor = Widget; \
         Object.setPrototypeOf(Widget, HTMLElement); customElements.define('x-widget', Widget); \
         document.body.innerHTML = '<x-widget></x-widget>'; var el = document.body.firstChild; \
         [el.made, !!el.shadowRoot, el.tagName].join()",
    );
    assert_eq!(value, "true,true,X-WIDGET");
}

#[test]
fn for_in_finds_the_operations_of_observers() {
    let value = run(
        "var names = []; for (var name in new MutationObserver(function () {})) names.push(name); \
         names.sort().join()",
    );
    assert_eq!(value, "disconnect,observe,takeRecords");
}

#[test]
fn super_finds_native_element_methods() {
    let value = run("class Base extends HTMLElement {} \
         class Child extends Base { read() { return super.getAttribute('data-x'); } } \
         class Direct extends HTMLElement { read() { return super.getAttribute('data-x'); } } \
         customElements.define('x-child', Child); customElements.define('x-direct', Direct); \
         var a = document.createElement('x-child'); a.setAttribute('data-x', '1'); \
         var b = document.createElement('x-direct'); b.setAttribute('data-x', '2'); \
         [a.read(), b.read(), typeof Base.prototype.getAttribute].join()");
    assert_eq!(value, "1,2,function");
}

#[test]
fn performance_is_an_event_target() {
    let value = run(
        "var seen = []; function on(e) { seen.push(e.type + (this === performance ? '!' : '?')); } \
         performance.addEventListener('ping', on); \
         var sent = performance.dispatchEvent(new Event('ping')); \
         performance.removeEventListener('ping', on); performance.dispatchEvent(new Event('ping')); \
         EventTarget.prototype.addEventListener.call(performance, 'pong', on); \
         performance.dispatchEvent(new Event('pong')); \
         [sent, seen.join('+'), performance instanceof EventTarget].join()",
    );
    assert_eq!(value, "true,ping!+pong!,true");
}

#[test]
fn dynamic_import_converts_its_specifier_to_text() {
    let value = settle(
        &[("https://example.com/app/m.js", "export default 'loaded';")],
        "var out = 'pending'; import(new URL('https://example.com/app/m.js')) \
           .then(m => { out = m.default; }, e => { out = e.message; });",
    );
    assert_eq!(value, "loaded");
}

#[test]
fn json_modules_are_imported_with_attributes() {
    let value = settle(
        &[
            ("https://example.com/app/data.json", "{\"items\":[1,2],\"name\":\"n\"}"),
            (
                "https://example.com/app/main.js",
                "import data from './data.json' with { type: 'json' }; \
                 import old from './data.json' assert { type: 'json' }; \
                 export { default as again } from './data.json' with { \"type\": \"json\" }; \
                 export * as ns from './data.json' with { type: 'json' }; \
                 export const text = data.name + data.items.length + (data === old);",
            ),
        ],
        "var out = 'pending'; \
         Promise.all([import('./main.js'), import('./data.json', { with: { type: 'json' } })]) \
           .then(([m, d]) => { out = [m.text, m.again === d.default, m.ns.default === d.default].join(); }, \
                 e => { out = e.message; });",
    );
    assert_eq!(value, "n2true,true,true");
}

#[test]
fn unsupported_module_types_are_refused() {
    let value = settle(
        &[("https://example.com/app/a.css", "a {}")],
        "var out = 'pending'; import('./a.css', { with: { type: 'css' } }) \
           .then(() => { out = 'loaded'; }, e => { out = e.name; });",
    );
    assert_eq!(value, "TypeError");
}

#[test]
fn array_items_are_called_as_properties() {
    let value = run(
        "var list = [function () { return this === list ? 'own' : 'lost'; }, \
           (function () { return this.v; }).bind({ v: 'bound' }), Math.max, \
           new Proxy(function () { return 'proxy'; }, {})]; \
         var r = [list[0](), list[1](), list[2](1, 3), list[3](), list[9]?.()]; \
         Array.prototype[5] = function () { return 'inherited'; }; \
         r.push(list[5](), list[5]?.()); delete Array.prototype[5]; \
         list.extra = function () { return 'named'; }; r.push(list['extra']()); \
         try { list[8](); } catch (e) { r.push(e.name); } r.join()",
    );
    assert_eq!(
        value,
        "own,bound,3,proxy,,inherited,inherited,named,TypeError"
    );
}

#[test]
fn binary_data_urls_keep_their_bytes() {
    let value = settle(
        &[],
        "var out = 'pending'; var url = 'data:application/octet-stream;base64,AP+AQQ=='; \
         var get = function (how) { return fetch(url).then(function (r) { return r[how](); }); }; \
         Promise.all([get('arrayBuffer'), get('bytes'), get('blob'), get('text')]).then(function (r) { \
           out = [new Uint8Array(r[0]).join('-'), r[1].join('-'), r[2].size, r[2].type, \
                  r[3].charCodeAt(1) === 0xfffd, r[3].slice(-1)].join(); \
         }, function (e) { out = String(e); });",
    );
    assert_eq!(
        value,
        "0-255-128-65,0-255-128-65,4,application/octet-stream,true,A"
    );
}

#[test]
fn feature_detection_finds_prototype_attributes() {
    let value = run(
        "var controller = new AbortController(); \
         var request = new Request('https://example.com/', { signal: controller.signal }); \
         var entry = IntersectionObserverEntry.prototype; \
         ['signal' in Request.prototype, Object.prototype.hasOwnProperty.call(Request.prototype, 'signal'), \
          request.signal === controller.signal, new Request(request).signal === controller.signal, \
          'intersectionRatio' in entry, 'isIntersecting' in entry, \
          typeof Object.getOwnPropertyDescriptor(entry, 'isIntersecting').get].join()",
    );
    assert_eq!(value, "true,true,true,true,true,true,function");
}

#[test]
fn function_prototype_properties_are_copied_and_listed() {
    let value = run(
        "function F() {} F.prototype.a = 1; F.prototype.isReactComponent = true; \
         var assigned = Object.assign({}, F.prototype); \
         var spread = {...F.prototype}; \
         const { a, ...rest } = F.prototype; \
         class C { m() {} } C.prototype.b = 2; \
         JSON.stringify([assigned, spread, a, rest, Object.entries(F.prototype), \
           Object.values(F.prototype), Object.keys({...C.prototype})])",
    );
    assert_eq!(
        value,
        r#"[{"a":1,"isReactComponent":true},{"a":1,"isReactComponent":true},1,{"isReactComponent":true},[["a",1],["isReactComponent",true]],[1,true],["b"]]"#
    );
}

#[test]
fn symbol_values_survive_entries_and_values() {
    let value = run(
        "var s = Symbol.for('react.element'); var o = { $$typeof: s }; \
         var e = Object.entries(o); var v = Object.values(o); \
         [e.length, e[0][0], e[0][1] === s, typeof e[0][1], v[0] === s, typeof v[0]].join()",
    );
    assert_eq!(value, "1,$$typeof,true,symbol,true,symbol");
}

#[test]
fn functions_that_are_not_constructors_have_no_prototype() {
    let value = run(
        "function check(f) { return [f.prototype === undefined, 'prototype' in f, \
           Object.prototype.hasOwnProperty.call(f, 'prototype'), \
           Object.getOwnPropertyNames(f).includes('prototype'), \
           Object.getOwnPropertyDescriptor(f, 'prototype') === undefined].join(':'); } \
         class C { m() {} static s() {} get g() { return 1; } } \
         var lit = { m() {}, ['c']() {}, get g() { return 1; } }; \
         var none = [() => {}, lit.m, lit.c, Object.getOwnPropertyDescriptor(lit, 'g').get, \
           C.prototype.m, C.s, Object.getOwnPropertyDescriptor(C.prototype, 'g').get, \
           async function () {}, async () => {}, function () {}.bind(null)]; \
         var some = [function () {}, function* () {}, class {}, { *g() {} }.g]; \
         var custom = () => {}; custom.prototype = 5; \
         [none.every(f => check(f) === 'true:false:false:false:true'), \
          some.every(f => typeof f.prototype === 'object' && 'prototype' in f), \
          custom.prototype, 'prototype' in custom].join()",
    );
    assert_eq!(value, "true,true,5,true");
}

#[test]
fn unchanged_style_writes_do_not_mutate_the_document() {
    let (mut ctx, mut doc) = page();
    let setup = "var el = document.createElement('div'); document.body.appendChild(el); \
                 el.style.color = 'red'; var seen = 0; \
                 new MutationObserver(r => { seen += r.length; }).observe(el, { attributes: true });";
    ctx.eval_script(&mut doc, setup).unwrap();
    let before = doc.revision();
    ctx.eval_script(
        &mut doc,
        "el.style.transition = ''; el.style.color = 'red'; el.style.setProperty('color', 'red'); \
         el.style.removeProperty('transform');",
    )
    .unwrap();
    assert_eq!(doc.revision(), before);
    let _ = ctx.tick_timers(&mut doc, 16);
    assert_eq!(show(ctx.eval_script(&mut doc, "String(seen)")), "0");
    ctx.eval_script(&mut doc, "el.style.color = 'blue';")
        .unwrap();
    assert!(doc.revision() > before);
    let _ = ctx.tick_timers(&mut doc, 16);
    assert_eq!(show(ctx.eval_script(&mut doc, "String(seen)")), "1");
}

#[test]
fn inner_html_keeps_noscript_content_as_text() {
    let value = run(
        "var el = document.createElement('div'); el.innerHTML = '<noscript><b>x</b></noscript>'; \
         var n = el.firstChild; var r = [n.children.length, n.textContent, el.innerHTML]; \
         n.innerHTML = '<i>y</i>'; r.push(n.children.length, n.textContent); \
         var t = document.createElement('template'); t.innerHTML = '<noscript><b>x</b></noscript>'; \
         r.push(t.content.firstChild.children.length); r.join('|')",
    );
    assert_eq!(
        value,
        "0|<b>x</b>|<noscript><b>x</b></noscript>|0|<i>y</i>|1"
    );
}

#[test]
fn call_depth_errors_name_the_repeating_functions() {
    let mut limits = ResourceLimits::browsing();
    limits.max_script_call_depth = 40;
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    let err = ctx
        .eval_script(
            &mut doc,
            "function ping() { return pong(); } function pong() { return ping(); } ping();",
        )
        .unwrap_err();
    assert_eq!(err.code, "SCRIPT_CALL_DEPTH");
    let message = &err.message;
    let repeating = message
        .split("repeating: ")
        .nth(1)
        .and_then(|rest| rest.split(';').next())
        .unwrap_or_default();
    assert!(repeating.contains("ping@"), "{message}");
    assert!(repeating.contains("pong@"), "{message}");
    assert!(message.contains("call stack: "), "{message}");
}

#[test]
fn constructor_errors_describe_the_callee() {
    for (source, expected) in [
        ("var m = {}; new m.Missing();", "'m.Missing' (undefined)"),
        (
            "var m = {}; new m['Missing']();",
            "'m[\"Missing\"]' (undefined)",
        ),
        ("var a, b = 3; new (a || b)();", "'(a || b)' (number)"),
        ("function f() {} new (f())();", "'f(...)' (undefined)"),
        ("new (0, this.Gone)();", "'(..., this.Gone)' (undefined)"),
    ] {
        for compiled in [false, true] {
            let (mut ctx, mut doc) = page();
            ctx.eval_script(&mut doc, "0").unwrap();
            ctx.tree_walking_only = !compiled;
            ctx.compile_after = 0;
            let before = ctx.compiled_calls;
            let message =
                show(ctx.eval_script(&mut doc, &format!("function g() {{ {source} }} g();")));
            assert!(
                message.contains(&format!("new target {expected} is not a constructor")),
                "{message}"
            );
            if compiled {
                assert!(ctx.compiled_calls > before, "{source} was not compiled");
            }
        }
    }
}

#[test]
fn inner_html_keeps_scripts_that_never_run() {
    let (mut ctx, mut doc) = page();
    let kept = ctx.eval_script(
        &mut doc,
        "var div = document.createElement('div'); \
         div.innerHTML = '<script>window.x = 1</script>'; \
         var tag = div.firstChild.tagName; \
         document.body.appendChild(div.removeChild(div.firstChild)); \
         var live = document.createElement('div'); document.body.appendChild(live); \
         live.innerHTML = '<p><script>window.y = 1</script></p>'; \
         live.insertAdjacentHTML('beforeend', '<script>window.z = 1</script>'); \
         var old = document.createElement('i'); live.appendChild(old); \
         old.outerHTML = '<script>window.w = 1</script>'; \
         document.body.appendChild(live.cloneNode(true)); \
         var control = document.createElement('script'); \
         control.textContent = 'window.ran = 1'; document.body.appendChild(control); \
         tag + '|' + document.getElementsByTagName('script').length",
    );
    assert_eq!(show(kept), "SCRIPT|8");
    let after = ctx.eval_script(
        &mut doc,
        "[window.x, window.y, window.z, window.w, window.ran].map(String).join()",
    );
    assert_eq!(show(after), "undefined,undefined,undefined,undefined,1");
}

#[test]
fn is_prototype_of_finds_functions_on_the_prototype_chain() {
    let value = run("var is = Object.prototype.isPrototypeOf; \
         class Base {} class Derived extends Base {} class Deeper extends Derived {} \
         function Old() {} function Child() {} Object.setPrototypeOf(Child, Old); \
         function Unrelated() {} \
         [is.call(Base, Derived), is.call(Base, Deeper), is.call(Old, Child), \
          is.call(Base, Base), is.call(Unrelated, Derived), is.call(Derived, Base), \
          is.call(Base, {}), is.call(Base, 1), is.call(Base, undefined)].join()");
    assert_eq!(value, "true,true,true,false,false,false,false,false,false");
}

#[test]
fn the_built_in_has_instance_does_the_ordinary_test() {
    let value = run("var ordinary = Function.prototype[Symbol.hasInstance]; \
         function Copied() {} \
         Object.defineProperty(Copied, Symbol.hasInstance, { value: ordinary }); \
         class Custom { static [Symbol.hasInstance]() { return false; } } \
         var c = new Copied(), k = new Custom(); \
         [c instanceof Copied, ({}) instanceof Copied, k instanceof Custom, \
          ordinary.call(Custom, k), ordinary.call(Array, []), \
          ordinary.call(HTMLElement, document.body), ordinary.call({}, c)].join()");
    assert_eq!(value, "true,false,false,true,true,true,false");
}
