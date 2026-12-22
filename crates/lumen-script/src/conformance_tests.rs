//! Tests of the details of the language that libraries check before they trust a native feature:
//! how natives describe themselves, iterators, primitive objects and wrapped natives.
use lumen_dom::Document;
use lumen_limits::ResourceLimits;

use crate::{ScriptContext, ScriptValue};

/// The value of `expression` as text; an exception becomes `throws <name>`.
fn eval(expression: &str) -> String {
    let limits = ResourceLimits::browsing();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    let source = format!(
        "var throws = function (f) {{ try {{ f(); return 'none'; }} catch (e) {{ return e.name; }} }}; \
         String({expression})"
    );
    match ctx.eval_script(&mut doc, &source) {
        Ok(ScriptValue::String(text)) => text.to_string(),
        Ok(other) => format!("{other:?}"),
        Err(err) => format!("error: {}", err.message),
    }
}

#[track_caller]
fn check(cases: &[(&str, &str)]) {
    for (expression, expected) in cases {
        assert_eq!(&eval(expression), expected, "{expression}");
    }
}

#[test]
fn natives_have_the_name_and_length_of_the_standard() {
    check(&[
        (
            "[[].push, ''.replace, Math.max, Object.keys, setTimeout, Array.from, fetch, \
              String.fromCodePoint, document.querySelector].map(f => f.name + f.length)",
            "push1,replace2,max2,keys1,setTimeout1,from1,fetch1,fromCodePoint1,querySelector1",
        ),
        (
            "[Map, Function, Date, Promise].map(C => C.length)",
            "0,1,7,1",
        ),
        (
            "''.trimLeft.name + ',' + ''.trimRight.name",
            "trimStart,trimEnd",
        ),
        (
            "('name' in Function.prototype) + '[' + Function.prototype.name + ']'",
            "true[]",
        ),
    ]);
}

#[test]
fn objects_report_their_kind() {
    check(&[
        (
            "[null, undefined, 1, 'a', /a/, new Date, () => 1, new Error, Math, JSON, window, document, \
              new Map, Promise.resolve(), (function () { return arguments; })()] \
             .map(v => Object.prototype.toString.call(v).slice(8, -1))",
            "Null,Undefined,Number,String,RegExp,Date,Function,Error,Math,JSON,Window,HTMLDocument,\
             Map,Promise,Arguments",
        ),
        (
            "[[].keys(), new Map().entries(), 'a'[Symbol.iterator](), 'a'.matchAll(/a/g), (function* () {})()] \
             .map(i => i[Symbol.toStringTag] + Array.isArray(i))",
            "Array Iteratorfalse,Map Iteratorfalse,String Iteratorfalse,RegExp String Iteratorfalse,\
             Generatorfalse",
        ),
        (
            "Object.prototype.toString.call({ [Symbol.toStringTag]: 'z' })",
            "[object z]",
        ),
        (
            "[Map, Set, Promise, ArrayBuffer, URL, Symbol].map(C => C.prototype[Symbol.toStringTag])",
            "Map,Set,Promise,ArrayBuffer,URL,Symbol",
        ),
    ]);
}

#[test]
fn primitives_can_be_put_in_objects() {
    check(&[
        (
            "(() => { var s = Object('ab'); return [typeof s, s.length, s[1], s == 'ab', s instanceof String, \
              s + 'c', JSON.stringify(s), s.toUpperCase(), Object.keys(s).join('')]; })()",
            "object,2,b,true,true,abc,\"ab\",AB,01",
        ),
        (
            "(() => { var n = new Number(5), b = new Boolean(false); return [typeof n, n == 5, n + 1, \
              JSON.stringify({ n, b }), !b, b.valueOf(), n instanceof Number]; })()",
            "object,true,6,{\"n\":5,\"b\":false},false,false,true",
        ),
        (
            "(() => { var s = Object(Symbol('q')); return [typeof s, s instanceof Symbol, s.toString(), \
              s.description, JSON.stringify(s)]; })()",
            "object,true,Symbol(q),q,{}",
        ),
        (
            "(() => { var a = [1], f = () => 1; return [Object(a) === a, Object(f) === f, \
              Object(document) === document]; })()",
            "true,true,true",
        ),
    ]);
}

