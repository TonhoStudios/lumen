//! Tests for modern JavaScript syntax used by current application bundles: class fields,
//! static members, accessors and private names in classes, and full parameter lists
//! (defaults, destructuring and rest) in functions and arrows.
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
    ScriptValue::String(value.to_string().into())
}

#[test]
fn class_fields_are_set_before_a_base_constructor_and_after_super() {
    let value = run("var log = []; \
         class A { a = 1; b = this.a + 1; untouched; \
           constructor() { log.push('A:' + this.a + this.b + this.untouched); } } \
         class B extends A { c = this.a * 10; \
           constructor(x) { log.push('before'); super(); log.push('B:' + this.c + x); } } \
         class C extends B { d = 'd'; } \
         var c = new C(7); \
         log.push(c.a, c.b, c.c, c.d, 'untouched' in c); \
         log.join();");
    assert_eq!(value, text("before,A:12undefined,B:107,1,2,10,d,true"));
}

#[test]
fn field_initializers_see_this_and_arrow_fields_keep_it() {
    let value = run(
        "class Counter { count = 0; inc = () => { this.count += 1; return this.count; }; } \
         var c = new Counter(); var inc = c.inc; inc(); inc(); \
         [c.count, new Counter().count].join();",
    );
    assert_eq!(value, text("2,0"));
}

#[test]
fn static_methods_fields_blocks_and_getters_belong_to_the_class() {
    let value = run("class Registry { \
           static items = ['x']; \
           static count = Registry.items.length; \
           static { this.ready = this.count === 1; } \
           static add(item) { this.items.push(item); return this; } \
           static get size() { return this.items.length; } \
         } \
         Registry.add('y').add('z'); \
         [Registry.count, Registry.ready, Registry.size, typeof new Registry().add].join();");
    assert_eq!(value, text("1,true,3,undefined"));
}

#[test]
fn instance_getters_and_setters_share_one_property() {
    let value = run("class Temp { #c = 0; \
           get celsius() { return this.#c; } \
           set celsius(v) { this.#c = v; } \
           get fahrenheit() { return this.#c * 9 / 5 + 32; } } \
         var t = new Temp(); t.celsius = 100; \
         [t.celsius, t.fahrenheit].join();");
    assert_eq!(value, text("100,212"));
}

#[test]
fn private_fields_and_methods_work_and_stay_hidden() {
    let value = run("class Box { #value; static #made = 0; \
           constructor(v) { this.#value = v; Box.#made++; } \
           #double() { return this.#value * 2; } \
           read() { return this.#double(); } \
           static isBox(o) { return #value in o; } \
           static made() { return Box.#made; } \
           visible = 1; } \
         var b = new Box(21); \
         [b.read(), Box.isBox(b), Box.isBox({}), Box.made(), \
          Object.keys(b).join('|'), JSON.stringify(b)].join();");
    assert_eq!(value, text("42,true,false,1,visible,{\"visible\":1}"));
}

#[test]
fn computed_member_names_and_modifier_words_as_names() {
    let value = run("var key = 'dyn'; \
         class K { [key + 'amic']() { return 'm'; } static ['s' + 1]() { return 's'; } \
           get() { return 'get'; } static() { return 'static'; } set = 'set'; } \
         var k = new K(); \
         [k.dynamic(), K.s1(), k.get(), k.static(), k.set].join();");
    assert_eq!(value, text("m,s,get,static,set"));
}

#[test]
fn class_expressions_support_the_same_members() {
    let value = run(
        "var P = class { static n = 2; x = P.n * 3; get y() { return this.x + 1; } }; \
         var p = new P(); [p.x, p.y].join();",
    );
    assert_eq!(value, text("6,7"));
}

#[test]
fn parameter_defaults_patterns_and_rest_bind_their_values() {
    let value = run(
        "function f(a, b = a + 1, { c, d: [e] = [5] } = {}, ...rest) { \
           return [a, b, c, e, rest.length, rest.join('')].join(); } \
         var out = [f(1), f(1, 9, { c: 3, d: [4] }, 'x', 'y')]; \
         var g = (x = 2, ...more) => x + more.length; \
         var h = ({ name }, [first]) => name + first; \
         out.push(g(), g(1, 0, 0), h({ name: 'n' }, ['1'])); \
         out.push([{ name: 'Spotlight' }].some(({ name: e }) => e.startsWith('Spot'))); \
         out.join('|');",
    );
    assert_eq!(value, text("1,2,,5,0,|1,9,3,4,2,xy|2|3|n1|true"));
}

