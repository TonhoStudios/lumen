//! Regression tests for JavaScript fixes made while running large real-world bundles.
use lumen_dom::Document;
use lumen_limits::ResourceLimits;

use crate::{ScriptContext, ScriptValue};

fn run(source: &str) -> ScriptValue {
    run_within(source, ResourceLimits::strict_for_tests())
}

/// [`run`] for scripts that loop over a few hundred entries.
fn run_long(source: &str) -> ScriptValue {
    let limits = ResourceLimits {
        max_script_steps: 100_000,
        max_script_heap_bytes: 4 * 1024 * 1024,
        ..ResourceLimits::strict_for_tests()
    };
    run_within(source, limits)
}

fn run_within(source: &str, limits: ResourceLimits) -> ScriptValue {
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.eval_script(&mut doc, source).unwrap()
}

fn text(value: &str) -> ScriptValue {
    ScriptValue::String(value.to_string().into())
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
fn prototype_descriptors_control_enumeration_and_survive_redefinition() {
    let value = run_long(
        "function C() {} let p = C.prototype; \
         Object.defineProperty(p, 'quiet', {value: 1, configurable: true}); \
         p.publicKey = 2; let a = new C(); let seen = []; \
         for (let key in a) seen.push(key); \
         let out = [Object.keys(Object.prototype).length, seen.join(), \
             Object.getOwnPropertyDescriptor(Object.prototype, '__lookupGetter__').enumerable, \
             Object.keys(p).join(), a.quiet]; \
         Object.defineProperty(p, 'quiet', {value: 3}); \
         out.push(Object.keys({...p}).join()); \
         Object.defineProperty(p, 'quiet', {enumerable: true}); \
         out.push(Object.keys(p).length); \
         Object.defineProperty(p, 'publicKey', {enumerable: false}); \
         out.push(Object.keys(p).join()); delete p.publicKey; p.publicKey = 4; \
         out.push(Object.keys(p).length); out.join('|');",
    );
    assert_eq!(
        value,
        text("0|publicKey|false|publicKey|1|publicKey|2|quiet|2")
    );
}

#[test]
fn repeated_lookaheads_do_not_exhaust_the_match_budget_on_short_text() {
    let value = run_long(
        r"let r = /(?=.*\balpha\b)(?=.*\bomega\b)|(?=.*\bcopper\b)(?=.*\bgreen\b)|(?=.*\bwinter\b)(?=.*\bstorm\b)|(?=.*\bblue\b)(?=.*\bstone\b)|(?=.*\bnorth\b)(?=.*\bsouth\b)|(?=.*\bwest\b)(?=.*\beast\b)/i;
        let s = 'prefix '.repeat(18);
        [r.test(s), r.test(s+'NORTH south'), r.test(s+'north\nsouth')].join();",
    );
    assert_eq!(value, text("false,true,false"));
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
           .then(function (json) { seen[3] = json.a; }, function (e) { seen.push('ERR ' + e); }); \
         var long = new Request('data:text/plain,' + new Array(6001).join('x')); \
         fetch(long).then(function (res) { return res.text(); }) \
           .then(function (body) { seen[4] = body.length; }, function (e) { seen.push('ERR ' + e); });",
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
        text("false,HTMLDivElement,Element,Node,Text,true,DocumentFragment")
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
fn literal_replacement_respects_heap_and_step_limits() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("replace_limits");
    for (source, code) in [
        (
            "'a'.repeat(1024).replaceAll('a', 'x'.repeat(512))",
            "SCRIPT_HEAP_BYTES",
        ),
        ("'a'.repeat(5000).replaceAll('a', '')", "SCRIPT_STEPS"),
    ] {
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let mut ctx = ScriptContext::new(limits);
        assert_eq!(ctx.eval_script(&mut doc, source).unwrap_err().code, code);
    }
}

#[test]
fn new_instance_fields_recheck_inherited_descriptors_and_keep_field_order() {
    let value = run_long(
        r#"
        function Box(v) {
            if (v % 2) this.first = v;
            this.item = v;
            this.last = this.item;
        }
        for (let i = 0; i < 100; i++) new Box(i);
        const old = new Box(3);
        Object.defineProperty(Box.prototype, 'item', {
            configurable: true,
            get() { return this.saved + 1; },
            set(v) { this.saved = v * 2; }
        });
        const viaSetter = new Box(4);
        Object.defineProperty(Box.prototype, 'item', {
            configurable: true, get() { return 12; }, set: undefined
        });
        const viaGetter = new Box(5);
        delete Box.prototype.item;
        const own = new Box(6);
        function update(o, v) { o.item = v; }
        update(own, 8);
        delete own.item;
        update(own, 9);
        [old.item, viaSetter.saved, viaSetter.last, viaGetter.last,
         Object.keys(viaGetter).join('/'), Object.keys(own).join('/'), own.item].join(',')
    "#,
    );
    assert_eq!(value, text("3,8,9,12,first/last,last/item,9"));
}

#[test]
fn constructor_field_initialization_cannot_bypass_the_script_heap_limit() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("instance_write_limit");
    let limits = ResourceLimits {
        max_script_steps: 100_000,
        max_script_heap_bytes: 32 * 1024,
        ..ResourceLimits::strict_for_tests()
    };
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    let error = ctx
        .eval_script(
            &mut doc,
            "function Row(n) { this.index = n; this.label = 'row' + n; }
         const rows = []; for (let i = 0; i < 2000; i++) rows.push(new Row(i));",
        )
        .unwrap_err();
    assert_eq!(error.code, "SCRIPT_HEAP_BYTES");
}

#[test]
fn instance_reads_preserve_getters_and_inheritance_after_field_changes() {
    let value = run(
        "function A() { this.x = 2; } A.prototype.x = 7; const a = new A(); \
         const seen = [a.x, a['x'], a.__proto__ === A.prototype]; \
         Object.defineProperty(a, 'y', { get() { return this.x + 1; } }); \
         seen.push(a.y); delete a.x; seen.push(a.x, a.y, typeof a.absent); seen.join();",
    );
    assert_eq!(value, text("2,2,true,3,7,8,undefined"));
}

