//! Regression tests for JavaScript fixes made while running large real-world bundles.
use lumen_dom::Document;
use lumen_limits::ResourceLimits;

use crate::{ScriptContext, ScriptValue};

fn run(source: &str) -> ScriptValue {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.eval_script(&mut doc, source).unwrap()
}

fn text(value: &str) -> ScriptValue {
    ScriptValue::String(value.to_string())
}

#[test]
fn global_and_sticky_regexps_advance_last_index() {
    let value = run("var r = /a./g, s = 'a1a2', out = [], m; \
         while ((m = r.exec(s))) { out.push(m[0] + '@' + r.lastIndex); } \
         var y = /a/y; y.lastIndex = 1; \
         out.push(r.lastIndex, y.test('ba'), y.lastIndex, y.test('ba'), y.lastIndex); \
         out.join();");
    assert_eq!(value, text("a1@2,a2@4,0,true,2,false,0"));
}

#[test]
fn regexps_support_lookahead_and_backreferences() {
    let value = run(
        "[/foo(?=bar)/.test('foobar'), /foo(?!bar)/.test('foobar'), \
          /(a)\\1/.test('aa'), /(a)\\1/.test('ab'), 'foobar'.replace(/o(?=b)/, '0')].join();",
    );
    assert_eq!(value, text("true,false,true,false,fo0bar"));
}

#[test]
fn arrays_are_shared_by_reference() {
    let value = run(
        "function add(a) { a.push(1); } var x = []; add(x); var alias = x; alias.push(2); \
         var o = { list: x }; o.list.push(3); \
         [x.join('-'), x === alias, x === [1, 2, 3], [1] === [1]].join();",
    );
    assert_eq!(value, text("1-2-3,true,false,false"));
}

#[test]
fn sort_uses_the_comparator_and_length_truncates_or_extends() {
    let value = run(
        "var s = [3, 1, 10, 2].sort(function (a, b) { return b - a; }); \
         var d = [10, 9, 1].sort(); \
         var t = [1, 2, 3]; t.length = 1; var g = [1]; g.length = 3; \
         [s.join(), d.join(), t.join(), g.length, 1 in g].join('|');",
    );
    assert_eq!(value, text("10,3,2,1|1,10,9|1|3|false"));
}

#[test]
fn cyclic_arrays_join_empty_and_fail_json_with_a_catchable_type_error() {
    let value = run("var c = [1]; c.push(c); var name; \
         try { JSON.stringify(c); name = 'none'; } catch (e) { name = e.name; } \
         [c.join(), name].join('|');");
    assert_eq!(value, text("1,|TypeError"));
}

#[test]
fn errors_thrown_in_promise_callbacks_reject_the_derived_promise() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.eval_script(
        &mut doc,
        "var seen = []; \
         Promise.resolve(1).then(function () { null.x; }) \
             .catch(function (e) { seen.push(e.name); }); \
         new Promise(function () { undefined.y; }) \
             .catch(function (e) { seen.push('executor:' + e.name); });",
    )
    .unwrap();
    ctx.drain_microtasks(&mut doc).unwrap();
    let value = ctx.eval_script(&mut doc, "seen.join();").unwrap();
    assert_eq!(value, text("executor:TypeError,TypeError"));
}

#[test]
fn reading_properties_of_null_or_undefined_throws_a_type_error_saying_where() {
    // The body of `f` starts at byte 13 and the body of `g` at byte 51.
    let value = run(
        "function f() { var u; return u.bar; } function g() { return f(); } \
         var o = null, out = []; \
         try { o.foo; } catch (e) { out.push(e.name + ': ' + e.message); } \
         try { g(); } catch (e) { out.push(e.message); } \
         out.push(String(o?.foo), String(o?.[0])); \
         out.join(' | ');",
    );
    assert_eq!(
        value,
        text(
            "TypeError: cannot read properties of null (reading 'foo' of o) at the top level \
             of script #1 | cannot read properties of undefined (reading 'bar' of u) in the \
             function whose body starts at byte 13 of script #1, called from the function at \
             byte 51 | undefined | undefined"
        )
    );
}

#[test]
fn named_function_expressions_see_their_own_name() {
    let value = run(
        "var fact = function f(n) { return n <= 1 ? 1 : n * f(n - 1); }; \
         var shadow = function g(g) { return g; }; \
         var outer = (function h() { return typeof h; })(); \
         [fact(5), shadow(7), outer, typeof f, typeof h].join();",
    );
    assert_eq!(value, text("120,7,function,undefined,undefined"));
}