#[test]
fn symbols_have_the_members_of_their_prototype() {
    check(&[
        (
            "[Symbol().description === undefined, Symbol('').description === '', Symbol('z').toString(), \
              Symbol.prototype.toString.call(Symbol('k')), 'description' in Symbol.prototype, \
              Symbol('a').constructor === Symbol]",
            "true,true,Symbol(z),Symbol(k),true,true",
        ),
        (
            "['iterator', 'match', 'species', 'for'].map(k => Object.hasOwn(Symbol, k))",
            "true,true,true,true",
        ),
        ("JSON.stringify([Symbol()]) + JSON.stringify({ a: Symbol() })", "[null]{}"),
    ]);
}

#[test]
fn iterators_share_one_prototype() {
    check(&[
        (
            "(() => { var I = Object.getPrototypeOf(Object.getPrototypeOf([].keys())); \
              return [I === Iterator.prototype, I === Object.prototype, [].keys() instanceof Iterator, \
              typeof [].keys().next, throws(() => Iterator({}))]; })()",
            "true,false,true,function,TypeError",
        ),
        (
            "(() => { class E extends Iterator { next() { return { done: true }; } } \
              return [...new E].length + ',' + (new E instanceof Iterator); })()",
            "0,true",
        ),
        (
            "[...'a1b2'.matchAll(/\\d/g)].map(m => m[0] + m.index) + '|' + throws(() => 'a'.matchAll(/./))",
            "11,23|TypeError",
        ),
    ]);
}

#[test]
fn iterators_are_closed_when_the_consumer_throws() {
    check(&[(
        "(() => { var closed = false, n = 0, it = { next: () => ({ done: !!n++ }), return() { closed = true; return {}; }, \
          [Symbol.iterator]() { return this; } }; \
          return throws(() => Array.from(it, () => { throw new RangeError; })) + closed; })()",
        "RangeErrortrue",
    )]);
}

#[test]
fn regexp_protocol_methods_are_called() {
    check(&[
        (
            "['match', 'matchAll', 'replace', 'search', 'split'].map(k => ''[k]({ [Symbol[k]]: () => 7 }))",
            "7,7,7,7,7",
        ),
        (
            "(() => { var re = /./; re.exec = () => { var r = []; r.index = 0; r.groups = { a: '7' }; return r; }; \
              return ''.replace(re, '$<a>') + '|' + 'a'.replace(/./, '$0'); })()",
            "7|$0",
        ),
        (
            "(() => { var re = /./, first = throws(() => '/./'.includes(re)); re[Symbol.match] = false; \
              return first + '/./'.includes(re); })()",
            "TypeErrortrue",
        ),
        (
            "(() => { var a = /a/g; return [RegExp(a) === a, new RegExp(a) !== a, RegExp(a, 'i'), \
              RegExp.prototype.toString.call({ source: 'a', flags: 'b' })]; })()",
            "true,true,/a/i,/a/b",
        ),
    ]);
}

#[test]
fn wrong_receivers_and_arguments_throw() {
    check(&[
        ("throws(() => [1, 2].sort(null))", "TypeError"),
        ("throws(() => [1, 2].sort(undefined))", "none"),
        ("throws(() => [].join.call(null, ','))", "TypeError"),
        ("throws(() => new Array(-1))", "RangeError"),
        ("throws(() => Int8Array(1))", "TypeError"),
        ("throws(() => Reflect.apply(function () {}))", "TypeError"),
        (
            "throws(() => Reflect.construct(function () {}))",
            "TypeError",
        ),
        (
            "[Array, Object, Math, Promise].map(o => throws(() => o.missing()))",
            "TypeError,TypeError,TypeError,TypeError",
        ),
    ]);
}

#[test]
fn reflect_reports_failure_instead_of_throwing() {
    check(&[
        (
            "Reflect.defineProperty(Object.defineProperty({}, 1, { value: 1 }), 1, { value: 2 })",
            "false",
        ),
        (
            "(() => { function F() {} return Reflect.construct(function () {}, [], F) instanceof F; })()",
            "true",
        ),
        (
            "(() => { Reflect.extra = () => 'mine'; return Reflect.extra() + typeof Reflect.get; })()",
            "minefunction",
        ),
    ]);
}