#[test]
fn inherited_proxy_methods_and_forwarded_sets_keep_the_receiver() {
    let value = run(r#"
        const parent = { read() { return this.x; } };
        let writes = 0;
        const proxy = new Proxy(parent, {
            get(t,k,r) { return t[k]; },
            set(t,k,v,r) { writes++; return Reflect.set(t,k,v,r); }
        });
        const obj = {};
        Object.setPrototypeOf(obj, proxy);
        obj.x = 7;
        obj.x++;
        let caught = false;
        const bad = Object.create(new Proxy({}, { get() { throw new Error("bad"); } }));
        try { bad.key; } catch (e) { caught = e.message === "bad"; }
        [obj.read(), writes, Object.hasOwn(obj, 'x'), 'x' in parent, caught].join();
    "#);
    assert_eq!(value, text("8,1,true,false,true"));
}

#[test]
fn custom_element_getter_can_return_a_method() {
    let value = run(r#"
        class Widget extends HTMLElement {
            get label() { return function() { return this.tagName; }; }
        }
        customElements.define('x-widget', Widget);
        document.createElement('x-widget').label();
    "#);
    assert_eq!(value, text("X-WIDGET"));
}

#[test]
fn reflect_construct_uses_new_target_during_initialization() {
    let value = run(r#"
        class Base { constructor(n) { this.total = n + this.start; this.target = new.target; } }
        class Derived extends Base { constructor(n) { super(n); this.total++; } }
        function Other() {}
        Other.prototype.start = 7;
        const obj = Reflect.construct(Derived, [4], Other);
        const replacement = {};
        function Returns() { return replacement; }
        const result = Reflect.construct(Returns, [], Other);
        let rejected = false;
        try { Reflect.construct(Base, [], null); } catch (e) { rejected = e instanceof TypeError; }
        [obj.total, obj.target === Other, obj instanceof Other, result === replacement,
         Object.getPrototypeOf(result) === Object.prototype, rejected].join();
    "#);
    assert_eq!(value, text("12,true,true,true,true,true"));
}

#[test]
fn proxy_prototype_observes_constructor_reads_and_writes() {
    let value = run(r#"
        const host = { start: 7 };
        let reader, writer;
        function Adapter() {}
        const proxy = new Proxy(host, {
            get(t,k,r) { reader = r; return t[k]; },
            set(t,k,v,r) { writer = r; t[k] = v; return true; },
            has(t,k) { return k === 'virtual' || k in t; }
        });
        Adapter.prototype = proxy;
        class Init { constructor() { this.answer = this.start + 1; } }
        let instance = Reflect.construct(Init, [], Adapter);
        let direct = new Adapter();
        direct.x = 12;
        [host.answer, reader === instance, writer === direct, host.x,
         Object.getPrototypeOf(instance) === proxy, 'virtual' in instance,
         Object.hasOwn(instance, 'answer')].join();
    "#);
    assert_eq!(value, text("8,true,true,12,true,true,false"));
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

#[test]
fn dom_token_list_and_create_range_work_for_site_scripts() {
    let value = run("var r = document.createRange(); \
         var frag = r.createContextualFragment('<p id=\"hi\">hello</p>'); \
         var host = document.createElement('div'); \
         host.appendChild(frag); \
         [typeof DOMTokenList, typeof DOMTokenList.prototype, \
          typeof r.getBoundingClientRect().left, \
          host.querySelector('#hi').textContent].join();");
    assert_eq!(value, text("function,object,number,hello"));
}

#[test]
fn method_errors_keep_their_exception_and_report_the_active_handler() {
    let logs = lumen_error::ScopedThreadLogDir::new_temp("method_probes");
    let limits = ResourceLimits::strict_for_tests();
    let mut ctx = ScriptContext::new(limits);
    let mut doc = Document::new(limits);
    let caught = ctx
        .eval_script(
            &mut doc,
            r#"
        var kinds = [];
        function probe() { (new Uint8Array(2)).missingProbe(); }
        try { probe(); } catch (e) { kinds.push(e.name); }
        try { Array.prototype.reduce.call(null, function(){}); } catch (e) { kinds.push(e.name); }
        try { var absent; absent.createPolicy(); } catch (e) { kinds.push(e.name); }
        kinds.join();
    "#,
        )
        .unwrap();
    assert_eq!(caught, text("TypeError,TypeError,TypeError"));
    let low = std::fs::read_to_string(logs.path().join("low.jsonl")).unwrap();
    assert_eq!(low.matches("SCRIPT_TYPE_IN_TRY").count(), 3);
    assert!(low.contains("reduce called on null"));
    let err = ctx
        .eval_script(&mut doc, "try { absent.outside(); } finally {}")
        .unwrap_err();
    assert_eq!(err.code, "SCRIPT_UNCAUGHT_THROW");
    let err = ctx.eval_script(&mut doc, "absent.direct();").unwrap_err();
    assert_eq!(err.code, "SCRIPT_TYPE_ERROR");
    let medium = std::fs::read_to_string(logs.path().join("medium.jsonl")).unwrap();
    assert!(medium.contains("outside"));
    assert!(medium.contains("direct"));
    assert!(!medium.contains("missingProbe"));
    assert!(!medium.contains("createPolicy"));
}

#[test]
fn reference_diagnostics_distinguish_protected_lookups() {
    let logs = lumen_error::ScopedThreadLogDir::new_temp("protected_lookup");
    let limits = ResourceLimits::strict_for_tests();
    let mut ctx = ScriptContext::new(limits);
    let mut doc = Document::new(limits);
    let caught = ctx.eval_script(&mut doc, "var kind; try { try { missingProbe?.value } finally {} } catch (e) { kind=e.name } kind").unwrap();
    assert_eq!(caught, text("ReferenceError"));
    let low = std::fs::read_to_string(logs.path().join("low.jsonl")).unwrap();
    assert!(low.contains("SCRIPT_REFERENCE_IN_TRY"));
    let err = ctx.eval_script(&mut doc, "missingOutside").unwrap_err();
    assert_eq!(err.code, "SCRIPT_REFERENCE_ERROR");
    let medium = std::fs::read_to_string(logs.path().join("medium.jsonl")).unwrap();
    assert!(medium.contains("missingOutside"));
    assert!(!medium.contains("missingProbe"));
}

#[test]
fn boxed_properties_survive_aliases_and_array_storage() {
    let result = run(r#"
        var tokens = [], token, filters = {TAG: function(value) {return value}};
        tokens.push(token = new String("div"));
        token.type = "TAG";
        token.matches = ["found"];
        token[0] = "x";
        token.length = 1;
        var copy = tokens[0];
        var result = filters[copy.type].apply(null, copy.matches);
        Object.defineProperty(copy, "hidden", {value: "ok"});
        var snapshot = {...copy};
        var keys = Object.keys(copy).join("/");
        delete copy.matches;
        var number = Object(42), alias = number;
        alias.extra = "shared";
        [result, token.hidden, snapshot.type, snapshot.hidden, keys, token.matches, copy.length, copy[0], number.extra, new String("div").type].join();
    "#);
    assert_eq!(
        result,
        text("found,ok,TAG,,0/1/2/type/matches,,3,d,shared,")
    );
}

#[test]
fn live_object_prototype_assignment_and_wrapper_constructors_work() {
    let value = run(
        "var p = function(x) { return new p.fn.init(x); }; \
         p.fn = p.prototype = { init: function(x) { this.x = x; return this; } }; \
         p.fn.init.prototype = p.fn; \
         p.fn.getX = function() { return this.x; }; \
         var inst = p(42); \
         var s = new String('ok'); \
         var b = new Boolean(true); \
         [p.fn.init.prototype === p.fn, inst instanceof p, inst.getX(), String(s), Boolean(b)].join();",
    );
    assert_eq!(value, text("true,true,42,ok,true"));
}

#[test]
fn large_hex_literals_import_meta_dom_matrix_and_string_apply_work() {
    let value = run(
        "var big = 0x17e43c8800759c0000000000000000000000000000000000; \
         var s = String.fromCharCode.apply(null, [65, 66]); \
         var obj = { a: 1 }; \
         class M extends DOMMatrix {} \
         var m = new M(); \
         [typeof big, s, obj.propertyIsEnumerable('a'), typeof import.meta.url, m instanceof DOMMatrixReadOnly].join();",
    );
    assert_eq!(value, text("number,AB,true,string,true"));
}

#[test]
fn es_modules_static_reexport_and_dynamic_import_work() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.set_location_href("https://example.com/app/index.html");
    ctx.set_fetch_resolver(Some(std::sync::Arc::new(|_origin, req| {
        let body = match req.url.as_str() {
            "https://example.com/chunks/c.js" => {
                "function Ut() { return 'css'; } function Hn() { return 'start'; } export { Ut as a, Hn as i };"
            }
            "https://example.com/chunks/b.js" => {
                "export { a as load_css, i as start } from './c.js';"
            }
            "https://example.com/entry/start.js" => {
                "var n; \
                 export function init() { n ??= Promise.resolve().then(() => import('../chunks/b.js')); } \
                 export async function start() { return (await n).start(); } \
                 export async function load_css() { return (await n).load_css(); }"
            }
            other => panic!("unexpected module fetch: {other}"),
        };
        Ok(crate::ScriptFetchResponse {
            status: 200,
            headers: Vec::new(),
            body: body.to_string(),
                    binary_body: None,
                })
    })));
    ctx.eval_script(
        &mut doc,
        "var out = ''; \
         import('/entry/start.js').then(async (kit) => { \
             kit.init(); \
             out = (await kit.load_css()) + ',' + (await kit.start()); \
         });",
    )
    .expect("dynamic import script should succeed");
    let out = ctx.eval_script(&mut doc, "out").unwrap();
    assert_eq!(out, text("css,start"));
}

#[test]
fn es_modules_vite_preload_pattern_works() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.set_location_href("https://example.com/");
    ctx.set_fetch_resolver(Some(std::sync::Arc::new(|_origin, req| {
        let body = match req.url.as_str() {
            "https://example.com/_app/immutable/chunks/CG_yBk-x.js" => {
                "function Ut() { return 'css'; } function Hn() { return 'start'; } export { Ut as a, Hn as i };"
            }
            "https://example.com/_app/immutable/chunks/CbW4GZis.js" => {
                "export { a as load_css, i as start } from './CG_yBk-x.js';"
            }
            "https://example.com/_app/immutable/chunks/DUTjbZNf.js" => {
                "var e=function(e,t){return new URL(e,t).href},t={},n={},r=function(e){return e.pathname.endsWith('.css')},\
                 i=function(e,t,n){if(t in e)return e[t];let r=n();if(!r){e[t]=void 0;return}let i=r.then(()=>{e[t]=void 0},n=>{throw delete e[t],n});return e[t]=i,i},\
                 a=function(a,o,s){let c=Promise.resolve();if(o&&o.length>0){let a;function d(e){return Promise.all(e.map(e=>Promise.resolve(e).then(e=>({status:'fulfilled',value:e}),e=>({status:'rejected',reason:e}))))}function f(e){return new URL(e,import.meta.url)}c=d(o.map(o=>{o=e(o,s);let c=f(o),l=r(c);return i(t,c.href,()=>{return undefined})}).filter(e=>e!==void 0))}function l(e){throw e}return c.then(e=>{for(let t of e||[])t.status==='rejected'&&l(t.reason);return a().catch(l)})};export{a as t};"
            }
            "https://example.com/_app/immutable/entry/start.js" => {
                "import { t } from '../chunks/DUTjbZNf.js'; \
                 var n; \
                 function r() { n ??= t(() => import(`../chunks/CbW4GZis.js`), ['../chunks/CbW4GZis.js'], import.meta.url); } \
                 async function i(...e) { return (await n).start(...e); } \
                 async function a(...e) { return (await n).load_css(...e); } \
                 export { r as init, a as load_css, i as start };"
            }
            other => panic!("unexpected module fetch: {other}"),
        };
        Ok(crate::ScriptFetchResponse {
            status: 200,
            headers: Vec::new(),
            body: body.to_string(),
                    binary_body: None,
                })
    })));
    ctx.eval_script(
        &mut doc,
        "var out = ''; \
         import('/_app/immutable/entry/start.js').then(async (kit) => { \
             kit.init(); \
             try { out = (await kit.load_css()) + ',' + (await kit.start()); } \
             catch (err) { out = 'ERR:' + JSON.stringify(err) + ':' + (err && err.message); } \
         });",
    )
    .expect("vite preload import should succeed");
    let out = ctx.eval_script(&mut doc, "out").unwrap();
    assert_eq!(out, text("css,start"));
}

#[test]
fn webpack_getter_exports_are_callable_and_hidden_keys_stay_hidden() {
    // webpack's `__webpack_require__.d` exports functions through getters, and `.r` adds a
    // non-enumerable `__esModule` and a `Symbol.toStringTag`.
    let value = run(r#"
var i = {};
i.o = (e, t) => Object.prototype.hasOwnProperty.call(e, t);
i.d = (e, t) => { for (var n in t) i.o(t, n) && !i.o(e, n) && Object.defineProperty(e, n, { enumerable: !0, get: t[n] }) };
i.r = e => { Object.defineProperty(e, Symbol.toStringTag, { value: "Module" }); Object.defineProperty(e, "__esModule", { value: !0 }) };
function d() { return true } function f() {}
var r = {}; i.r(r); i.d(r, { apply: () => f, isSupported: () => d });
var Q = { a: r, b: r };
var keys = [];
for (var k in r) keys.push(k);
[Object.keys(r).join('/'), keys.join('/'), Object.getOwnPropertyNames(r).join('/'),
 Object.values(Q).every(e => e.isSupported()), typeof Object.values(r)[1],
 JSON.stringify(Object.entries({ get x() { return 1 } })), r.__esModule].join();
"#);
    assert_eq!(
        value,
        text("apply/isSupported,apply/isSupported,__esModule/apply/isSupported,true,function,[[\"x\",1]],true")
    );
}

#[test]
fn redefining_a_property_keeps_its_enumerability_unless_told_otherwise() {
    let value = run(
        "var o = { a: 1 }; Object.defineProperty(o, 'a', { value: 2 }); \
         Object.defineProperty(o, 'b', { value: 3, writable: true }); \
         var before = Object.keys(o).join('/'); \
         Object.defineProperty(o, 'b', { enumerable: true }); delete o.a; o.a = 4; \
         [before, Object.keys(o).sort().join('/'), JSON.stringify(o)].join('|');",
    );
    assert_eq!(value, text("a|a/b|{\"b\":3,\"a\":4}"));
}

#[test]
fn template_substitutions_lex_regexes_comments_and_nested_templates() {
    let value = run("var q = \"it's\"; \
         var a = `${q.replace(/'/g, '')}|${`in${'}'}ner`}|${ { k: 1 }.k /* } ' */}`; \
         var caf\u{e9} = 2; var s = 'x'\u{a0}+\u{feff}'y'; \
         [a, caf\u{e9}, s].join();");
    assert_eq!(value, text("its|in}ner|1,2,xy"));
}

#[test]
fn numbers_convert_like_ecmascript() {
    let value = run(
        "[parseInt('12px'), parseInt('0x1F'), parseInt('ff', 16), parseInt('101', 2), \
          parseFloat('3.5em'), Number('0x10'), isNaN(Number('1_0')), String(1e21), \
          (1e-7).toString(), (25).toPrecision(1), (2.5).toFixed(0), (1.005).toFixed(2), \
          (123456).toExponential(2), Number.parseInt('08')].join('|');",
    );
    assert_eq!(
        value,
        text("12|31|255|5|3.5|16|true|1e+21|1e-7|3e+1|3|1.00|1.23e+5|8")
    );
}

#[test]
fn native_methods_are_readable_as_functions() {
    let value = run("var p = Promise.resolve(1); \
         [typeof p.then, typeof Promise.prototype.then.bind, typeof Promise.all, \
          typeof Number.prototype.toFixed, typeof (5).toFixed, typeof Map.prototype.get, \
          typeof Set.prototype.add, typeof [].at, typeof [].findLast, typeof performance.now, \
          performance.now() < 1e9, [1, 2, 3].findLast(function (x) { return x < 3; }), \
          [1, 2, 3].reduceRight(function (a, b) { return a + b; }), [1, 2, 3].with(1, 9).join(''), \
          [1, 2, 3, 4].toSpliced(1, 2, 'x').join('')].join();");
    assert_eq!(
        value,
        text("function,function,function,function,function,function,function,function,function,function,true,2,6,193,1x4")
    );
}

#[test]
fn window_offers_common_browser_globals() {
    let value = run("var clone = structuredClone({ a: [1, { b: 2 }] }); \
         var threw = false; try { structuredClone(function () {}); } catch (e) { threw = true; } \
         [typeof window.matchMedia, matchMedia('(min-width: 1px)').matches, \
          matchMedia('(max-width: 1px)').matches, matchMedia('(hover: hover)').matches, \
          typeof requestIdleCallback, typeof cancelIdleCallback, clone.a[1].b, threw, \
          navigator.sendBeacon('/x', 'data'), window.frames === window, window.opener, \
          window.open('/x'), typeof reportError, navigator.maxTouchPoints].join();");
    assert_eq!(
        value,
        text("function,true,false,true,function,function,2,true,true,true,,,function,0")
    );
}

#[test]
fn own_and_prototype_methods_of_arrays_override_native_ones() {
    // webpack: `chunks.push = callback.bind(null, chunks.push.bind(chunks))`.
    let value = run("var seen = []; var chunks = []; \
         chunks.push = function (orig, chunk) { seen.push(chunk); return orig(chunk); } \
           .bind(null, chunks.push.bind(chunks)); \
         chunks.push('a'); var alias = chunks; alias.push('b'); \
         Array.prototype.last = function () { return this[this.length - 1]; }; \
         [seen.join(''), chunks.length, chunks.last(), [1, 2].push(3)].join();");
    assert_eq!(value, text("ab,2,b,3"));
}

#[test]
fn object_function_constructor_and_indirect_eval() {
    let value = run("var f = function () { return 7; }; \
         var add = Function('a', 'b', 'return a + b'); \
         var local = 'no'; var g = 'yes'; \
         function probe() { var g = 'shadow'; return Function('return typeof local + g')(); } \
         Function('r', 'regenRt = r')(5); \
         var bad; try { Function('return )'); } catch (e) { bad = e.name; } \
         [Object(f)(), Object(f) === f, add(2, 3), probe(), regenRt, eval('1 + 2'), \
          eval(42), bad].join();");
    assert_eq!(value, text("7,true,5,stringyes,5,3,42,SyntaxError"));
}

#[test]
fn listeners_may_be_objects_and_are_removed_once_or_on_request() {
    let value = run("var d = document.createElement('div'), seen = []; \
        var handler = { name: 'obj', handleEvent: function (e) { seen.push(this.name + ':' + e.type); } }; \
        function f() { seen.push('f'); } \
        d.addEventListener('a', handler); d.addEventListener('a', handler); \
        d.addEventListener('a', null); d.addEventListener('a', f); d.addEventListener('a', f); \
        d.addEventListener('a', function () { seen.push('once'); }, { once: true }); \
        d.dispatchEvent(new Event('a')); d.dispatchEvent(new Event('a')); \
        d.removeEventListener('a', f); d.removeEventListener('a', handler); \
        d.dispatchEvent(new Event('a')); seen.join();");
    assert_eq!(value, text("obj:a,f,once,obj:a,f"));
}

#[test]
fn object_prototype_methods_can_be_read_as_values() {
    // core-js reads `{}.propertyIsEnumerable` and calls it later with `.call`.
    let value = run("var e = {}.propertyIsEnumerable, p = Object.prototype; \
        function A() {} var a = new A(); \
        [typeof e, e.call({ 1: 2 }, 1), e.call([1], 'length'), e.call([1], 0), \
         typeof p.isPrototypeOf, A.prototype.isPrototypeOf(a), A.prototype.isPrototypeOf({}), \
         p.isPrototypeOf.call(A.prototype, 5), \
         typeof {}.valueOf, ({ k: 1 }).valueOf().k, typeof [].toLocaleString, \
         ({}).toLocaleString()].join();");
    assert_eq!(
        value,
        text("function,true,false,true,function,true,false,false,function,1,function,[object Object]")
    );
}

#[test]
fn object_create_links_to_data_prototypes() {
    // The selector-set pattern: an instance's `indexes` inherits from a shared array.
    let value = run(
        "function S() { this.indexes = Object.create(this.indexes); } \
        S.prototype.indexes = []; S.prototype.indexes.push({ name: 'ID' }, { name: 'TAG' }); \
        S.prototype.indexes.default = { name: 'ANY' }; \
        var s = new S(), all = s.indexes.slice(0).concat(s.indexes.default); \
        var base = { greet: function () { return 'hi ' + this.n; } }, child = Object.create(base); \
        child.n = 'c'; base.later = 7; \
        var grand = Object.create(child), other = {}; \
        [all.map(function (i) { return i.name; }).join('+'), s.indexes.length, \
         child.greet(), child.later, grand.greet(), base.isPrototypeOf(grand), \
         child.isPrototypeOf(grand), grand.isPrototypeOf(child), other.isPrototypeOf(grand), \
         Object.getPrototypeOf(child) === base, child.hasOwnProperty('n'), \
         Object.setPrototypeOf(other, child) === other, other.later, \
         Object.keys(grand).length, 'greet' in grand, 'nope' in grand, 0 in s.indexes, \
         s.indexes[1].name, JSON.stringify(child), \
         (function () { var k = []; for (var p in grand) k.push(p); return k.join('/'); })()].join();",
    );
    assert_eq!(
        value,
        text("ID+TAG+ANY,2,hi c,7,hi c,true,true,false,false,true,true,true,7,0,true,false,true,TAG,{\"n\":\"c\"},n/greet/later")
    );
}

#[test]
fn for_in_and_of_var_and_bare_targets_outlive_the_loop() {
    // GTM's plain-object test: `for (var b in a); return b === void 0 || own(a, b)`.
    let value = run("var p = { q: 1 }, o = Object.create(p); o.self = 1; \
        var k = []; for (var x in o) k.push(x); \
        function last(a) { for (var b in a); return b; } \
        var y = 'before'; for (y of [1, 2, 3]) {} \
        var z = 'outer'; for (let z of [9]) {} \
        var fns = []; for (let w of [1, 2]) fns.push(function () { return w; }); \
        var n = 0; for (var v in { a: 1, b: 2 }) { if (v === 'a') continue; n++; } \
        [k.join(), last(o), last({}), y, z, fns[0]() + fns[1](), n, v].join('|');");
    assert_eq!(value, text("self,q|q||3|outer|3|1|b"));
}

#[test]
fn identifiers_may_continue_with_combining_marks() {
    // Devanagari nukta (U+093C) and a Latin combining acute (U+0301) inside identifiers.
    let value = run("var क़ = 1, cafe\u{0301} = 2, a\u{203F}b = 3; क़ + cafe\u{0301} + a\u{203F}b;");
    assert_eq!(value, ScriptValue::Number(6.0));
}

#[test]
fn undefined_may_name_a_parameter_or_variable() {
    let value = run("var r = (function (w, d, undefined) { var x; return typeof undefined + (x === undefined); })(1, 2); \
        function f() { var undefined; return undefined; } r + typeof f();");
    assert_eq!(value, text("undefinedtrueundefined"));
}

#[test]
fn prototype_accessors_may_return_the_method_called() {
    // Zod 4 installs methods as getters on the class prototype that bind and cache them.
    let value = run("function S(n) { this.n = n; } \
        function install(proto, methods) { for (var k in methods) (function (k, fn) { \
            Object.defineProperty(proto, k, { configurable: true, get: function () { \
                var b = fn.bind(this); Object.defineProperty(this, k, { value: b, writable: true }); return b; } }); \
        })(k, methods[k]); } \
        install(S.prototype, { optional: function () { return 'opt:' + this.n; } }); \
        class C { constructor(n) { this.n = n; } } \
        install(C.prototype, { optional: function () { return 'c:' + this.n; } }); \
        var s = new S(1), c = new C(2); [s.optional(), s.optional(), c.optional(), c.optional()].join();");
    assert_eq!(value, text("opt:1,opt:1,c:2,c:2"));
}

#[test]
fn promise_with_resolvers_and_try_settle_their_promises() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.eval_script(
        &mut doc,
        "var seen = [], d = Promise.withResolvers(), e = Promise.withResolvers(); \
         d.promise.then(function (v) { seen.push('d:' + v); }); \
         e.promise.catch(function (v) { seen.push('e:' + v); }); \
         d.resolve(1); e.reject(2); \
         Promise.try(function (a, b) { return a + b; }, 3, 4).then(function (v) { seen.push('t:' + v); }); \
         Promise.try(function () { throw 5; }).catch(function (v) { seen.push('c:' + v); }); \
         seen.push(typeof Promise.withResolvers, typeof Promise.try);",
    )
    .unwrap();
    ctx.drain_microtasks(&mut doc).unwrap();
    let value = ctx.eval_script(&mut doc, "seen.join();").unwrap();
    assert_eq!(value, text("function,function,d:1,e:2,t:7,c:5"));
}

#[test]
fn navigator_service_worker_reports_no_worker() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.eval_script(
        &mut doc,
        "var sw = navigator.serviceWorker, seen = [sw.controller, 'serviceWorker' in navigator]; \
         sw.ready.then(function () { seen.push('ready'); }); \
         sw.register('/sw.js').catch(function (e) { seen.push(e.name); }); \
         sw.getRegistrations().then(function (r) { seen.push('regs:' + r.length); }); \
         sw.addEventListener('controllerchange', function () {});",
    )
    .unwrap();
    ctx.drain_microtasks(&mut doc).unwrap();
    let value = ctx.eval_script(&mut doc, "seen.join();").unwrap();
    assert_eq!(value, text(",true,NotSupportedError,regs:0"));
}

#[test]
fn proxy_of_a_function_is_callable_through_its_traps() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    let value = ctx
        .eval_script(
        &mut doc,
        "function add(a, b) { return a + b; } \
         var extra = { after: 'hook' }; \
         var handler = { get: function (t, k) { return extra[k] || Reflect.get.apply(Reflect, arguments); } }; \
         var p = new Proxy(add, handler); \
         var plain = p(1, 2); \
         handler.apply = function (t, self, args) { return 'trap:' + t.apply(self, args) + ':' + args.length; }; \
         var trapped = p(3, 4); \
         function Point(x) { this.x = x; } \
         var P = new Proxy(Point, {}); \
         [typeof p, plain, trapped, p.after, p.name, new P(5).x, p.call(null, 1, 1)].join();",
        )
        .unwrap();
    assert_eq!(value, text("function,3,trap:7:2,hook,add,5,trap:2:2"));
}

#[test]
fn proxy_construct_trap_runs_for_new() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    let value = ctx
        .eval_script(
        &mut doc,
        "function Base() {} \
         var P = new Proxy(Base, { construct: function (t, args, nt) { return { made: args[0], same: nt === P }; } }); \
         var o = new P(9); [o.made, o.same].join();",
        )
        .unwrap();
    assert_eq!(value, text("9,true"));
}

#[test]
fn functions_and_primitives_report_their_constructor() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    let value = ctx
        .eval_script(
            &mut doc,
            "function f() {} \
             var isFn = function (v) { return !!v && v.constructor.toString().indexOf('function') >= 0; }; \
             [f.constructor === Function, (() => 1).constructor === Function, isFn(f), \
              'a'.constructor === String, (1).constructor === Number, [].constructor === Array, \
              [1].constructor.toString().indexOf('function') === 0].join();",
        )
        .unwrap();
    assert_eq!(value, text("true,true,true,true,true,true,true"));
}

