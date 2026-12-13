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