#[test]
fn array_constructor_accepts_any_receiver() {
    check(&[
        (
            "[Array.apply(null, { length: 3 }).length, Array.call(null, 1, 2).length, \
              Array.bind(null, 1, 2)().length, String.call(null, 5), Number.call(null, '7')]",
            "3,2,2,5,7",
        ),
        (
            "Function.prototype.call.call(Array.prototype.slice, [1, 2, 3], 1)",
            "2,3",
        ),
        (
            "[{ toString() { return 'x'; } }, 2, null].join('-')",
            "x-2-",
        ),
        ("new Array(100000).length", "100000"),
    ]);
}

#[test]
fn array_statics_make_instances_of_their_receiver() {
    check(&[
        (
            "(() => { class A extends Array { sum() { return this.reduce((a, b) => a + b, 0); } } \
              var a = A.from([1, 2, 3]), b = A.of(4, 5); \
              return [a instanceof A, a.length, a.sum(), b.sum(), Array.isArray(a)]; })()",
            "true,3,6,9,true",
        ),
        (
            "(() => { function F() {} return [Array.of.call(F) instanceof F, \
              Array.from.call(function () { this.x = 1; }, [1]).x]; })()",
            "true,1",
        ),
    ]);
}

#[test]
fn arrays_take_property_descriptors() {
    check(&[
        (
            "(() => { var a = [1]; Object.defineProperty(a, 'f', { value: 5, configurable: true }); \
              return a.f + '|' + Object.keys(a) + '|' + ('f' in a); })()",
            "5|0|true",
        ),
        (
            "(() => { var a = [1, 2]; \
              Object.defineProperty(a, 'g', { get() { return this.length; }, enumerable: true, configurable: true }); \
              Object.defineProperty(a, 1, { value: 9 }); var last = a[1]; \
              Object.defineProperty(a, 'length', { value: 1 }); \
              return [last, a.g, a.length, Object.keys(a).join('+')]; })()",
            "9,1,1,0+g",
        ),
    ]);
}

#[test]
fn own_property_checks_agree() {
    check(&[
        (
            "[[1].hasOwnProperty('length'), [1].propertyIsEnumerable('length'), [1].propertyIsEnumerable(0), \
              'abc'.hasOwnProperty(1), (() => 1).hasOwnProperty('prototype'), \
              Object.defineProperty({}, 'x', { value: 1 }).propertyIsEnumerable('x')]",
            "true,false,true,true,false,false",
        ),
        (
            "(() => { class K { constructor() { this.a = 1; } m() {} } var k = new K; \
              return [k.hasOwnProperty('a'), k.hasOwnProperty('m'), K.prototype.hasOwnProperty('m'), \
              K.prototype.propertyIsEnumerable('m')]; })()",
            "true,false,true,false",
        ),
    ]);
}

#[test]
fn pages_can_wrap_natives_and_call_the_original() {
    check(&[
        (
            "(() => { var then = Promise.prototype.then, n = 0; \
              Promise.prototype.then = function (a, b) { n++; return then.call(this, a, b); }; \
              Promise.resolve(1).then(() => 1); Promise.prototype.then = then; return n; })()",
            "1",
        ),
        (
            "(() => { var all = Promise.all, raw = String.raw, n = 0; \
              Promise.all = function (a) { n++; return all.call(this, a); }; \
              String.raw = function (...a) { n++; return raw.apply(this, a); }; \
              Promise.all([1]); return String.raw`a${1}` + n; })()",
            "a12",
        ),
        (
            "(() => { var random = Math.random, text = JSON.stringify, n = 0; \
              Math.random = function () { n++; return random(); }; \
              JSON.stringify = function (v) { n++; return text.call(this, v); }; \
              var ok = Math.random() < 1, out = JSON.stringify([1]); return [ok, out, n]; })()",
            "true,[1],2",
        ),
    ]);
}

#[test]
fn math_and_json_keep_what_pages_store() {
    check(&[(
        "(() => { (m => { m.zed = () => 3; })(Math); (j => { j.zed = () => 4; })(JSON); Math.PI = 3; \
          return [Math.zed(), JSON.zed(), 'zed' in Math, Math.PI > 3.1, Math.constructor === Object, \
          Math.hypot(Infinity, NaN)]; })()",
        "3,4,true,true,true,Infinity",
    )]);
}