#[test]
fn methods_added_to_string_and_number_prototypes_apply_to_primitives() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    let value = ctx
        .eval_script(
            &mut doc,
            "String.prototype.supplant = function (o) { \
               return this.replace(/{([^{}]*)}/g, function (a, b) { return o[b]; }); }; \
             Number.prototype.double = function () { return this * 2; }; \
             var s = 'x'; \
             ['a{v}b'.supplant({ v: 1 }), typeof s.supplant, (21).double(), 'ab'.toUpperCase()].join();",
        )
        .unwrap();
    assert_eq!(value, text("a1b,function,42,AB"));
}

#[test]
fn call_reads_the_callee_before_its_arguments_and_respects_shadowed_globals() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    let value = ctx
        .eval_script(
            &mut doc,
            "var once = (e, t) => () => (e && (t = e(e = 0)), t); \
             var init = once(function (z) { return 'ran:' + z; }); \
             function parseInt(v) { return 'own:' + v; } \
             var scroll = function () { return 'page scroll'; }; \
             [init(), init(), parseInt('7'), scroll()].join();",
        )
        .unwrap();
    assert_eq!(value, text("ran:0,ran:0,own:7,page scroll"));
}

#[test]
fn dates_parse_build_format_and_update() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    let value = ctx
        .eval_script(
            &mut doc,
            "var now = Date.now, d = new Date('2024-02-29T12:30:00Z'), out = []; \
             out.push(typeof now(), typeof Date.parse, Date.UTC(2024, 1, 29, 12, 30) === d.getTime()); \
             out.push(d.toISOString(), JSON.stringify({ d: d }), String(d).slice(0, 15)); \
             out.push(new Date(2024, 0, 31).getDate(), Date.parse('Thu, 29 Feb 2024 12:30:00 GMT') === +d); \
             d.setMonth(0); d.setUTCHours(1, 2); out.push(d.toISOString()); \
             var bad = new Date('nope'); out.push(isNaN(bad.getTime()), String(bad), bad.toJSON()); \
             try { bad.toISOString(); } catch (e) { out.push(e.name); } \
             out.join('|');",
        )
        .unwrap();
    assert_eq!(
        value,
        text(
            "number|function|true|2024-02-29T12:30:00.000Z|{\"d\":\"2024-02-29T12:30:00.000Z\"}|\
             Thu Feb 29 2024|31|true|2024-01-29T01:02:00.000Z|true|Invalid Date||RangeError"
        )
    );
}