#[test]
fn defaults_see_earlier_parameters_and_only_replace_undefined() {
    let value = run("function f(a = 1, b = a * 2) { return a + ':' + b; } \
         [f(), f(undefined, 5), f(null), f(0)].join();");
    assert_eq!(value, text("1:2,1:5,null:0,0:0"));
}

#[test]
fn methods_accept_full_parameter_lists() {
    let value = run("class M { sum(...n) { return n.reduce((a, b) => a + b, 0); } \
           pick({ a } = { a: 'none' }) { return a; } } \
         var o = { join(sep = '-', ...parts) { return parts.join(sep); } }; \
         var m = new M(); [m.sum(1, 2, 3), m.pick(), m.pick({ a: 'x' }), o.join(undefined, 'a', 'b')].join();");
    assert_eq!(value, text("6,none,x,a-b"));
}

#[test]
fn number_literal_followed_by_two_dots_reads_a_member() {
    let value = run("[1..toString(), 2..toFixed(1), [1,2,3].slice(1).length].join();");
    assert_eq!(value, text("1,2.0,2"));
}

#[test]
fn a_hashbang_line_starts_a_script() {
    let value = run("#!/usr/bin/env node\n'ran';");
    assert_eq!(value, text("ran"));
}

#[test]
fn destructuring_assignment_writes_existing_variables_and_properties() {
    let value = run(
        "var a = 1, b = 2, w, rest, o = {}; \
         [a, b] = [b, a]; \
         ({ isReactive: w } = { isReactive: true }); \
         var t = [], n; ({ country: n, ...rest } = { country: 'br', x: 1, y: 2 }); \
         [o.first, , ...o.others] = 'abcd'.split(''); \
         var d; [d = 'def'] = []; \
         var r = ([a, b] = [10, 20]); \
         [a, b, w, n, Object.keys(rest).join(''), o.first, o.others.join(''), d, r.length].join();",
    );
    assert_eq!(value, text("10,20,true,br,xy,a,cd,def,2"));
}

#[test]
fn destructuring_assignment_inside_a_function_does_not_declare_locals() {
    let value = run("var x = 0; function set() { [x] = [5]; } set(); x;");
    assert_eq!(value, ScriptValue::Number(5.0));
}

#[test]
fn new_target_names_the_constructed_class_through_super_calls() {
    let value = run("function Plain() { return new.target === Plain; } \
         class Base { constructor() { this.made = new.target.name; } } \
         class Child extends Base { x = new.target; } \
         class Err extends Error { constructor(m) { super(m); Object.setPrototypeOf(this, new.target.prototype); } } \
         var c = new Child(); var e = new Err('boom'); \
         [new Plain() instanceof Plain, Plain(), new Base().made, c.made, c.x === undefined, \
          e instanceof Err, e.message].join();");
    assert_eq!(value, text("true,false,Base,Child,true,true,boom"));
}

#[test]
fn functions_and_classes_have_names_lengths_and_constructors() {
    let value = run(
        "class A {} function F(a, b, ...c) {} var g = function named() {}; \
         class AppError extends Error { constructor(m) { super(m); } } var e = new AppError('m'); \
         [A.name, F.name, g.name, F.length, F.bind(null).name, new A().constructor === A, \
          e.message, e instanceof Error].join();",
    );
    assert_eq!(value, text("A,F,named,2,bound F,true,m,true"));
}

#[test]
fn for_await_awaits_each_value_of_the_iterable() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.eval_script(
        &mut doc,
        "var out = []; \
         async function run(items) { \
           for await (const [k, v] of items) out.push(k + v); \
           for await (x of [Promise.resolve('z')]) out.push(x); \
           return out.join(); } \
         run([Promise.resolve(['a', 1]), ['b', 2]]).then(function (r) { window.done = r; });",
    )
    .unwrap();
    let value = ctx.eval_script(&mut doc, "window.done").unwrap();
    assert_eq!(value, text("a1,b2,z"));
}

#[test]
fn generators_yield_values_to_iteration_spread_and_next() {
    let value = run(
        "function* range(n) { for (let i = 0; i < n; i++) yield i * 2; return 'end'; } \
         function* outer() { yield 'a'; yield* range(2); yield* ['x']; } \
         var obj = { *[Symbol.iterator]() { yield 1; yield 2; }, *gen(a) { yield a; } }; \
         class Bag { constructor() { this.items = [7, 8]; } *values() { yield* this.items; } } \
         var it = range(2); var first = it.next(); \
         var out = []; for (var v of outer()) out.push(v); \
         [first.value, first.done, out.join(''), [...obj].join(''), obj.gen(5).next().value, \
          [...new Bag().values()].join(''), Array.from(function* () { yield 'f'; }()).join('')] \
         .join();",
    );
    assert_eq!(value, text("0,false,a02x,12,5,78,f"));
}