#[test]
fn classes_inherit_through_assigned_prototypes() {
    check(&[
        (
            "(() => { function Root() { this.s = 1; } Root.prototype.d = function () { return 'd' + this.s; }; \
              function Mid() { Root.call(this); } Mid.prototype = new Root; \
              Mid.prototype.l = function () { return 'l'; }; \
              class Leaf extends Mid { l() { return 'u' + super.l() + super.d(); } get z() { return super.d(); } } \
              class Last extends Leaf {} var x = new Last; \
              return [x.l(), x.z, x instanceof Mid, x instanceof Root, 'l' in x]; })()",
            "uld1,d1,true,true,true",
        ),
        (
            "(() => { class A { constructor() { return { z: 1 }; } } \
              class B extends A { constructor() { super(); this.y = 2; } } return JSON.stringify(new B); })()",
            "{\"z\":1,\"y\":2}",
        ),
    ]);
}

#[test]
fn function_getters_and_proxies_give_the_method_called() {
    check(&[
        (
            "(() => { var f = function () {}; Object.defineProperty(f, 'before', { get: () => x => 'B' + x }); \
              return f.before(1); })()",
            "B1",
        ),
        (
            "(() => { class A { static get m() { return function (x) { return (this === B) + x; }; } } \
              class B extends A {} return B.m('!'); })()",
            "true!",
        ),
        (
            "(() => { var extra = { before(x) { return 'b' + x; } }; \
              var p = new Proxy(function () { return 1; }, { get: (t, k) => extra[k] || Reflect.get(t, k) }); \
              return [p.before(2), p(), typeof p.call]; })()",
            "b2,1,function",
        ),
    ]);
}

#[test]
fn trimming_follows_the_white_space_of_the_language() {
    check(&[
        ("'\\u3000\\ufeff\\u2028a\\u00a0'.trim()", "a"),
        ("'\\u0085\\u200b'.trim().length", "2"),
    ]);
}

#[test]
fn undeclared_names_are_reference_errors() {
    check(&[
        ("throws(() => neverDeclared)", "ReferenceError"),
        ("typeof neverDeclared", "undefined"),
    ]);
}

#[test]
fn regexps_know_unicode_properties() {
    check(&[(
        "[/^\\p{L}+$/u.test('\\u00e9\\u0436'), /\\p{Lu}/u.test('a'), /\\P{L}/u.test('1'), \
              /\\p{Script=Greek}/u.test('\\u03b1')]",
        "true,false,true,true",
    )]);
}

#[test]
fn regexps_know_every_unicode_script() {
    check(&[
        // GitHub's right-to-left detection.
        (
            "/[\\p{Script=Arabic}\\p{Script=Syriac}\\p{Script=Thaana}\\p{Script=Mandaic}]/u.test('\\u0840')",
            "true",
        ),
        // U+0640 ARABIC TATWEEL is Common, used by Arabic, Syriac and Mandaic.
        (
            "[/\\p{Script=Arabic}/u.test('\\u0640'), /\\p{scx=Arab}/u.test('\\u0640'), \
              /\\p{Script_Extensions=Mandaic}/u.test('\\u0640'), /\\p{sc=Zyyy}/u.test('\\u0640')]",
            "false,true,true,true",
        ),
        (
            "[/\\p{sc=Zzzz}/u.test('\\u0378'), /\\p{Script=Inherited}/u.test('\\u0301'), \
              /^\\P{sc=Latn}+$/u.test('\\u0436\\u03b1'), /\\p{sc=Hira}/u.test('\\u{1B132}')]",
            "true,true,true,true",
        ),
        ("throws(() => new RegExp('\\\\p{Script=Klingon}', 'u'))", "SyntaxError"),
        // x.com's sentence detection, and the binary properties it relies on.
        (
            "[/\\p{Sentence_Terminal}$/u.test('Hi.'), /\\p{STerm}/u.test('\\u3002'), \
              /^\\p{Terminal_Punctuation}$/u.test(';'), /\\p{Dash}/u.test('\\u2212')]",
            "true,true,true,true",
        ),
        ("throws(() => new RegExp('\\\\p{Alphanumeric}', 'u'))", "SyntaxError"),
        ("throws(() => new RegExp('\\\\p{Script=arabic}', 'u'))", "SyntaxError"),
    ]);
}