#[test]
fn symbol_and_date_statics_are_function_values() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    let value = ctx
        .eval_script(
            &mut doc,
            "var f = Symbol.for, u = Date.UTC; [typeof f, f('k') === Symbol.for('k'), u(1970, 0, 2)].join();",
        )
        .unwrap();
    assert_eq!(value, text("function,true,86400000"));
}

#[test]
fn console_methods_can_be_read_and_called_as_values() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    let value = ctx
        .eval_script(
            &mut doc,
            "var log = console.log, warn = console.warn.bind(console); \
             log('a', 1); warn('b'); \
             [typeof log, typeof console.groupCollapsed, typeof console.nope].join();",
        )
        .unwrap();
    assert_eq!(value, text("function,function,undefined"));
}

#[test]
fn cssom_insert_rule_reaches_the_document_sheets() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    let value = ctx
        .eval_script(
            &mut doc,
            "var html = document.createElement('html'); document.appendChild(html); \
             var style = document.createElement('style'), out = [style.sheet]; \
             html.appendChild(style); \
             var sheet = style.sheet; \
             out.push(document.styleSheets.length, document.styleSheets[0].ownerNode === style); \
             out.push(sheet.insertRule('.b { color: red }', sheet.cssRules.length)); \
             out.push(sheet.insertRule('@media (min-width: 1px) { .a { color: blue } }', 0)); \
             out.push(sheet.cssRules.length, sheet.cssRules[0].type, sheet.cssRules[1].selectorText); \
             try { sheet.insertRule('.c { color: red } .d {}'); } catch (e) { out.push(e.name); } \
             try { sheet.insertRule('.c {}', 9); } catch (e) { out.push(e.name); } \
             sheet.deleteRule(0); out.push(sheet.cssRules.length, sheet.cssRules[0].cssText); \
             out.join('|');",
        )
        .unwrap();
    assert_eq!(
        value,
        text("|1|true|0|0|2|4|.b|SyntaxError|IndexSizeError|1|.b { color: red }")
    );
    assert_eq!(
        doc.collect_stylesheet_sources(),
        vec![lumen_dom::StylesheetSource::Inline(
            ".b { color: red }".to_string()
        )]
    );
}