#[test]
fn plain_objects_inherit_object_prototype_members() {
    let value = run("var o = { a: 1 }; \
         ['constructor' in o, 'toString' in o, 'hasOwnProperty' in o, 'missing' in o, \
          o.constructor === Object, {}.constructor === Object].join();");
    assert_eq!(value, text("true,true,true,false,true,true"));
}

#[test]
fn redefining_an_accessor_with_an_undefined_getter_removes_the_getter() {
    // Decorators such as Polymer's `@computed` take the getter out of the descriptor
    // (`descriptor.get = undefined`) and define the property again with it.
    let value = run("function A() {} \
         Object.defineProperty(A.prototype, 'x', { configurable: true, enumerable: true, \
           get: function () { return this.missing.field; }, set: function (v) { this.y = v; } }); \
         var d = Object.getOwnPropertyDescriptor(A.prototype, 'x'); \
         (function (desc) { desc.get = void 0; })(d); \
         Object.defineProperty(A.prototype, 'x', d); \
         var kept = Object.getOwnPropertyDescriptor(A.prototype, 'x'); \
         Object.defineProperty(A.prototype, 'z', { get: function () { return 1; } }); \
         Object.defineProperty(A.prototype, 'z', { set: function (v) {} }); \
         var z = Object.getOwnPropertyDescriptor(A.prototype, 'z'); \
         [String(A.prototype.x), typeof kept.get, typeof kept.set, 'x' in A.prototype, \
          typeof z.get, typeof z.set].join();");
    assert_eq!(
        value,
        text("undefined,undefined,function,true,function,function")
    );
}

#[test]
fn nodes_take_the_prototype_a_script_gives_them() {
    // ShadyDOM turns a document fragment into its own shadow root class this way.
    let value = run("function Root() {} \
         Root.prototype = Object.create(DocumentFragment.prototype); \
         Root.prototype.attach = function (host) { this.hostName = host; return this.nodeType; }; \
         var f = document.createDocumentFragment(); f.__proto__ = Root.prototype; \
         var g = document.createElement('div'); Object.setPrototypeOf(g, Root.prototype); \
         [f.attach('x'), f.hostName, f instanceof Root, f instanceof DocumentFragment, \
          Object.getPrototypeOf(f) === Root.prototype, typeof g.attach, \
          f.appendChild(document.createElement('p')) !== null, f.childNodes.length].join();");
    assert_eq!(value, text("11,x,true,true,true,function,true,1"));
}

#[test]
fn intl_formats_numbers_and_reports_the_time_zone() {
    let value = run("[new Intl.NumberFormat('en-u-nu-latn').format(1234567.5), \
          new Intl.NumberFormat('en', { minimumIntegerDigits: 2 }).format(7), \
          Intl.NumberFormat('en', { maximumFractionDigits: 0 }).format(2.6), \
          new Intl.DateTimeFormat().resolvedOptions().timeZone, \
          new Intl.DateTimeFormat('en-US').format(new Date(0))].join('|');");
    assert_eq!(value, text("1,234,567.5|07|3|UTC|1/1/1970"));
}

#[test]
fn xhr_objects_answer_the_in_operator() {
    // YouTube only uses a request object when `"open" in xhr` holds.
    let value = run("var x = new XMLHttpRequest(); \
         ['open' in x, 'onloadend' in x, 'readyState' in x, 'nope' in x].join();");
    assert_eq!(value, text("true,true,true,false"));
}

#[test]
fn nodes_and_window_inherit_methods_installed_on_event_target() {
    // ShadyDOM installs `__shady_dispatchEvent` and friends on `EventTarget.prototype`.
    let value = run(
        "EventTarget.prototype.__probe = function () { return 'inherited'; }; \
         [document.createElement('div').__probe(), document.createTextNode('t').__probe(), \
          typeof window.__probe, Object.getPrototypeOf(Node.prototype) === EventTarget.prototype \
         ].join();",
    );
    assert_eq!(value, text("inherited,inherited,function,true"));
}

#[test]
fn element_collections_offer_item_and_get_named_item() {
    let value = run(
        "var d = document.createElement('div'); d.setAttribute('data-x', '1'); \
         d.appendChild(document.createElement('span')); \
         var a = d.attributes.getNamedItem('DATA-X'); \
         [a.value, d.attributes.getNamedItem('nope'), d.childNodes.item(0).tagName, \
          d.childNodes.item(5)].join();",
    );
    assert_eq!(value, text("1,,SPAN,"));
}

#[test]
fn json_syntax_errors_say_where_json_parse_was_called() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.set_next_script_name("inline script #4");
    let value = ctx
        .eval_script(
            &mut doc,
            "function load(raw) { try { JSON.parse(raw); } catch (e) { return e.message; } } \
             load('<html>');",
        )
        .unwrap();
    let ScriptValue::String(message) = value else {
        panic!("expected a message, got {value:?}");
    };
    assert!(
        message.contains(
            "at byte 0 of 6 in the function whose body starts at byte 19 of inline script #4"
        ),
        "{message}"
    );
}