#[test]
fn an_endless_generator_is_stopped_and_iterators_share_a_prototype() {
    let limits = ResourceLimits {
        max_script_steps: 1_000_000,
        ..ResourceLimits::strict_for_tests()
    };
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    let value = ctx
        .eval_script(
            &mut doc,
            "function* naturals() { let i = 0; while (true) yield i++; } \
             function* letters() { yield 'a'; yield 'b'; yield 'c'; } \
             var it = naturals(); var a = it.next().value; var b = it.next().value; \
             var proto = Object.getPrototypeOf(letters()); \
             proto.drop = function (n) { for (var i = 0; i < n; i++) this.next(); return this; }; \
             var dropped = letters().drop(2).next().value; \
             [a, b, proto === Object.getPrototypeOf(naturals()), proto === Iterator.prototype, \
              typeof {}.drop, dropped].join();",
        )
        .unwrap();
    assert_eq!(value, text("0,1,true,true,undefined,c"));
}

#[test]
fn objects_with_a_symbol_iterator_method_are_iterable() {
    let value = run(
        "var countdown = { from: 3, [Symbol.iterator]() { var n = this.from; \
           return { next: function () { return n > 0 ? { value: n--, done: false } \
                                                     : { value: undefined, done: true }; } }; } }; \
         var out = []; for (const v of countdown) out.push(v); \
         [out.join(''), [...countdown].join(''), Array.from(countdown).join(''), \
          Math.max(...countdown)].join();",
    );
    assert_eq!(value, text("321,321,321,3"));
}

#[test]
fn bigint_literals_and_computed_keys_in_patterns() {
    let value = run(
        "var k = 'b'; var { [k]: x, ['c' + 1]: y = 9, ...rest } = { a: 1, b: 2 }; \
         var z; ({ [k]: z } = { b: 'zz' }); \
         [x, y, Object.keys(rest).join(''), z, 2n ** 10n, 0xffn, typeof 1n].join();",
    );
    assert_eq!(value, text("2,9,a,zz,1024,255,bigint"));
}

#[test]
fn static_setters_run_on_writes_and_are_inherited() {
    let value = run("class Base { static set template(t) { this._t = 'set:' + t; } \
           static get template() { return this._t; } } \
         class Child extends Base {} \
         Base.template = 'a'; Child.template = 'b'; Child['template'] = 'c'; \
         function F() {} var seen; \
         Object.defineProperty(F, 'v', { set: function (x) { seen = x * 2; }, configurable: true }); \
         F.v = 21; \
         [Base._t, Child._t, seen].join();");
    assert_eq!(value, text("set:a,set:c,42"));
}

#[test]
fn class_methods_are_readable_on_the_prototype() {
    let value = run("var VJ = class { constructor() { this.a = 1; } m(x) { return x + this.a; } }; \
         class Sub extends VJ {} \
         var first = typeof VJ.prototype.m; VJ.prototype.m = VJ.prototype.m; \
         var wrapped = VJ.prototype.m; VJ.prototype.m = function (x) { return 'w' + wrapped.call(this, x); }; \
         [first, new VJ().m(1), Sub.prototype.m === VJ.prototype.m].join();");
    assert_eq!(value, text("function,w2,true"));
}

#[test]
fn optional_calls_take_regex_arguments() {
    let value = run("var u = 'http://a.nytimes.com/x', none; \
         [u?.replace?.(/^http[s]*:\\/\\/.*nytimes\\.com/, 'https://www'), \
          none?.replace?.(/a/, 'b'), [/q/][0]?.[ 'source' ], 4 / 2 / 1].join();");
    assert_eq!(value, text("https://www/x,,q,2"));
}

#[test]
fn yield_star_of_super_property_assignment_and_svg_animated_string() {
    let value = run("function* of(x) { yield x; yield x + 1; } \
         function* g(flag) { flag ? yield* of(10) : yield of; } \
         class Base {} \
         class Sub extends Base { \
           constructor(b) { \
             super(); \
             b ? super.custom = true : super['alt'] = 42; \
           } \
         } \
         var s1 = new Sub(true), s2 = new Sub(false); \
         [Array.from(g(true)).join('-'), s1.custom, s2.alt, typeof SVGAnimatedString].join(',');");
    assert_eq!(value, text("10-11,true,42,function"));
}