#[test]
fn function_to_string_names_builtins_and_marks_only_them_native() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    let value = ctx
        .eval_script(
            &mut doc,
            "function own(a, b) {} \
             [Array.toString(), String.toString(), own.toString(), \
              /native code/.test(own), /native code/.test(Math.max)].join('|');",
        )
        .unwrap();
    assert_eq!(
        value,
        text(
            "function Array() { [native code] }|function String() { [native code] }|\
             function own(a, b) {}|false|true"
        )
    );
}

#[test]
fn intl_segmenter_relative_time_and_list_format_work_in_english() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    let value = ctx
        .eval_script(
            &mut doc,
            "var words = []; \
             for (var s of new Intl.Segmenter('en', { granularity: 'word' }).segment('Hi, you')) { \
               if (s.isWordLike) words.push(s.segment + '@' + s.index); } \
             var chars = [...new Intl.Segmenter().segment('ab')].map(function (s) { return s.segment; }); \
             var rtf = new Intl.RelativeTimeFormat('en', { numeric: 'auto' }); \
             [words.join(' '), chars.join('+'), rtf.format(-1, 'day'), rtf.format(-5, 'minutes'), \
              new Intl.ListFormat('en', { type: 'disjunction' }).format(['x', 'y', 'z']), \
              new Intl.Segmenter('en', { granularity: 'sentence' }).resolvedOptions().granularity].join('|');",
        )
        .unwrap();
    assert_eq!(
        value,
        text("Hi@0 you@4|a+b|yesterday|5 minutes ago|x, y, or z|sentence")
    );
}

#[test]
fn proxies_of_primitives_throw_a_type_error_scripts_can_catch() {
    // Validation libraries try a proxy for every value and keep primitives as they are.
    let logs = lumen_error::ScopedThreadLogDir::new_temp("proxy_primitives");
    let limits = ResourceLimits::strict_for_tests();
    let mut ctx = ScriptContext::new(limits);
    let mut doc = Document::new(limits);
    let value = ctx
        .eval_script(
            &mut doc,
            "var wrap = function (v) { try { return new Proxy(v, {}); } \
               catch (e) { return e.name === 'TypeError' ? v : 'other'; } }; \
             var el = document.createElement('p'); \
             [wrap('s'), wrap(3), wrap(undefined), wrap(el) !== el, wrap(el).tagName].join();",
        )
        .unwrap();
    assert_eq!(value, text("s,3,,true,P"));
    let low = std::fs::read_to_string(logs.path().join("low.jsonl")).unwrap();
    assert_eq!(low.matches("SCRIPT_TYPE_IN_TRY").count(), 3);
    let medium = std::fs::read_to_string(logs.path().join("medium.jsonl")).unwrap_or_default();
    assert!(!medium.contains("Cannot create proxy"), "{medium}");
}