#[test]
fn fetch_uses_the_url_a_request_was_built_with() {
    // YouTube redefines `request.url` to check that `fetch` is not patched.
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.eval_script(
        &mut doc,
        "var r = new Request('data:application/json;base64,' + btoa('{\"a\":7}'), \
           { method: 'post' }); \
         var seen = [r.method, r.url.slice(0, 5), new Request(r).method]; \
         Object.defineProperty(r, 'url', { get: function () { return 'https://x.invalid/'; } }); \
         fetch(r).then(function (res) { return res.json(); }) \
           .then(function (json) { seen.push(json.a); }, function (e) { seen.push('ERR ' + e); }); \
         var long = new Request('data:text/plain,' + new Array(6001).join('x')); \
         fetch(long).then(function (res) { return res.text(); }) \
           .then(function (body) { seen.push(body.length); }, function (e) { seen.push('ERR ' + e); });",
    )
    .unwrap();
    let value = ctx.eval_script(&mut doc, "seen.join();").unwrap();
    assert_eq!(value, text("POST,data:,POST,7,6000"));
}

#[test]
fn import_node_copies_and_upgrades_custom_elements() {
    // Polymer stamps each instance with `document.importNode(template.content, true)`.
    let value = run("var log = []; \
        class XA extends HTMLElement { constructor() { super(); log.push('ctor'); } \
          connectedCallback() { log.push('conn'); } } \
        customElements.define('x-a', XA); \
        var html = document.createElement('html'); document.appendChild(html); \
        var t = document.createElement('template'); t.innerHTML = '<div><x-a></x-a></div>'; \
        var first = document.importNode(t.content, true); var r = ['import:' + log.join('/')]; \
        var second = document.importNode(t.content, true); \
        r.push('template kept:' + t.content.childNodes.length, 'copies differ:' + (first !== second)); \
        html.appendChild(first); r.push('connected:' + log.join('/')); \
        var shallow = document.importNode(t.content.firstChild, false); \
        r.push('shallow:' + shallow.childNodes.length); \
        var c = second.firstChild.cloneNode(true); r.push('clone:' + log.join('/')); \
        r.join(' ');");
    assert_eq!(
        value,
        text(
            "import:ctor template kept:1 copies differ:true connected:ctor/ctor/conn shallow:0 \
             clone:ctor/ctor/conn/ctor"
        )
    );
}

#[test]
fn instanceof_follows_prototypes_set_with_object_create() {
    // Closure's `goog.inherits` (used by YouTube) sets `Child.prototype = Object.create(...)`.
    let value = run(
        "var A = function() {}; var B = function() {}; var C = function() {}; \
        B.prototype = Object.create(A.prototype); B.prototype.constructor = B; \
        C.prototype = Object.create(B.prototype); \
        var c = new C(); var plain = Object.create(B.prototype); \
        class K extends B {} var k = new K(); \
        [c instanceof C, c instanceof B, c instanceof A, c instanceof Object, \
         plain instanceof A, plain instanceof C, k instanceof A, k instanceof K, \
         B.prototype instanceof A, A.prototype instanceof B, new A() instanceof B, \
         ({}) instanceof A, A instanceof Function, A instanceof Object, A instanceof B].join(' ');",
    );
    assert_eq!(
        value,
        text("true true true true true false true true true false false false true true false")
    );
}

#[test]
fn quadratic_regular_expressions_finish_on_short_inputs() {
    // Polymer parses observer signatures with this pattern; unmatched inputs retry from
    // every start position, which needs work that grows with the square of the input.
    let value = run("var re = /([^\\s]+?)\\(([\\s\\S]*)\\)/; \
        var r = [re.exec('foo(a, b)')[1], re.exec('x'.repeat(300)), re.exec('f(' + 'x'.repeat(298))]; \
        r.push(String(re.test('_compute(a.b, c)'))); r.join(' ');");
    assert_eq!(value, text("foo   true"));
}

#[test]
fn match_media_lists_accept_change_listeners() {
    let value = run("var m = window.matchMedia('(min-width: 1px)'); \
        m.addListener(function() {}); m.removeListener(function() {}); \
        m.addEventListener('change', function() {}); \
        [typeof m.matches, m.media, m.onchange, m.dispatchEvent({})].join(' ');");
    assert_eq!(value, text("boolean (min-width: 1px)  true"));
}