#[test]
fn every_object_is_equal_to_itself_alone() {
    let makers = "{ proxy: () => new Proxy({}, {}), number: () => new Number(1), symbol: () => Object(Symbol.iterator), \
         iterator: () => [].keys(), generator: () => (function* () {})(), regexp: () => /a/, date: () => new Date(0), \
         intersection: () => new IntersectionObserver(() => 1), resize: () => new ResizeObserver(() => 1), \
         encoder: () => new TextEncoder, decoder: () => new TextDecoder, range: () => document.createRange(), \
         media: () => matchMedia('print'), walker: () => document.createTreeWalker(document), \
         rect: () => document.createElement('p').getBoundingClientRect(), map: () => new Map, event: () => new Event('x') }";
    check(&[
        (
            &format!(
                "(() => {{ var make = {makers}; return Object.keys(make).filter(k => {{ \
                  var v = make[k](), held = {{ v }}; \
                  return v !== held.v || v === make[k]() || new Set([v, v, held.v]).size !== 1 || [v].indexOf(v) !== 0; \
                  }}).join(); }})()"
            ),
            "",
        ),
        (
            "[performance === window.performance, customElements === window.customElements, \
              document.implementation === document.implementation, getSelection() === getSelection()]",
            "true,true,true,true",
        ),
        (
            "(() => { var d = document.createElement('p'); d.id = 'a'; d.title = 'b'; \
              return [d.attributes[0] === d.attributes[0], d.attributes[0] === d.attributes[1]]; })()",
            "true,false",
        ),
    ]);
}

#[test]
fn objects_used_as_keys_convert_through_their_own_methods() {
    let key = "class K { constructor(n) { this.n = n; } toString() { return this.n; } } \
               var x = new K('x'), y = new K('y')";
    check(&[
        (
            &format!(
                "(() => {{ {key}; var m = {{ [x]: 1 }}; m[y] = 2; m[y]++; m[y] ||= 9; var {{ [y]: got }} = m; \
                  return [Object.keys(m).join('+'), m[x], got, x in m, Object.hasOwn(m, y), \
                  m.hasOwnProperty(y), Reflect.get(m, y), m?.[x], delete m[x], x in m]; }})()"
            ),
            "x+y,1,3,true,true,true,3,1,true,false",
        ),
        (
            &format!(
                "(() => {{ {key}; var o = {{ [x]() {{ return 'called'; }} }}; \
                  class C {{ static [y] = 5; [y]() {{ return 'method'; }} }} \
                  Object.defineProperty(o, y, {{ value: 7 }}); \
                  return [o[x](), o.y, C.y, new C().y()]; }})()"
            ),
            "called,7,5,method",
        ),
        ("(() => { var m = {}; m[[1, 2]] = 'list'; m[null] = 'n'; return Object.keys(m).join('|'); })()", "1,2|null"),
    ]);
}

#[test]
fn instances_inherit_from_the_prototype_of_object() {
    check(&[
        (
            "(() => { function C() { this.a = 1; } class D {} var c = new C, d = new D; \
              return [c.toString(), typeof c.toString, c + '', d.toString(), d.valueOf() === d, \
              c.toString === Object.prototype.toString, typeof c.missing]; })()",
            "[object Object],function,[object Object],[object Object],true,true,undefined",
        ),
        (
            "(() => { function C() {} C.prototype = {}; function N() {} N.prototype = Object.create(null); \
              return [new C().toString(), typeof new N().toString]; })()",
            "[object Object],undefined",
        ),
    ]);
}

#[test]
fn numbers_print_fractions_in_any_radix() {
    check(&[
        ("(0.5).toString(36)", "0.i"),
        ("(-255.5).toString(16)", "-ff.8"),
        ("(255).toString(undefined)", "255"),
        ("(255).toString()", "255"),
        // Libraries make ids from the random fraction (`Math.random().toString(36).slice(2)`).
        ("Math.random().toString(36).slice(2).length > 4", "true"),
        (
            "Math.random().toString(36).slice(2) !== Math.random().toString(36).slice(2)",
            "true",
        ),
    ]);
}