/// React builds component stacks by calling components without props inside `try`/`catch`
/// on purpose; the `TypeError`s they throw are the page's, not failures of the engine.
#[test]
fn caught_type_errors_of_the_language_are_low_severity() {
    let logs = lumen_error::ScopedThreadLogDir::new_temp("caught_type_errors");
    let limits = ResourceLimits::strict_for_tests();
    let mut ctx = ScriptContext::new(limits);
    let mut doc = Document::new(limits);
    let caught = ctx
        .eval_script(
            &mut doc,
            r#"
        var kinds = [];
        function Component(props) { return props.context; }
        function Destructure({ match }) { return match; }
        try { Component(); } catch (e) { kinds.push(e.name); }
        try { Destructure(); } catch (e) { kinds.push(e.name); }
        try { var nothing; nothing(); } catch (e) { kinds.push(e.name); }
        try { var empty = null; empty.x = 1; } catch (e) { kinds.push(e.name); }
        kinds.join();
    "#,
        )
        .unwrap();
    assert_eq!(caught, text("TypeError,TypeError,TypeError,TypeError"));
    let low = std::fs::read_to_string(logs.path().join("low.jsonl")).unwrap();
    assert_eq!(low.matches("SCRIPT_TYPE_IN_TRY").count(), 4, "{low}");
    assert!(low.contains("reading 'context' of props"));
    let medium = std::fs::read_to_string(logs.path().join("medium.jsonl")).unwrap_or_default();
    assert!(!medium.contains("SCRIPT_TYPE_ERROR"), "{medium}");

    // Uncaught, they stay medium-severity errors.
    let err = ctx.eval_script(&mut doc, "Component();").unwrap_err();
    assert_eq!(err.code, "SCRIPT_TYPE_ERROR");
    let medium = std::fs::read_to_string(logs.path().join("medium.jsonl")).unwrap();
    assert!(medium.contains("SCRIPT_TYPE_ERROR"));
}

#[test]
fn tree_walkers_and_iterators_call_their_filter() {
    let limits = ResourceLimits::browsing();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    let value = ctx.eval_script(&mut doc, "var root = document.createElement('div'); \
        root.innerHTML = '<p><b>1</b></p><skip><i>2</i></skip><reject><u>3</u></reject><span>4</span>'; \
        var filter = function (node) { \
          if (node.nodeName === 'SKIP') return NodeFilter.FILTER_SKIP; \
          if (node.nodeName === 'REJECT') return NodeFilter.FILTER_REJECT; \
          return NodeFilter.FILTER_ACCEPT; }; \
        var names = function (step) { var out = [], n; while ((n = step())) out.push(n.nodeName); return out.join('>'); }; \
        var w = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT, filter); \
        var forward = names(function () { return w.nextNode(); }); \
        var backward = names(function () { return w.previousNode(); }); \
        w.currentNode = root; var kids = []; \
        for (var c = w.firstChild(); c; c = w.nextSibling()) kids.push(c.nodeName); \
        var it = document.createNodeIterator(root, NodeFilter.SHOW_ELEMENT, { acceptNode: filter }); \
        var iterated = names(function () { return it.nextNode(); }); \
        var back = names(function () { return it.previousNode(); }); \
        var texts = document.createTreeWalker(root, NodeFilter.SHOW_TEXT, function (t) { \
          return t.data === '2' ? NodeFilter.FILTER_SKIP : NodeFilter.FILTER_ACCEPT; }); \
        var data = []; while (texts.nextNode()) data.push(texts.currentNode.data); \
        var reentered; var again = document.createTreeWalker(root, NodeFilter.SHOW_ALL, function (n) { \
          try { again.nextNode(); } catch (e) { reentered = e.name; } return NodeFilter.FILTER_ACCEPT; }); \
        again.nextNode(); \
        [forward, backward, kids.join('>'), iterated, back, data.join(''), reentered, \
         w instanceof TreeWalker, it instanceof NodeIterator, w.whatToShow].join('|');").unwrap();
    assert_eq!(
        value,
        text("P>B>I>SPAN|I>B>P>DIV|P>I>SPAN|DIV>P>B>I>U>SPAN|SPAN>U>I>B>P>DIV|134|InvalidStateError|true|true|1")
    );
}

/// jQuery 1.8 collects matches with `Array.prototype.push.apply(jqueryObject, nodes)`; the
/// methods are generic, so their changes must reach the object they are called on.
#[test]
fn array_methods_change_the_array_like_objects_they_are_called_on() {
    let value = run("function F() {} F.prototype = { length: 0, push: [].push, splice: [].splice }; \
        var r = []; \
        var f = new F(); f.push('a', 'b'); r.push(f.length + f[0] + f[1]); \
        var g = new F(); [].push.apply(g, ['x', 'y', 'z']); g.splice(1, 1); \
        r.push(g.length + g[0] + g[1] + (2 in g)); \
        var o = { length: 0 }; Array.prototype.push.call(o, 1); Array.prototype.unshift.call(o, 0); \
        r.push(o.length + ':' + o[0] + o[1]); \
        var p = { 0: 'a', 1: 'b', length: 2 }; var last = Array.prototype.pop.call(p); \
        r.push(last + p.length + (1 in p)); \
        var q = { 0: 3, 1: 1, 2: 2, length: 3 }; Array.prototype.sort.call(q); Array.prototype.reverse.call(q); \
        r.push(q[0] + '' + q[1] + q[2]); \
        r.join(',');");
    assert_eq!(value, text("2ab,2xzfalse,2:01,b1false,321"));
}

/// Feature tests that browsers also fail inside `try` (parsing a string to see whether it is
/// JSON, `new Iterator()`, Internet Explorer's `addBehavior`) are the page's own diagnostics.
#[test]
fn caught_feature_tests_are_low_severity() {
    let logs = lumen_error::ScopedThreadLogDir::new_temp("caught_feature_tests");
    let limits = ResourceLimits::strict_for_tests();
    let mut ctx = ScriptContext::new(limits);
    let mut doc = Document::new(limits);
    let caught = ctx
        .eval_script(
            &mut doc,
            r#"
        var kinds = [];
        try { JSON.parse("key: value"); } catch (e) { kinds.push(e.name); }
        try { new Iterator({}); } catch (e) { kinds.push(e.name); }
        try { document.createElement("b").addBehavior("default homePage"); }
        catch (e) { kinds.push(e.name); }
        kinds.join();
    "#,
        )
        .unwrap();
    assert_eq!(caught, text("SyntaxError,TypeError,TypeError"));
    let low = std::fs::read_to_string(logs.path().join("low.jsonl")).unwrap();
    assert_eq!(low.matches("JSON_SYNTAX_IN_TRY").count(), 1, "{low}");
    assert_eq!(low.matches("SCRIPT_TYPE_IN_TRY").count(), 2, "{low}");
    let medium = std::fs::read_to_string(logs.path().join("medium.jsonl")).unwrap_or_default();
    assert!(!medium.contains("JSON_SYNTAX_ERROR"), "{medium}");
    assert!(!medium.contains("SCRIPT_TYPE_ERROR"), "{medium}");

    // Uncaught, a JSON syntax error stays a medium-severity error.
    let err = ctx.eval_script(&mut doc, "JSON.parse('{');").unwrap_err();
    assert_eq!(err.code, "JSON_SYNTAX_ERROR");
    let medium = std::fs::read_to_string(logs.path().join("medium.jsonl")).unwrap();
    assert!(medium.contains("JSON_SYNTAX_ERROR"));
}

#[test]
fn array_methods_take_any_receiver_but_undefined_and_null() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("array_method_receivers");
    let limits = ResourceLimits::strict_for_tests();
    let mut ctx = ScriptContext::new(limits);
    let mut doc = Document::new(limits);
    let value = ctx
        .eval_script(
            &mut doc,
            r#"
        var slice = Array.prototype.slice;
        var out = [
            slice.call(document.createElement("p")).length,
            slice.call(5).length,
            slice.call(true).length,
            slice.call(function (a, b) {}).length,
            slice.call("ab").join("-"),
        ];
        try { slice.call(null); out.push("no error"); } catch (e) { out.push(e.name); }
        try { slice.call(undefined); out.push("no error"); } catch (e) { out.push(e.name); }
        out.join();
    "#,
        )
        .unwrap();
    // A function's `length` is its parameter count, so it has that many (missing) items.
    assert_eq!(value, text("0,0,0,2,a-b,TypeError,TypeError"));
}

/// Template compilers build the source with objects whose own `toString` gives the code.
#[test]
fn the_function_constructor_converts_its_arguments_to_strings() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("function_constructor_tostring");
    let limits = ResourceLimits::strict_for_tests();
    let mut ctx = ScriptContext::new(limits);
    let mut doc = Document::new(limits);
    let value = ctx
        .eval_script(
            &mut doc,
            r#"
        function Code(text) { this.text = text; }
        Code.prototype.toString = function () { return this.text; };
        var order = [];
        var param = { toString: function () { order.push("param"); return "a"; } };
        var body = { toString: function () { order.push("body"); return "return a * 2;"; } };
        var double = Function.apply(null, [param, body]);
        var add = new Function("x", "y", new Code("return x + y;"));
        [double(21), add(1, 2), order.join("<")].join();
    "#,
        )
        .unwrap();
    assert_eq!(value, text("42,3,param<body"));
}