#[test]
fn functions_inherit_object_prototype_methods() {
    // `Object.hasOwnProperty.call(o, k)` is a common minified idiom.
    let value = run("var f = function() {}; f.own = 1; \
        Function.prototype.extra = function() { return 'x'; }; \
        [Object.hasOwnProperty.call({a: 1}, 'a'), typeof f.hasOwnProperty, \
         f.hasOwnProperty('own'), f.hasOwnProperty('missing'), f.extra()].join(' ');");
    assert_eq!(value, text("true function true false x"));
}

#[test]
fn arrays_keep_named_properties() {
    // YouTube builds component lists with `Object.assign([], {__meta: {...}})`.
    let value = run(
        "var a = Object.assign([], {meta: {list: []}}); a.meta.list.push(1); \
        var b = [1, 2]; b.extra = 'e'; b['other'] = 'o'; var alias = b; alias.shared = 's'; \
        var it = b[Symbol.iterator](); var first = it.next().value; \
        [Array.isArray(a), a.meta.list.length, b.extra, b.other, b.shared, b.length, \
         Object.keys(b).join(','), JSON.stringify(b), 'extra' in b, b.hasOwnProperty('extra'), \
         first].join(' ');",
    );
    assert_eq!(
        value,
        text("true 1 e o s 2 0,1,extra,other,shared [1,2] true true 1")
    );
}

#[test]
fn class_lists_are_iterable_token_lists() {
    let value = run(
        "var html = document.createElement('html'); document.appendChild(html); \
        var d = document.createElement('div'); html.appendChild(d); d.className = 'a b  a c'; \
        var cl = d.classList, seen = []; for (var i = 0; i < cl.length; i++) seen.push(cl[i]); \
        var replaced = cl.replace('b', 'z'); \
        [cl.length, seen.join(','), cl.item(1), cl.item(9), replaced, cl.replace('q', 'r'), \
         d.className, cl.value].join(' ');",
    );
    assert_eq!(value, text("3 a,b,c z  true false a z c a z c"));
}

#[test]
fn comments_and_text_nodes_expose_their_data() {
    let value = run("var html = document.createElement('html'); document.appendChild(html); \
        var c = document.createComment('note'), t = document.createTextNode('abc'); \
        html.appendChild(c); html.appendChild(t); \
        var r = [c.nodeType, c.data, c.textContent, t.data, t.nodeValue, t.length, html.nodeValue]; \
        t.data = 'xy'; c.nodeValue = 'changed'; \
        r.push(html.textContent, c.data, html.innerHTML); r.join(' ');");
    assert_eq!(
        value,
        text("8 note note abc abc 3  xy changed <!--changed-->xy")
    );
}

#[test]
fn assigning_proto_relinks_prototypes() {
    // ShadyDOM: `ShadyRoot.prototype.__proto__ = DocumentFragment.prototype`.
    let value = run("function Root() {} \
        (function(p) { p.__proto__ = DocumentFragment.prototype; })(Root.prototype); \
        Node.prototype.patched = function() { return 'patched'; }; \
        var root = new Root(); \
        var P = function() {}; P.prototype.m = function() { return 'm'; }; \
        var o = {}; o.__proto__ = P.prototype; var s = {}; Object.setPrototypeOf(s, P.prototype); \
        [Object.getPrototypeOf(Root.prototype) === DocumentFragment.prototype, \
         root instanceof DocumentFragment, root instanceof Node, root.patched(), \
         o.m(), o instanceof P, o.__proto__ === P.prototype, s.m(), s instanceof P].join(' ');");
    assert_eq!(value, text("true true true patched m true true m true"));
}

#[test]
fn native_dom_methods_have_property_descriptors() {
    // ShadyDOM copies natives through `Object.getOwnPropertyDescriptor` before patching.
    let value = run(
        "var d = Object.getOwnPropertyDescriptor(Element.prototype, 'setAttribute'); \
        var html = document.createElement('html'); document.appendChild(html); \
        var el = document.createElement('div'); html.appendChild(el); \
        d.value.call(el, 'id', 'set-natively'); \
        [typeof d.value, d.writable, d.configurable, el.id, \
         Object.getOwnPropertyDescriptor(Element.prototype, 'noSuchMethod')].join(' ');",
    );
    assert_eq!(value, text("function true true set-natively "));
}

#[test]
fn history_methods_can_be_read_and_bound() {
    let value = run(
        "var push = history.pushState.bind(history); push({n: 1}, '', '#one'); \
        var replace = history.replaceState; replace.call(history, {n: 2}, '', '#two'); \
        [typeof history.pushState, typeof history.back, history.state.n].join(' ');",
    );
    assert_eq!(value, text("function function 2"));
}