#[test]
fn blocks_scope_only_what_they_declare() {
    check(&[
        // `let` in a block shadows and then leaves the outer binding alone.
        ("(function(){ let x = 1; { let x = 2; } return x; })()", "1"),
        // `var` in a block belongs to the function.
        ("(function(){ { var y = 3; } return y; })()", "3"),
        // A block without declarations writes to the variables around it.
        ("(function(){ var z = 1; { z = z + 1; } if (true) { z += 1; } return z; })()", "3"),
        // Function declarations stay inside their block.
        ("(function(){ { function inner() { return 4; } } return typeof inner; })()", "undefined"),
        ("(function(){ { function inner() { return 4; } return inner(); } })()", "4"),
        // Closures made in loop bodies without declarations see the loop's bindings.
        ("(function(){ var fs = []; for (let i = 0; i < 3; i++) { fs.push(() => i); } return fs.map(f => f()).join(); })()", "0,1,2"),
        ("(function(){ var fs = []; for (var i = 0; i < 3; i++) { fs.push(() => i); } return fs.map(f => f()).join(); })()", "3,3,3"),
        ("(function(){ var out = []; for (const v of [1, 2]) { out.push(() => v); } return out.map(f => f()).join(); })()", "1,2"),
        // The catch parameter exists only in its clause; other names reach the function.
        ("(function(){ var e = 'outer'; try { throw 'inner'; } catch (e) { var seen = e; } return seen + ',' + e; })()", "inner,outer"),
        ("(function(){ try { var t = 1; } finally { var f = 2; } return t + f; })()", "3"),
        ("(function(){ try { let hidden = 1; } catch (_) {} return typeof hidden; })()", "undefined"),
    ]);
}

#[test]
#[rustfmt::skip]
fn calls_reuse_frames_without_leaking_bindings() {
    check(&[
        // A frame a closure captured keeps its own bindings across later calls.
        ("(function(){ function make(n) { return () => n; } var a = make(1), b = make(2); make(3); return a() + ',' + b(); })()", "1,2"),
        // A reused frame starts empty: nothing from the previous call is visible.
        ("(function(){ function f(first) { if (first) { var kept = 'x'; } return typeof kept + ':' + kept; } f(true); return f(false); })()", "undefined:undefined"),
        // Recursion gets a fresh frame at every depth.
        ("(function(){ function fact(n) { var here = n; var below = n > 1 ? fact(n - 1) : 1; return here * below; } return fact(10); })()", "3628800"),
        // Arguments and rest parameters see only their own call's values.
        ("(function(){ function g(a, ...rest) { return a + '|' + rest.join('-') + '|' + arguments.length; } g(9, 9, 9, 9); return g(1, 2, 3); })()", "1|2-3|3"),
        ("(function(){ function h(a, b) { return String(b); } h(1, 2); return h(1); })()", "undefined"),
        // Many calls in a loop keep working while frames are recycled.
        ("(function(){ function add(x, y) { var s = x + y; return s; } var t = 0; for (var i = 0; i < 500; i++) t = add(t, i); return t; })()", "124750"),
    ]);
}

#[test]
fn strings_have_the_html_methods_of_annex_b() {
    check(&[
        ("'x'.sup() + 'x'.sub() + 'x'.bold()", "<sup>x</sup><sub>x</sub><b>x</b>"),
        ("'x'.fixed() + 'x'.italics() + 'x'.strike()", "<tt>x</tt><i>x</i><strike>x</strike>"),
        ("'x'.big() + 'x'.small() + 'x'.blink()", "<big>x</big><small>x</small><blink>x</blink>"),
        ("'go'.link('a\"b')", "<a href=\"a&quot;b\">go</a>"),
        ("'n'.anchor()", "<a name=\"undefined\">n</a>"),
        ("'c'.fontcolor('red') + 'c'.fontsize(7)", "<font color=\"red\">c</font><font size=\"7\">c</font>"),
        // What core-js checks before it trusts them.
        ("(function () { var t = ''.sup('\"'); return t === t.toLowerCase() && t.split('\"').length <= 3; })()", "true"),
        ("[''.anchor.length, ''.sup.length, ''.link.name]", "1,0,link"),
    ]);
}