#[test]
fn media_interfaces_say_no_type_is_supported() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("media_type_support");
    let limits = ResourceLimits::strict_for_tests();
    let mut ctx = ScriptContext::new(limits);
    let mut doc = Document::new(limits);
    let value = ctx
        .eval_script(
            &mut doc,
            r#"
        var recorded = ["audio/ogg", "audio/webm"].filter(MediaRecorder.isTypeSupported)[0]
            || "audio/wav";
        [recorded, MediaSource.isTypeSupported('video/mp4; codecs="avc1.42E01E"')].join();
    "#,
        )
        .unwrap();
    assert_eq!(value, text("audio/wav,false"));
}

/// React empties an element's attributes with `for (a = el.attributes; a.length;)
/// el.removeAttributeNode(a[0])`, which never ends on a snapshot.
#[test]
fn child_and_attribute_lists_are_live() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("live_dom_lists");
    let limits = ResourceLimits::strict_for_tests();
    let mut ctx = ScriptContext::new(limits);
    let mut doc = Document::new(limits);
    let value = ctx
        .eval_script(
            &mut doc,
            r#"
        var el = document.createElement("div");
        el.setAttribute("a", "1"); el.setAttribute("b", "2"); el.setAttribute("c", "3");
        var removed = 0;
        for (var attrs = el.attributes; attrs.length && removed < 10; removed++)
            el.removeAttributeNode(attrs[0]);
        var list = document.createElement("ul");
        var nodes = list.childNodes, items = list.children;
        list.appendChild(document.createElement("li"));
        list.appendChild(document.createTextNode("x"));
        list.appendChild(document.createElement("li"));
        var grown = nodes.length + "/" + items.length;
        var emptied = 0;
        while (nodes.length && emptied < 10) { list.removeChild(nodes[0]); emptied++; }
        [removed, attrs.length, grown, emptied, items.length,
         el.attributes === el.attributes, list.childNodes === nodes,
         list.children === items].join();
    "#,
        )
        .unwrap();
    assert_eq!(value, text("3,0,3/2,3,0,true,true,true"));
}

#[test]
fn addresses_a_page_tests_are_not_engine_errors() {
    let logs = lumen_error::ScopedThreadLogDir::new_temp("url_parse_quiet");
    let limits = ResourceLimits::strict_for_tests();
    let mut ctx = ScriptContext::new(limits);
    let mut doc = Document::new(limits);
    let value = ctx
        .eval_script(
            &mut doc,
            r#"
        var kinds = [URL.parse("/relative"), URL.parse("/x", "https://a.test/").href];
        try { new URL("not a url"); } catch (e) { kinds.push(e.name); }
        kinds.join();
    "#,
        )
        .unwrap();
    assert_eq!(value, text(",https://a.test/x,TypeError"));
    let low = std::fs::read_to_string(logs.path().join("low.jsonl")).unwrap();
    assert_eq!(low.matches("INVALID_URL_IN_TRY").count(), 1, "{low}");
    let medium = std::fs::read_to_string(logs.path().join("medium.jsonl")).unwrap_or_default();
    assert!(!medium.contains("INVALID_URL"), "{medium}");
}

/// Sentry wraps `Function.prototype.toString` and calls the original through
/// `Function.prototype.call.bind(original)`; the original must stay the native method.
#[test]
fn saved_native_methods_survive_their_replacement() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("saved_native_methods");
    let limits = ResourceLimits::strict_for_tests();
    let mut ctx = ScriptContext::new(limits);
    let mut doc = Document::new(limits);
    let value = ctx
        .eval_script(
            &mut doc,
            r#"
        var original = Function.prototype.toString;
        var call = Function.prototype.call.bind(original);
        Function.prototype.toString = function () { return "wrapped:" + call(this); };
        var text = (function named() { return 1; }).toString();
        var direct = original.call(function other() {});
        var hasOwn = Function.prototype.call.bind(Object.prototype.hasOwnProperty);
        Object.prototype.hasOwnProperty = function () { return "replaced"; };
        [text.indexOf("wrapped:function named") === 0, direct.indexOf("function other") === 0,
         hasOwn({ a: 1 }, "a"), ({ a: 1 }).hasOwnProperty("a")].join();
    "#,
        )
        .unwrap();
    assert_eq!(value, text("true,true,true,replaced"));
}

#[test]
fn for_in_visits_the_enumerable_members_of_the_prototype_chain() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("for_in_prototypes");
    let limits = ResourceLimits::strict_for_tests();
    let mut ctx = ScriptContext::new(limits);
    let mut doc = Document::new(limits);
    // Mousetrap copies the prototype methods of an instance onto its constructor this way.
    let value = ctx
        .eval_script(
            &mut doc,
            r#"
        function M(t) { if (!(this instanceof M)) return new M(t); this.t = t; }
        M.prototype.bind = function (k) { return "bound " + k; };
        M.prototype.unbind = function (k) { return "unbound " + k; };
        M.prototype._private = 1;
        var instance = M(1), keys = [];
        for (var key in instance) {
            keys.push(key);
            if (key.charAt(0) !== "_") {
                M[key] = (function (name) {
                    return function () { return instance[name].apply(instance, arguments); };
                })(key);
            }
        }
        class Base { method() {} }
        Base.prototype.shared = 1;
        class Sub extends Base { constructor() { super(); this.own = 1; } }
        var classKeys = [];
        for (var k in new Sub()) classKeys.push(k);
        function P() {}
        P.prototype = { a: 1 };
        var p = new P(); p.a = 2; p.b = 3;
        var shadowed = [];
        for (var s in p) shadowed.push(s);
        [keys.join(), M.unbind("x"), classKeys.join(), shadowed.join(), Object.keys(instance).join()].join(" | ");
    "#,
        )
        .unwrap();
    assert_eq!(
        value,
        text("t,bind,unbind,_private | unbound x | own,shared | a,b | t")
    );
}

#[test]
fn every_value_knows_its_constructor_and_its_name() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("constructor_names");
    let limits = ResourceLimits::strict_for_tests();
    let mut ctx = ScriptContext::new(limits);
    let mut doc = Document::new(limits);
    // CNN's player walks configuration values with `value.constructor.name`.
    let value = ctx
        .eval_script(
            &mut doc,
            r#"
        var names = ["s", 5, true, Symbol("q"), 10n, new URL("http://a/"),
                     new URLSearchParams(""), new TextEncoder()]
            .map(function (v) { return v.constructor.name; });
        names.concat([(true).constructor(0), (5).constructor("3") + 1, Symbol.length]).join();
    "#,
        )
        .unwrap();
    assert_eq!(
        value,
        text("String,Number,Boolean,Symbol,BigInt,URL,URLSearchParams,TextEncoder,false,4,0")
    );
}

#[test]
fn parent_element_is_null_below_fragments_and_shadow_roots() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("parent_element_fragments");
    let limits = ResourceLimits::strict_for_tests();
    let mut ctx = ScriptContext::new(limits);
    let mut doc = Document::new(limits);
    // The NYT video player walks `parentElement` up to read each `tagName`.
    let value = ctx
        .eval_script(
            &mut doc,
            r#"
        var host = document.createElement("div");
        var root = host.attachShadow({ mode: "open" });
        var a = document.createElement("p"); root.appendChild(a);
        var f = document.createDocumentFragment();
        var b = document.createElement("i"); f.appendChild(b);
        var t = document.createElement("template"); t.innerHTML = "<b></b>";
        var c = t.content.firstChild;
        var d = document.createElement("span"); host.appendChild(d);
        [a.parentElement, b.parentElement, c.parentElement,
         a.parentNode === root, b.parentNode === f, d.parentElement === host].map(String).join();
    "#,
        )
        .unwrap();
    assert_eq!(value, text("null,null,null,true,true,true"));
}

#[test]
fn undefined_is_a_shorthand_property_name() {
    let value = run("var options = 1; \
         var o = {error: 'e', undefined, options}; \
         [o.error, 'undefined' in o, o.undefined === undefined, o.options].join();");
    assert_eq!(value, text("e,true,true,1"));
}

#[test]
fn with_looks_names_up_on_its_object_first() {
    // The shape of compiled lodash and underscore templates.
    let value = run("var title = 'outer', count = 0; \
         function render(obj) { var __p = ''; \
           with (obj) { __p += title + ':' + items.map(function (item) { return item + suffix; }).join('|'); \
             count += 1; total = items.length; } \
           return __p; } \
         var data = {title: 'T', items: ['a', 'b'], suffix: '!', total: 0}; \
         [render(data), title, count, data.total, typeof total].join();");
    assert_eq!(value, text("T:a!|b!,outer,1,2,undefined"));
}