#[test]
fn node_type_constants_exist_on_node_and_on_nodes() {
    let value = run(
        "var d = document.createElement('div'), t = document.createTextNode('x'); \
        [Node.ELEMENT_NODE, Node.TEXT_NODE, Node.COMMENT_NODE, Node.DOCUMENT_NODE, \
         Node.DOCUMENT_FRAGMENT_NODE, Node.DOCUMENT_POSITION_CONTAINED_BY, \
         d.nodeType === d.ELEMENT_NODE, t.nodeType === Node.TEXT_NODE, \
         document.createDocumentFragment().nodeType === Node.DOCUMENT_FRAGMENT_NODE].join();",
    );
    assert_eq!(value, text("1,3,8,9,11,16,true,true,true"));
}

#[test]
fn native_prototypes_own_their_methods() {
    let value = run("var E = Element.prototype; \
        if (!E.hasOwnProperty('matches')) { E.matches = E.webkitMatchesSelector; } \
        function F() {} F.prototype.x = 1; \
        var d = document.createElement('div'); d.id = 'k'; \
        [E.hasOwnProperty('matches'), typeof E.matches, d.matches('#k'), \
         Node.prototype.hasOwnProperty('appendChild'), E.hasOwnProperty('nope'), \
         F.prototype.hasOwnProperty('x'), F.prototype.hasOwnProperty('y'), \
         Object.prototype.hasOwnProperty.call(F.prototype, 'constructor')].join();");
    assert_eq!(value, text("true,function,true,true,false,true,false,true"));
}

#[test]
fn nodes_name_their_constructor() {
    let value = run(
        "var d = document.createElement('div'), t = document.createTextNode('x'); \
        class XA extends HTMLElement {} customElements.define('x-a', XA); \
        var x = document.createElement('x-a'); \
        [d.constructor === HTMLElement, d.constructor.name, Element.name, Node.name, \
         t.constructor.name, x.constructor === XA, \
         document.createDocumentFragment().constructor.name].join();",
    );
    assert_eq!(
        value,
        text("true,HTMLElement,Element,Node,CharacterData,true,DocumentFragment")
    );
}

#[test]
fn tree_walkers_move_from_any_current_node() {
    let value = run("var M = document.createTreeWalker(document, NodeFilter.SHOW_ALL, null, false); \
        var N = document.createTreeWalker(document, NodeFilter.SHOW_ELEMENT, null, false); \
        var e = document.createElement('div'), u = document.createElement('u'), i = document.createElement('i'); \
        e.appendChild(u); e.appendChild(document.createTextNode('t')); e.appendChild(i); \
        var f = document.createDocumentFragment(); f.appendChild(document.createElement('b')); \
        var r = []; M.currentNode = e; \
        for (var c = M.firstChild(); c; c = M.nextSibling()) { r.push(c.nodeName); } \
        M.currentNode = u; r.push(M.parentNode().nodeName, M.currentNode === e); \
        N.currentNode = u; r.push(N.nextSibling().nodeName, N.previousSibling().nodeName); \
        M.currentNode = e; r.push(M.lastChild().nodeName, String(M.firstChild())); \
        M.currentNode = f; r.push(M.firstChild().nodeName); \
        var W = document.createTreeWalker(e, NodeFilter.SHOW_ELEMENT); var seen = []; \
        while (W.nextNode()) { seen.push(W.currentNode.nodeName); } \
        while (W.previousNode()) { seen.push(W.currentNode.nodeName); } \
        r.push(seen.join('>')); r.join();");
    assert_eq!(value, text("U,#text,I,DIV,true,I,U,I,null,B,U>I>U>DIV"));
}

#[test]
fn custom_element_reaction_errors_do_not_stop_the_caller() {
    let value = run("var calls = []; \
        class XBad extends HTMLElement { \
          constructor() { super(); calls.push('ctor'); } \
          attributeChangedCallback() { calls.push('attr'); throw new Error('attr boom'); } \
          connectedCallback() { throw new Error('connect boom'); } } \
        XBad.observedAttributes = ['a']; customElements.define('x-bad', XBad); \
        var el = document.createElement('x-bad'); el.setAttribute('a', '1'); \
        var host = document.createElement('div'); host.appendChild(el); \
        class XFail extends HTMLElement { constructor() { super(); throw new Error('ctor boom'); } \
          connectedCallback() { calls.push('never'); } } \
        customElements.define('x-fail', XFail); \
        var f = document.createElement('x-fail'); host.appendChild(f); \
        calls.push('after', el.getAttribute('a')); calls.join();");
    assert_eq!(value, text("ctor,attr,after,1"));
}