#[test]
fn with_calls_methods_on_its_object_and_lets_closures_keep_it() {
    let value = run(
        "var o = {n: 2, twice: function () { return this.n * 2; }}; \
         var later; with (o) { later = function () { return n + twice(); }; n = 5; } \
         o.n = 7; \
         var shadowed = (function () { var n = 'local'; with ({}) { return n; } })(); \
         var caught; try { with (null) {} } catch (e) { caught = e instanceof TypeError; } \
         [later(), o.n, typeof n, shadowed, caught].join();",
    );
    assert_eq!(value, text("21,7,undefined,local,true"));
}

#[test]
fn classes_can_extend_the_wrappers_of_primitives() {
    // The shape of object-scan's `Wildcard`, whose instances are also property keys.
    let value = run("class Word extends String { \
           constructor(value, extra) { super(value); this.extra = extra; } \
           shout() { return this.toUpperCase() + '!'; } } \
         class Longer extends Word {} \
         const w = new Word('foo', 1), o = {}; o[w] = 2; \
         [w + '', `${w}`, w.valueOf(), w.length, w[1], w.shout(), w == 'foo', w.extra, o.foo, o[w], \
          'foo' in o, [...w].join('-'), JSON.stringify([w]), typeof w, w instanceof String, \
          w instanceof Word, new Longer('bar').slice(1)].join();");
    assert_eq!(
        value,
        text("foo,foo,foo,3,o,FOO!,true,1,2,2,true,f-o-o,[\"foo\"],object,true,true,ar")
    );
    let value = run("class Count extends Number { twice() { return this * 2; } } \
         class Flag extends Boolean {} \
         const n = new Count(21); \
         [n.twice(), n + 1, n.toFixed(1), `${n}`, JSON.stringify({n}), new Flag(false).valueOf()].join();");
    assert_eq!(value, text("42,22,21.0,21,{\"n\":21},false"));
}

#[test]
fn a_string_subclass_can_convert_in_its_own_way() {
    let value = run("class Own extends String { toString() { return 'own'; } } \
         const s = new Own('x'); [`${s}`, s + '', s.toUpperCase()].join();");
    assert_eq!(value, text("own,x,OWN"));
}

#[test]
fn string_objects_give_their_characters() {
    let value = run(
        "const s = new String('añb'); let out = ''; for (const c of s) out += c + '.'; \
         [out, [...s].length, Array.from(s).join('-')].join();",
    );
    assert_eq!(value, text("a.ñ.b.,3,a-ñ-b"));
}

#[test]
fn string_conversion_of_other_objects_is_a_type_error() {
    let value = run(
        "const o = Object.create(String.prototype); let caught = []; \
         for (const f of [() => o + '', () => `${o}`, () => String.prototype.toString.call({})]) { \
           try { f(); } catch (e) { caught.push(e.name); } } \
         [caught.join('|'), String.prototype.toString.call('a')].join();",
    );
    assert_eq!(value, text("TypeError|TypeError|TypeError,a"));
}

#[test]
fn large_objects_keep_order_and_follow_every_change() {
    let value = run_long(
        "const o = {}; for (let i = 0; i < 300; i++) o['k' + i] = i; \
         let wrong = 0; for (let i = 0; i < 300; i++) if (o['k' + i] !== i) wrong++; \
         for (let i = 0; i < 300; i += 3) delete o['k' + i]; \
         for (let i = 0; i < 300; i++) if (('k' + i in o) !== (i % 3 !== 0) \
           || o.hasOwnProperty('k' + i) !== (i % 3 !== 0)) wrong++; \
         o.k0 = 'back'; o.k1 = 'new'; Object.defineProperty(o, 'k2', {get() { return 'got'; }}); \
         const keys = Object.keys(o), copy = {...o}; \
         [wrong, keys.length, keys[0], keys[1], keys[keys.length - 1], o.k0, o.k1, o.k2, o.k3, \
          copy.k299, copy.k1].join();",
    );
    assert_eq!(value, text("0,201,k1,k2,k0,back,new,got,,299,new"));
}

#[test]
fn large_maps_and_sets_compare_keys_as_the_language_does() {
    let value = run_long(
        "const m = new Map(), s = new Set(), objs = [], arr = [1]; \
         for (let i = 0; i < 200; i++) { const o = {i}; objs.push(o); m.set(o, i); m.set(i, 'n' + i); \
           m.set('' + i, 's' + i); s.add(i); } \
         m.set(NaN, 'nan'); m.set(arr, 'arr'); s.add(-0); s.add(NaN); s.add(NaN); \
         let wrong = 0; for (let i = 0; i < 200; i++) \
           if (m.get(objs[i]) !== i || m.get(i) !== 'n' + i || m.get('' + i) !== 's' + i) wrong++; \
         m.delete(objs[0]); m.delete(5); s.delete(7); \
         [wrong, m.size, m.get(-0), m.get(NaN), m.get(arr), m.has([1]), m.has({}), m.has(5), \
          m.get('5'), m.get(objs[199]), s.size, s.has(0), s.has(7), s.has(8), [...m.keys()][0], \
          [...s].slice(5, 9).join('|')].join();",
    );
    assert_eq!(
        value,
        text("0,600,n0,nan,arr,false,false,false,s5,199,200,true,false,true,0,5|6|8|9")
    );
}

#[test]
fn names_resolve_through_reused_frames_and_late_bindings() {
    let value = run("let a = 'outer'; const seen = []; \
         function read() { return a; } \
         function shadow(n) { if (n) { let a = 'inner' + n; seen.push(a, read()); } return a; } \
         for (let i = 0; i < 3; i++) shadow(i); \
         function late(p) { const f = () => ab; { const [ab] = [p]; seen.push(ab); } \
           var ab = p + 1; return f(); } \
         a = 'changed'; seen.push(shadow(0), late(1), late(2)); \
         with ({a: 'object'}) seen.push(a); seen.push(a); seen.join();");
    assert_eq!(
        value,
        text("inner1,outer,inner2,outer,1,2,changed,2,3,object,changed")
    );
}

#[test]
fn number_operators_convert_to_integers_as_the_language_does() {
    let value = run("let x = 5; x += 2.5; x *= 2; x |= 0; x <<= 33; x -= 1; \
         [x, 4294967297 | 0, -1 >>> 0, 2147483648 | 0, -2147483649 | 0, 1e21 | 0, -1.9 | 0, \
          4294967295.7 >>> 0, 9007199254740994 | 0, 1e300 ^ 1, NaN | 1, Infinity & 7, 1 << 31, \
          -8 >> 1, -8 >>> 28, 5 % -3, 1 / (-4 % 2), 1 / (0 * -1), NaN == NaN, NaN !== NaN, \
          0 === -0, 2 ** 10, 1 < NaN, 1 >= NaN].join();");
    assert_eq!(
        value,
        text(
            "29,1,4294967295,-2147483648,2147483647,-559939584,-1,4294967295,2,1,1,0,\
             -2147483648,-4,15,2,-Infinity,-Infinity,false,true,true,1024,false,false"
        )
    );
}

#[test]
fn only_template_objects_have_raw_strings() {
    // CSS-in-JS libraries tell a template literal from a list of styles by `raw`.
    let value = run("function css(...args) { const first = args[0]; \
           if (first == null || first.raw === undefined) return [].concat(first).join(';'); \
           return first.reduce((text, part, i) => text + args[i] + part); } \
         const raw = strings => strings.raw.join('|') + strings.raw.length; \
         [css(['display:flex', 'gap:4px', 'color:red']), css`margin:${1}px`, raw`a\\n${0}b`, \
          typeof [].raw, 'raw' in [], (function() { return typeof arguments.raw; })(1)].join();");
    assert_eq!(
        value,
        text("display:flex;gap:4px;color:red,margin:1px,a\\n|b2,undefined,false,undefined")
    );
}

#[test]
fn lexical_for_in_heads_shadow_parameters_in_generators_and_async_functions() {
    let value = run("function* g(o) { for (let o in { k: 1 }) yield o; for (const o of [2]) yield o; return o; } \
        var it = g('outer'), out = []; for (var s = it.next(); ; s = it.next()) { out.push(s.value); if (s.done) break; } \
        out.join();");
    assert_eq!(value, text("k,2,outer"));
}