#[test]
fn only_element_interfaces_have_element_methods() {
    let value = run("var f = document.createDocumentFragment(); \
        [typeof Element.prototype.getAttribute, typeof HTMLElement.prototype.setAttribute, \
         typeof DocumentFragment.prototype.getAttribute, typeof DocumentFragment.prototype.querySelector, \
         typeof CharacterData.prototype.getAttribute, typeof CharacterData.prototype.remove, \
         typeof f.getAttribute, typeof Node.prototype.appendChild].join();");
    assert_eq!(
        value,
        text("function,function,undefined,function,undefined,function,undefined,function")
    );
}

#[test]
fn dispatched_events_report_their_composed_path() {
    let value = run(
        "var p = document.createElement('div'), c = document.createElement('span'); \
        p.appendChild(c); var seen = []; \
        p.addEventListener('zz', function (e) { \
          seen.push(e.composedPath().map(function (n) { return n.nodeName; }).join('>')); \
          e.stopImmediatePropagation(); }); \
        c.dispatchEvent(new CustomEvent('zz', { bubbles: true })); \
        seen.push(new Event('x').composedPath().length); seen.join();",
    );
    assert_eq!(value, text("SPAN>DIV,0"));
}

#[test]
fn events_keep_properties_scripts_store_on_them() {
    let value = run("var p = document.createElement('div'), seen = []; \
        p.addEventListener('zz', function (e) { e.__target = e.target; e.note = 'n'; e.type = 'other'; }); \
        p.addEventListener('zz', function (e) { seen.push(e.__target === p, e.note, e.type); }); \
        var ev = new CustomEvent('zz'); p.dispatchEvent(ev); seen.push(ev.note); seen.join();");
    assert_eq!(value, text("true,n,zz,n"));
}

#[test]
fn template_contents_have_an_inert_owner_document() {
    let value = run("var made = 0; class XC extends HTMLElement { constructor() { super(); made++; } } \
        customElements.define('x-c', XC); \
        var t = document.createElement('template'); t.innerHTML = '<div><span></span></div>'; \
        var c = t.content, span = c.firstChild.firstChild, inert = span.ownerDocument; \
        var e = inert.createElement('x-c'); span.appendChild(e); \
        var r = [inert === document, c.ownerDocument === inert, document.body === null || document.createElement('i').ownerDocument === document, \
                 e instanceof XC, made]; \
        var copy = document.importNode(c, true); \
        r.push(made, copy.firstChild.firstChild.firstChild instanceof XC); r.join();");
    assert_eq!(value, text("false,true,true,false,0,1,true"));
}

#[test]
fn nested_templates_from_inner_html_have_their_own_content() {
    let value = run("var t = document.createElement('template'); \
        t.innerHTML = '<div><template id=n><b>x</b><i></i></template></div>'; \
        var html = t.innerHTML; var n = t.content.firstChild.firstChild; \
        var f = n.content.ownerDocument.createDocumentFragment(); f.appendChild(n.content); \
        [n.childNodes.length, n.content === n, n.parentNode.nodeName, f.childNodes.length, \
         f.firstChild.nodeName, html].join();");
    assert_eq!(
        value,
        text("0,false,DIV,2,B,<div><template id=\"n\"><b>x</b><i></i></template></div>")
    );
}

#[test]
fn call_depth_errors_say_where_the_script_was() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    let err = ctx
        .eval_script(
            &mut doc,
            "function deep(n) { return deep(n + 1); } deep(0);",
        )
        .unwrap_err();
    assert_eq!(err.code, "SCRIPT_CALL_DEPTH");
    assert!(
        err.message
            .contains("in the function whose body starts at byte"),
        "{}",
        err.message
    );
}

#[test]
fn static_accessors_are_own_properties_of_functions() {
    let value = run("function Base() {} function Child() {} \
        Object.defineProperties(Child, { properties: { configurable: true, get: function () { return { a: 1 }; } } }); \
        Object.setPrototypeOf(Child, Base); Child.plain = 1; \
        [Child.hasOwnProperty('properties'), Object.prototype.hasOwnProperty.call(Child, 'properties'), \
         Child.hasOwnProperty('plain'), Child.hasOwnProperty('name'), Child.hasOwnProperty('missing'), \
         Object.getOwnPropertyNames(Child).indexOf('properties') >= 0, Child.properties.a].join();");
    assert_eq!(value, text("true,true,true,true,false,true,1"));
}

#[test]
fn browsing_limits_queue_thousands_of_mutation_records_in_one_task() {
    let limits = ResourceLimits::browsing();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.eval_script(
        &mut doc,
        "var root = document.createElement('div'); var seen = 0; \
         new MutationObserver(function (records) { seen += records.length; }) \
             .observe(root, { childList: true, subtree: true, attributes: true }); \
         for (var i = 0; i < 3000; i++) { var d = document.createElement('div'); \
             root.appendChild(d); d.setAttribute('data-i', String(i)); }",
    )
    .unwrap();
    let value = ctx.eval_script(&mut doc, "String(seen)").unwrap();
    assert_eq!(value, text("6000"));
}

#[test]
fn mutation_record_limit_errors_say_where_the_script_was() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    let err = ctx
        .eval_script(
            &mut doc,
            "var root = document.createElement('div'); \
             new MutationObserver(function () {}).observe(root, { attributes: true }); \
             function touch() { for (var i = 0; i < 100; i++) root.setAttribute('n', String(i)); } \
             touch();",
        )
        .unwrap_err();
    assert_eq!(err.code, "MUTATION_RECORDS");
    assert!(
        err.message.contains("MutationObserver")
            && err
                .message
                .contains("in the function whose body starts at byte"),
        "{}",
        err.message
    );
}

#[test]
fn delivered_mutation_records_give_their_heap_back() {
    let limits = ResourceLimits::browsing();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.eval_script(
        &mut doc,
        "var root = document.createElement('div'); var seen = 0; \
         var observer = new MutationObserver(function (records) { seen += records.length; }); \
         observer.observe(root, { attributes: true }); \
         function touch() { for (var i = 0; i < 2000; i++) root.setAttribute('n', String(i)); }",
    )
    .unwrap();
    ctx.eval_script(&mut doc, "touch();").unwrap();
    let after_first = ctx.heap_bytes_used();
    for _ in 0..5 {
        ctx.eval_script(&mut doc, "touch();").unwrap();
    }
    assert_eq!(
        ctx.eval_script(&mut doc, "String(seen)").unwrap(),
        text("12000")
    );
    assert!(
        ctx.heap_bytes_used() < after_first + 64 * 1024,
        "heap grew from {after_first} to {}",
        ctx.heap_bytes_used()
    );
}

#[test]
fn heap_limit_errors_say_where_the_script_was() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    let err = ctx
        .eval_script(
            &mut doc,
            "var keep = []; function grow() { for (;;) keep.push({ text: 'x'.repeat(512) }); } grow();",
        )
        .unwrap_err();
    assert_eq!(err.code, "SCRIPT_HEAP_BYTES", "{}", err.message);
    assert!(
        err.message
            .contains("in the function whose body starts at byte"),
        "{}",
        err.message
    );
}

#[test]
fn reflect_runs_the_matching_language_operations() {
    let value = run("function Point(x, y) { this.x = x; this.y = y; } \
        Point.prototype.sum = function () { return this.x + this.y; }; \
        function Other() {} Other.prototype.kind = 'other'; \
        var p = Reflect.construct(Point, [2, 3]); \
        var q = Reflect.construct(Point, [1, 1], Other); \
        function c() {} new c; Reflect.construct(c, [], function () {}); \
        var o = { a: 1 }; Reflect.set(o, 'b', 2); Reflect.defineProperty(o, 'c', { value: 3 }); \
        [p.sum(), p instanceof Point, q.kind, q.x, \
         Reflect.apply(function (a, b) { return this.base + a + b; }, { base: 10 }, [1, 2]), \
         Reflect.get(o, 'b'), Reflect.has(o, 'a'), Reflect.has(o, 'zz'), o.c, \
         Reflect.ownKeys({ k: 1, l: 2 }).join('+'), Reflect.getPrototypeOf(p) === Point.prototype, \
         typeof Reflect.construct, new c instanceof c].join();");
    assert_eq!(
        value,
        text("5,true,other,1,13,2,true,false,3,k+l,true,function,true")
    );
}

#[test]
fn document_properties_stay_whichever_way_scripts_reach_the_document() {
    // The Web Animations polyfill defines `document.timeline` with a getter, then assigns it
    // through `window.document`.
    let value = run("var a = { n: 1 }; var r = []; \
        Object.defineProperty(window.document, 'timeline', { configurable: true, get: function () { return a; } }); \
        try { window.document.timeline = { n: 2 }; } catch (e) { r.push(e.message); } \
        r.push(document.timeline.n); \
        window.document.viaWindow = a; r.push(document.viaWindow.n); \
        document.direct = a; r.push(window.document.direct.n); r.join();");
    assert_eq!(value, text("1,1,1"));
}

#[test]
fn new_on_a_custom_element_class_creates_the_element() {
    let value = run("var built = 0, connected = 0; \
        class XY extends HTMLElement { constructor(n) { super(); built++; this.made = n; } \
          connectedCallback() { connected++; } } \
        customElements.define('x-y', XY); var e = new XY(7); \
        var r = [typeof e.addEventListener, e.tagName, e.made, e instanceof XY]; \
        var host = document.createElement('div'); document.appendChild(host); host.appendChild(e); \
        r.push(built, connected, new (customElements.get('x-y'))().tagName); r.join();");
    assert_eq!(value, text("function,X-Y,7,true,1,1,X-Y"));
}

#[test]
fn es5_custom_elements_construct_through_reflect() {
    // The custom elements ES5 adapter: a plain function returns
    // `Reflect.construct(HTMLElement, [], new.target)`.
    let value = run("var built = 0; \
        function E() { var self = Reflect.construct(HTMLElement, [], E); self.made = ++built; return self; } \
        E.prototype = Object.create(HTMLElement.prototype); E.prototype.constructor = E; \
        Object.setPrototypeOf(E, HTMLElement); customElements.define('e-s', E); \
        var host = document.createElement('div'); document.appendChild(host); \
        host.innerHTML = '<e-s></e-s>'; var up = host.firstChild; \
        var direct = new E(); var created = document.createElement('e-s'); \
        [up.made, up.tagName, typeof up.hasAttribute, direct.tagName, typeof direct.hasAttribute, \
         created.tagName, built].join();");
    assert_eq!(value, text("1,E-S,function,E-S,function,E-S,3"));
}

#[test]
fn a_prototype_assigned_from_another_function_is_the_same_object() {
    let value = run("var F = HTMLElement; var w = function () { return Reflect.construct(F, [], this.constructor); }; \
        w.prototype = F.prototype; w.prototype.constructor = w; w.es5Shimmed = true; Object.setPrototypeOf(w, F); window.HTMLElement = w; \
        var names = 'cloneNode contains getRootNode querySelector querySelectorAll appendChild setAttribute'.split(' '); \
        var r = [names.filter(function (m) { return typeof HTMLElement.prototype[m] !== 'function'; }).join('+') || 'ok']; \
        r.push(HTMLElement.prototype === F.prototype, Object.getPrototypeOf(HTMLElement.prototype) === Element.prototype); \
        class XY extends HTMLElement { constructor() { super(); this.made = 1; } } customElements.define('x-y', XY); \
        var e = document.createElement('x-y'); r.push(e.made, typeof e.cloneNode, e instanceof HTMLElement, new XY().tagName); r.join();");
    assert_eq!(value, text("ok,true,true,1,function,true,X-Y"));
}

#[test]
fn only_event_targets_are_instances_of_event_target() {
    // YouTube swaps a component wrapper for its host element when the wrapper is not one.
    let value = run("function Wrapper() {} var w = new Wrapper(); \
         [document.createElement('div') instanceof EventTarget, window instanceof EventTarget, \
          document instanceof EventTarget, ({}) instanceof EventTarget, w instanceof EventTarget, \
          typeof EventTarget.prototype.addEventListener, typeof Object.prototype.addEventListener, \
          Object.getPrototypeOf(EventTarget.prototype) === Object.prototype].join();");
    assert_eq!(
        value,
        text("true,true,true,false,false,function,undefined,true")
    );
}

#[test]
fn event_target_methods_run_on_any_event_target() {
    let value = run(
        "var hits = []; var add = EventTarget.prototype.addEventListener; \
         add.call(window, 'x-a', function () { hits.push('w'); }); \
         var d = document.createElement('div'); add.call(d, 'x-b', function () { hits.push('d'); }); \
         window.addEventListener('x-c', function (e) { hits.push('direct:' + e.type); }); \
         document.addEventListener('x-d', function () { hits.push('doc'); }); \
         EventTarget.prototype.dispatchEvent.call(window, new Event('x-a')); \
         EventTarget.prototype.dispatchEvent.call(d, new Event('x-b')); \
         var ok = window.dispatchEvent(new Event('x-c')); document.dispatchEvent(new Event('x-d')); \
         hits.push(ok); hits.join();",
    );
    assert_eq!(value, text("w,d,direct:x-c,doc,true"));
}

#[test]
fn events_made_with_create_event_can_be_dispatched() {
    let value = run(
        "var hits = []; var p = document.createElement('div'); var d = document.createElement('div'); p.appendChild(d); \
         p.addEventListener('x-up', function (e) { hits.push(e.type + ':' + e.bubbles); }); \
         window.addEventListener('x-win', function (e) { hits.push(e.detail.n); }); \
         var e = document.createEvent('Event'); e.initEvent('x-up', true, true); d.dispatchEvent(e); \
         var c = document.createEvent('CustomEvent'); c.initCustomEvent('x-win', false, false, { n: 7 }); \
         window.dispatchEvent(c); hits.join();",
    );
    assert_eq!(value, text("x-up:true,7"));
}
