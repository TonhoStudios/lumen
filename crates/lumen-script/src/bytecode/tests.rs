//! The bytecode must give what the tree walker gives: most tests run a script both ways.
use lumen_dom::Document;
use lumen_limits::ResourceLimits;

use super::{Op, MAX_FRAME_REGISTERS};
use crate::ScriptContext;

fn limits() -> ResourceLimits {
    ResourceLimits {
        max_script_steps: 5_000_000,
        ..ResourceLimits::browsing()
    }
}

/// The value or error of `source`, and how many calls ran as bytecode.
fn run(source: &str, limits: ResourceLimits, tree_walking_only: bool) -> (String, usize) {
    let mut doc = Document::new(limits);
    let mut context = ScriptContext::new(limits);
    context.eval_script(&mut doc, "0").unwrap();
    context.tree_walking_only = tree_walking_only;
    // Most scripts here call their function twice.
    context.compile_after = 2;
    let before = context.compiled_calls;
    let outcome = match context.eval_script(&mut doc, source) {
        Ok(value) => value.to_js_string(),
        Err(error) => format!("{}: {}", error.code, error.message),
    };
    (outcome, context.compiled_calls - before)
}

/// Runs `source` both ways, checks they agree and that bytecode was used, and gives the result.
#[track_caller]
fn compiled(source: &str) -> String {
    let (walked, _) = run(source, limits(), true);
    let (result, calls) = run(source, limits(), false);
    assert_eq!(result, walked, "{source}");
    assert!(calls > 0, "ran only in the tree walker: {source}");
    result
}

#[test]
fn literal_string_substitutions_match_the_tree_walker() {
    assert_eq!(
        compiled(
            r#"
            function f(s) {
                return [s.replace('aa','b'), s.replaceAll('aa','b'), s.replace('z',''),
                    'é'.replaceAll('', '-'), 'éé'.replaceAll('é', ''),
                    s.replace('a','[$&]'), s.indexOf('a', 1)].join('|');
            }
            f('aaaa'); f('aaaa');
        "#
        ),
        "baa|bb|aaaa|-é-||[a]aaa|1"
    );
}

/// Runs `source` both ways and checks that the functions in it were left to the tree walker.
#[track_caller]
fn walked(source: &str) -> String {
    let (expected, _) = run(source, limits(), true);
    let (result, calls) = run(source, limits(), false);
    assert_eq!(result, expected, "{source}");
    assert_eq!(calls, 0, "compiled: {source}");
    result
}

#[test]
fn parameters_variables_and_hoisting() {
    let source = "function f(a, b) { var seen = typeof later; var later = 2; var a; \
        return [seen, a, b, later].join(); } [f(1), f(1, 3, 4), f()].join('|');";
    assert_eq!(
        compiled(source),
        "undefined,1,,2|undefined,1,3,2|undefined,,,2"
    );
    compiled("function f(a, ...rest) { return a + ':' + rest.join('+'); } f(1); f(1, 2, 3);");
    compiled("function f(a, b = a + 1) { return a + b; } f(1); f(1) + f(2, 5);");
    compiled("function f(a, a) { return a; } f(1, 2); f(1);");
}

#[test]
fn free_names_stay_live_through_closures() {
    let source = "function make() { var total = 0; return [function (x) { total += x; \
        return total; }, function () { total++; return total; }]; } var p = make(); \
        [p[0](5), p[1](), p[0](1), p[1]()].join();";
    assert_eq!(compiled(source), "5,6,7,8");
    compiled("var g = 1; function f() { g = g + 1; h = g; return typeof missing; } f(); f(); g + h + f();");
    compiled("function f() { return missing; } try { f(); } catch (e) {} f();");
}

#[test]
fn let_and_const_in_blocks() {
    assert_eq!(
        compiled(
            "var y0 = 'outer'; function f() { var out = []; { let x = 'inner'; out.push(x); } \
             out.push(y0); for (let i = 0; i < 3; i++) { let y; y = y || i; out.push(y); } \
             const c = 4; return out.join() + c; } f(); f();"
        ),
        "inner,outer,0,1,24"
    );
    // A use before the declaration, or outside its block, needs the environments.
    walked("function f() { try { return x; } catch (e) { return 'no'; } let x = 1; } f(); f();");
    walked("var x = 1; function f() { var a = x; let x = 2; return a + x; } f(); f();");
    walked("function f() { { let z = 1; } return typeof z; } f(); f();");
    walked("var x = 1; function f() { { let x = 2; } return x; } f(); f();");
    compiled("function f() { var x = 1; { let x = 2; x++; } return x; } f(); f();");
}

#[test]
fn loops_switch_and_jumps() {
    compiled(
        "function f(n) { var s = 0, i = 0; while (i < n) { i++; if (i === 2) continue; \
         if (i > 6) break; s += i; } do { s++; } while (s < 25); for (;;) { if (++s > 30) break; } \
         return s; } [f(3), f(10), f(0)].join();",
    );
    compiled(
        "function f(v) { var out = ''; for (var i = 0; i < 2; i++) { switch (v) { \
         case 1: out += 'a'; break; default: out += 'd'; case 2: out += 'b'; continue; \
         case 3: return 'c'; } out += '.'; } return out; } [f(1), f(2), f(3), f(9), f('1')].join();",
    );
    compiled("function f() { var i = 5, n = 0; do { n++; } while (--i > 0); return n; } f();");
    compiled("function f() { var i = 0; do { if (i++ < 3) continue; break; } while (true); return i; } f();");
}

#[test]
fn operators_updates_and_assignments() {
    compiled(
        "function f(a) { var x = a; var r = [x++, ++x, x--, --x, x += 3, x *= 2, x **= 2, \
         x %= 7, x <<= 2, x >>= 1, x >>>= 0, x &= 6, x |= 9, x ^= 5, -x, +'3', !x, ~x, void x, \
         typeof x]; var y; y ??= 4; y ||= 5; y &&= 6; return r.join() + y; } f(5); f('2');",
    );
    compiled("function f() { var a = 10n, b = a; b++; return String(a * b); } f(); f();");
    compiled("function f() { var a = 1; return a + (a = 5) + a++ + a; } f(); f();");
    compiled(
        "function f() { var a = [1, 2, 3], i = 0; a[i++] += 10; return a.join() + i; } f(); f();",
    );
    compiled("function f(o) { return ['k' in o, o instanceof Object, 1 < '2', null == undefined, o + ''].join(); } f({k: 1}); f([]);");
}

#[test]
fn properties_calls_and_literals() {
    compiled(
        "function add(a, b) { return a + b; } function f() { var o = { n: 1, m: { k: [1, , 3] } }; \
         o.n += 2; o['m']['k'][1] = 2; o.m.k.push(add(o.n, 1)); var fns = [add]; \
         return [o.n, o.m.k.join('-'), fns[0](1, 2), add(...o.m.k), `<${o.n}|${o.m.k}>`, \
         Math.max.apply(null, o.m.k), [0, ...o.m.k].length, new Array(3).length, \
         o?.m?.k[0], o.x?.y, parseInt('12px'), (0, add)(2, 2)].join(); } f(); f();",
    );
    compiled(
        "function f(list) { Array.prototype.push.call(list, 4); \
         return Array.prototype.slice.call(list, 1).join(); } f([1]); f([1, 2]);",
    );
    compiled(
        "function T(v) { this.v = v; } T.prototype.get = function () { return this.v; }; \
        function f() { return new T(3).get() + new T(4).get(); } f(); f();",
    );
}

#[test]
fn this_is_bound_like_in_the_tree_walker() {
    compiled("var o = { v: 1, f: function () { return this.v; } }; o.f(); o.f();");
    compiled("function f() { return typeof this; } function g() { 'use strict'; return typeof this; } f(); g(); f() + g();");
}

#[test]
fn errors_read_the_same() {
    for body in [
        "var a; return a.b;",
        "var a = null; return a[0];",
        "var a = {}; a.b.c = 1;",
        "var a = {}; return a.nothing();",
        "var a = {}; return a.b.c();",
        "var a = 1; return a();",
        "return nothing();",
        "var a = 1; return new a();",
        "throw new TypeError('boom');",
        "throw 7;",
    ] {
        compiled(&format!(
            "function f() {{ {body} }} try {{ f(); }} catch (e) {{}} \
             try {{ f(); 'none'; }} catch (e) {{ String(e); }}"
        ));
        compiled(&format!(
            "function f() {{ {body} }} try {{ f(); }} catch (e) {{}} f();"
        ));
    }
}

#[test]
fn unsupported_constructs_stay_in_the_tree_walker() {
    for body in ["return eval('1 + 1');", "class A {} return typeof A;"] {
        walked(&format!("function f() {{ {body} }} f(); f();"));
    }
    walked("var w = { v: 1 }, f; with (w) { f = function () { return v; }; } f(); f();");
    walked("function* g() { yield 1; } g().next().value + g().next().value;");
}

#[test]
fn delete_object_spread_computed_keys_and_optional_calls_compile() {
    for body in [
        "outer: for (;;) { break outer; } return 1;",
        "var v, s = 0; for (v of [1, 2]) { s += v; } return s;",
        "var o = { a: 1, b: 2 }; delete o.a; delete o['b']; return ('a' in o) + ',' + ('b' in o);",
        "var k = 'x'; var o = { ...{ a: 1, x: 0 }, [k]: 9 }; return o.a + ':' + o.x;",
        "var h = { inc(v) { return v + 1; } }; var n = null; return String(h?.inc(4)) + ':' + String(n?.inc(4));",
        "return /a+/.test('aa') + ':' + /b/i.test('B');",
        "var k, out = ''; for (k in { a: 1, b: 2 }) { out += k; } return out;",
        "var out = ''; for (let k in { x: 1, y: 2 }) { out += k; } return out;",
        "const { a, b = 5, c: d } = { a: 1, c: 9 }; return a + ':' + b + ':' + d;",
        "try { throw 41; } catch (e) { return e + 1; }",
        "try { try { null.x; } catch (a) { throw a.name + ':ok'; } } catch (b) { return b; }",
    ] {
        compiled(&format!("function f() {{ {body} }} f(); f();"));
    }
}

#[test]
fn a_function_that_makes_closures_compiles_with_its_leaves() {
    let source = "function f() { var v = 2; var g = () => v++; g(); g(); return v; } f(); f();";
    let (result, calls) = run(source, limits(), false);
    assert_eq!(result, "4");
    // The second call of f and the second call of each inner arrow.
    assert_eq!(calls, 4);
}

#[test]
fn a_function_without_a_loop_compiles_on_its_second_call() {
    let (_, calls) = run("function f() { return 1; } f();", limits(), false);
    assert_eq!(calls, 0);
    let (_, calls) = run("function f() { return 1; } f(); f(); f();", limits(), false);
    assert_eq!(calls, 2);
    let (_, calls) = run("function f() { for (;;) return 1; } f();", limits(), false);
    assert_eq!(calls, 1);
}

#[test]
fn step_and_call_depth_limits_hold() {
    let small = ResourceLimits {
        max_script_steps: 10_000,
        ..limits()
    };
    for source in [
        "function f() { for (;;) {} } f();",
        "function f() { var i = 0; while (true) { i++; } } f();",
    ] {
        let (result, calls) = run(source, small, false);
        assert!(result.starts_with("SCRIPT_STEPS"), "{result}");
        assert_eq!(calls, 1);
    }
    let (result, _) = run("function f() { return f(); } f();", limits(), false);
    assert!(result.starts_with("SCRIPT_CALL_DEPTH"), "{result}");
}

#[test]
fn variables_are_charged_to_the_script_heap_and_released() {
    let limits = limits();
    let mut doc = Document::new(limits);
    let mut context = ScriptContext::new(limits);
    context
        .eval_script(
            &mut doc,
            "function f() { var s = 'x'; for (var i = 0; i < 10; i++) { s = s + s; } } f(); f();",
        )
        .unwrap();
    let before = context.heap_bytes_used();
    context
        .eval_script(&mut doc, "for (var n = 0; n < 200; n++) { f(); }")
        .unwrap();
    assert!(context.heap_bytes_used() < before + 1024);
    let small = ResourceLimits {
        max_script_heap_bytes: 1024 * 1024,
        ..limits
    };
    let (result, calls) = run(
        "function f() { var s = 'x'; for (;;) { s = s + s; } } f();",
        small,
        false,
    );
    assert!(result.starts_with("SCRIPT_HEAP"), "{result}");
    assert_eq!(calls, 1);
}

#[test]
fn oversized_functions_stay_in_the_tree_walker() {
    // Parsing and walking deeply nested code needs more than a test thread's stack in a
    // debug build.
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(oversized_functions)
        .unwrap()
        .join()
        .unwrap();
}

fn oversized_functions() {
    let variables: Vec<String> = (0..=MAX_FRAME_REGISTERS)
        .map(|i| format!("v{i} = {i}"))
        .collect();
    let source = format!(
        "function f() {{ var {}; return v7; }} f(); f();",
        variables.join(",")
    );
    assert_eq!(walked(&source), "7");
    let long = "x = x + 1; ".repeat(12_000);
    let source = format!("function f() {{ var x = 0; {long} return x; }} f(); f();");
    assert_eq!(walked(&source), "12000");
    let nested = format!(
        "function f() {{ return {}1{}; }} f(); f();",
        "(1 + ".repeat(70),
        ")".repeat(70)
    );
    assert_eq!(walked(&nested), "71");
}

#[test]
fn instructions_stay_small() {
    assert!(std::mem::size_of::<Op>() <= 16);
}

#[test]
fn compiled_functions_add_little_to_the_syntax_tree() {
    assert!(std::mem::size_of::<super::Compiled>() <= 16);
    if cfg!(target_pointer_width = "64") {
        assert!(std::mem::size_of::<crate::ast::FnNode>() <= 136);
    }
}

#[test]
fn cached_property_reads_follow_changed_shapes_getters_and_prototypes() {
    let result = compiled(
        r#"
        function read(o) { return o.b; }
        function len(a) { return a.length; }
        function at(a, i) { return a[i]; }
        var out = [];
        var objects = [
            {a: 1, b: 2},
            {b: 3, a: 4},
            {a: 5, c: 6, b: 7},
            Object.create({b: 8}),
            {get b() { return 9; }},
            {a: 10}
        ];
        for (var round = 0; round < 3; round++) {
            for (var i = 0; i < objects.length; i++) {
                out.push(String(read(objects[i])));
            }
        }
        var changed = {b: 11, a: 12};
        out.push(read(changed));
        delete changed.b;
        out.push(String(read(changed)));
        changed.b = 13;
        out.push(read(changed));
        var proxy = new Proxy({b: 14}, {get: function() { return 15; }});
        out.push(read(proxy));
        var arr = [1, , 3];
        out.push(len(arr), at(arr, 0), at(arr, 1), at(arr, 5), at(arr, -1));
        var proto = {b: 20};
        out.push(read(proto));
        function protoOf(o) { return o.__proto__.b; }
        out.push(protoOf(Object.create(proto)), protoOf(Object.create(proto)), protoOf(Object.create(proto)));
        out.join(",");
        "#,
    );
    assert_eq!(
        result,
        "2,3,7,8,9,undefined,2,3,7,8,9,undefined,2,3,7,8,9,undefined,11,undefined,13,15,3,1,,,,20,20,20,20"
    );
}

#[test]
fn cached_outer_scope_reads_respect_shadowing_and_with() {
    let result = compiled(
        r#"
        var shared = "global";
        function outer() {
            var out = [];
            function read() {
                return readInner();
                function readInner() { return shared; }
            }
            function direct() { return shared + shared; }
            for (var i = 0; i < 4; i++) out.push(direct());
            for (var i = 0; i < 4; i++) out.push(read());
            shared = "changed";
            out.push(direct());
            with ({shared: "with"}) {
                out.push(shared);
            }
            {
                let shared = "block";
                out.push(shared);
            }
            out.push(direct());
            return out.join(",");
        }
        outer();
        "#,
    );
    assert_eq!(
        result,
        "globalglobal,globalglobal,globalglobal,globalglobal,global,global,global,global,changedchanged,with,block,changedchanged"
    );
}

#[test]
fn outer_scope_reads_see_new_and_deleted_global_bindings() {
    let limits = limits();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    let value = ctx.eval_script(
        &mut doc,
        r#"
            globalThis.dynamicName = 1;
            function lookup() { return dynamicName; }
            var seen = [];
            for (var i = 0; i < 40; i++) { lookup(); }
            seen.push(lookup());
            delete globalThis.dynamicName;
            globalThis.dynamicName = 2;
            seen.push(lookup());
            "#,
    );
    assert!(value.is_ok(), "{value:?}");
    let other = ctx
        .eval_script(
            &mut doc,
            "function again() { return dynamicName + dynamicName; } again() + again() + again()",
        )
        .unwrap();
    assert_eq!(other.to_js_string(), "12");
}

#[test]
fn compiled_functions_share_live_bindings_with_closures() {
    let result = compiled(
        r#"
        function make(start) {
            var count = start;
            var readers = [];
            for (let i = 0; i < 3; i++) {
                let block = i * 10;
                readers.push(() => i + ':' + block);
                block++;
            }
            try { throw 7; } catch (e) { readers.push(function () { return e; }); }
            var add = function (n) { count += n; return count; };
            var get = () => count;
            add(2);
            count += 3;
            return [get(), add(1), readers.map(function (r) { return r(); }).join(',')].join('|');
        }
        make(1); make(1);
        "#,
    );
    assert_eq!(result, "6|7|0:1,1:11,2:21,7");
    compiled(
        r#"
        var obj = {
            v: 4,
            read: function () {
                var local = this.v;
                var get = () => this.v + local;
                return get() + (function named(n) { return n <= 0 ? 0 : 1 + named(n - 1); })(3);
            },
            outer: function () { return (() => { var x = 1; return () => this.v + x; })()(); }
        };
        obj.read(); obj.read(); obj.outer(); obj.outer();
        [obj.read(), obj.outer()].join(',');
        "#,
    );
    compiled(
        r#"
        function C(v) { var get = () => new.target === C; this.ok = get(); this.v = v; }
        new C(1); var c = new C(2); c.ok + ':' + c.v;
        "#,
    );
    compiled(
        r#"
        function f() {
            var x = { a: 1 };
            var change = function () { x = { a: 2 }; };
            var before = x;
            var values = [x.a, (change(), x.a), before.a];
            var y = 1;
            var inc = () => ++y;
            return [values.join(','), y + inc(), inc(), y].join('|');
        }
        f(); f();
        "#,
    );
}

#[test]
fn compiled_labels_and_for_of_preserve_control_flow() {
    let result = compiled(
        r#"
        function f(items) {
            var out = [];
            outer: for (const a of items) {
                for (var b = 0; b < 3; b++) {
                    if (b === 1 && a === 2) continue outer;
                    if (a === 4) break outer;
                    out.push(a * 10 + b);
                }
            }
            done: {
                switch (items.length) {
                    case 4: out.push('four'); break done;
                    default: out.push('other');
                }
                out.push('unreachable');
            }
            var seen = 0;
            for (var c of 'ab') seen++;
            for (let e of new Set([5, 6])) seen += e;
            return out.join(',') + '|' + seen;
        }
        f([1, 2, 3, 4]); f([1, 2, 3, 4]);
        "#,
    );
    assert_eq!(result, "10,11,12,20,30,31,32,four|13");
    compiled(
        r#"
        function iterable(log, name, values) {
            var o = {};
            o[Symbol.iterator] = function () {
                var i = 0;
                return {
                    next: function () { return i < values.length ? { value: values[i++], done: false } : { done: true }; },
                    return: function () { log.push('close ' + name); return { done: true }; }
                };
            };
            return o;
        }
        function f(log, mode) {
            outer: for (var a of iterable(log, 'a', [1, 2])) {
                for (var b of iterable(log, 'b', [3, 4])) {
                    if (mode === 1) return a + b;
                    if (mode === 2) break outer;
                    if (mode === 3) continue outer;
                    try {
                        if (mode === 4) throw 'inner';
                        if (mode === 5) throw b;
                    } catch (e) {
                        if (e === 'inner') log.push('caught');
                        else throw e;
                    }
                    if (mode === 6) return a * b;
                }
            }
            return 'end';
        }
        var log = [];
        function all() {
            for (var mode = 0; mode <= 6; mode++) {
                try { log.push(String(f(log, mode))); } catch (e) { log.push('error ' + e); }
            }
            return log.join(',');
        }
        all();
        "#,
    );
    compiled(
        r#"
        function collect() {
            var fs = [];
            for (let x of [1, 2, 3]) fs.push(() => x);
            return fs.map(function (f) { return f(); }).join('');
        }
        collect(); collect();
        "#,
    );
}

#[test]
fn arguments_objects_compile() {
    let regular = compiled(
        r#"
        function f(a) {
            var copy = Array.prototype.slice.call(arguments);
            return [arguments.length, arguments[0], arguments[1], arguments[5],
                arguments.callee === f, Array.isArray(arguments), copy.join('+')].join('|');
        }
        f(); f(1, 2, 3);
        "#,
    );
    assert_eq!(regular, "3|1|2||true|false|1+2+3");
    compiled(
        r#"
        function f() {
            'use strict';
            try { return String(arguments.callee) + ':' + arguments.length; }
            catch (e) { return e.name + ':' + arguments.length; }
        }
        function g() { 'use strict'; return String(arguments.callee) + arguments.length; }
        f(); g(); f(); g();
        "#,
    );
    compiled(
        r#"
        function f() {
            arguments[0] = 7;
            var a = arguments.length;
            arguments = [1, 2];
            return a + ':' + arguments.join();
        }
        function rest(a, ...more) { return arguments.length + ':' + more.length; }
        f(1); rest(1, 2, 3); f(1) + '|' + rest(1, 2);
        "#,
    );
}

#[test]
fn arrows_and_closures_capture_arguments() {
    let result = compiled(
        r#"
        function f() {
            var arrow = () => arguments.length + ':' + arguments[0];
            var inner = function () { return arguments.length; };
            arrow(); inner();
            return arrow() + '|' + inner(9);
        }
        f('x', 'y'); f('x', 'y');
        "#,
    );
    assert_eq!(result, "2:x|1");
    let captured = compiled(
        r#"
        function make() {
            var get = () => arguments;
            return get;
        }
        function collect(n) {
            var first = make(n, n + 1);
            var second = make(n + 2);
            return [first() === first(), Array.prototype.join.call(first(), '+'), Array.prototype.join.call(second(), '+')].join('|');
        }
        collect(1); collect(1);
        "#,
    );
    assert_eq!(captured, "true|1+2|3");
    compiled(
        r#"
        var saved = [];
        function f() {
            saved.push(() => { arguments[0] = arguments[0] + 1; return arguments[0]; });
            return saved.length;
        }
        f(4); f(8);
        [saved[0](), saved[0](), saved[1]()].join();
        "#,
    );
    compiled(
        r#"
        function C(a) {
            this.values = Array.prototype.slice.call(arguments);
        }
        function f() { return new C(1, 2).values.join(); }
        f(); f();
        "#,
    );
    walked("function f(arguments) { return arguments; } f(1); f(1);");
}

#[test]
fn finally_runs_on_every_completion() {
    let result = compiled(
        r#"
        var log = [];
        function f(mode) {
            var x = 1;
            try {
                log.push('try');
                if (mode === 1) return x;
                if (mode === 2) throw 'try error';
                if (mode === 3) return;
                if (mode === 4) return null.x;
            } catch (e) {
                log.push('catch ' + (typeof e === 'string' ? e : e.name));
                if (mode === 2 || mode === 4) return 'caught';
            } finally {
                x = 9;
                log.push('finally');
            }
            return 'end ' + x;
        }
        function all(mode) { log = []; return f(mode) + ':' + log.join(','); }
        var out = [];
        for (var i = 0; i < 5; i++) out.push(all(i));
        for (var j = 0; j < 5; j++) all(j);
        [all(0), all(1), all(2), all(3), all(4)].join(' ; ');
        "#,
    );
    assert_eq!(
        result,
        "end 9:try,finally ; 1:try,finally ; caught:try,catch try error,finally ; undefined:try,finally ; caught:try,catch TypeError,finally"
    );
    compiled(
        r#"
        var log = [];
        function g(mode) {
            try {
                try {
                    if (mode === 0) throw 'a';
                    if (mode === 1) return 'b';
                    return 'c';
                } finally {
                    log.push('inner');
                    if (mode === 2) return 'override';
                }
            } catch (e) {
                log.push(e);
                throw 'd';
            } finally {
                log.push('outer');
            }
        }
        function f() {
            var out = [];
            for (var m = 0; m < 3; m++) {
                try { out.push(g(m)); } catch (e) { out.push('error ' + e); }
            }
            return out.join(',');
        }
        f(); log = []; f() + '|' + log.join(',');
        "#,
    );
}

#[test]
fn finally_overrides_and_rethrows() {
    for body in [
        "try { throw 'a'; } finally { log.push('f'); }",
        "try { throw 'a'; } catch (e) { throw e + 'b'; } finally { log.push('f'); }",
        "try { return 'a'; } finally { throw 'f'; }",
        "try { throw 'a'; } finally { return 'f'; }",
        "try { throw 'a'; } catch { return 'c'; } finally { log.push('f'); }",
        "try { try { throw 'a'; } catch (e) { return 'c'; } finally { throw 'inner'; } } catch (e) { log.push(e); return 'outer'; }",
        "try { return 'a'; } finally { try { return 'b'; } finally { log.push('nested'); } }",
        "try { null.x; } finally { log.push('f'); }",
    ] {
        let script = format!(
            "var log = []; function f() {{ {body} }} function run() {{ try {{ return f(); }} catch (e) {{ return 'caught:' + (e && e.name ? e.name : e); }} }} run(); run(); log = []; run() + '|' + log.join(',');"
        );
        compiled(&script);
    }
}

#[test]
fn finally_with_labeled_breaks_continues_and_iterators() {
    compiled(
        r#"
        function iterable(log, name, values) {
            var o = {};
            o[Symbol.iterator] = function () {
                var i = 0;
                return {
                    next: function () { return i < values.length ? { value: values[i++], done: false } : { done: true }; },
                    return: function () { log.push('close ' + name); return { done: true }; }
                };
            };
            return o;
        }
        function f(log, mode) {
            try {
                outer: for (var a of iterable(log, 'a', [1, 2, 3])) {
                    try {
                        for (var b of iterable(log, 'b', [4, 5])) {
                            try {
                                if (mode === 1) break;
                                if (mode === 2) continue;
                                if (mode === 3) break outer;
                                if (mode === 4) continue outer;
                                if (mode === 5) return a + b;
                                if (mode === 6) throw 'x';
                                log.push(a + b);
                            } finally {
                                log.push('inner finally');
                            }
                        }
                    } finally {
                        log.push('loop finally');
                    }
                }
            } catch (e) {
                log.push('caught ' + e);
            } finally {
                log.push('outer finally');
            }
            return log.join(',');
        }
        var out = [];
        for (var round = 0; round < 2; round++) {
            out = [];
            for (var mode = 0; mode <= 6; mode++) out.push(f([], mode));
        }
        out.join(' | ');
        "#,
    );
    compiled(
        r#"
        function f() {
            var out = [];
            block: {
                for (let i = 0; i < 4; i++) {
                    try {
                        if (i === 1) continue;
                        if (i === 3) break block;
                        out.push(i);
                    } finally {
                        if (i === 2) continue;
                        out.push('f' + i);
                    }
                }
                out.push('unreachable');
            }
            for (var j = 0; j < 2; j++) {
                try { throw j; } finally { break; }
            }
            switch (1) {
                case 1:
                    try { break; } finally { out.push('switch'); }
                default:
                    out.push('after');
            }
            return out.join(',');
        }
        f(); f();
        "#,
    );
    compiled(
        r#"
        function f() {
            var fs = [];
            for (var i = 0; i < 3; i++) {
                try {
                    let v = i;
                    fs.push(() => v);
                    continue;
                } finally {
                    let w = i * 10;
                    fs.push(() => w);
                }
            }
            return fs.map(function (g) { return g(); }).join(',');
        }
        f(); f();
        "#,
    );
}

#[test]
fn destructuring_declarations_and_assignments_compile() {
    let result = compiled(
        r#"
        function f(obj, arr) {
            var a = 1, {b, c = 2} = obj, [d, ...e] = arr;
            const {nested: {x, [a + 2]: y = 5} = {}, list: [first, , third = 3] = [], ...others} = obj;
            return [a, b, c, d, e.join('+'), x, y, first, third, Object.keys(others).join('+')].join('|');
        }
        var obj = {b: 10, nested: {x: 4}, list: [7], extra: 1};
        f(obj, [1]); f(obj, [1, 2, 3]);
        "#,
    );
    assert_eq!(result, "1|10|2|1|2+3|4|5|7|3|b+extra");
    compiled(
        r#"
        var g = 0;
        function f(input) {
            let a = 1, b = 2;
            var target = {};
            [a, b] = [b, a];
            var rhs = ({x: target.x, y: [target.y = 8] = [], ...targetRest} = input);
            ({z: g = 6} = input);
            let {} = "text";
            var n = 0;
            for (const [k, v] of [[1, 2], [3, 4]]) n += k * v;
            for (var {q} of [{q: 1}, {q: 2}]) n += q;
            return [a, b, target.x, target.y, Object.keys(targetRest).join('+'), g, rhs === input, n].join('|');
        }
        f({x: 3}); f({x: 3, z: 9, more: 1});
        "#,
    );
    compiled(
        r#"
        function f(n) {
            var a, b, c;
            var key = {toString: function () { return 'b'; }};
            [a, ...[b, c]] = [1, 2];
            [a = 1, b = 2, c = 3] = [a, undefined];
            var nothing = 0;
            var chars = '';
            const [p, ...q] = 'abc';
            chars += p + q.join('');
            const [] = [];
            var { [key]: fromKey, ...rest } = {a: 1, b: 2, c: 3};
            return [a, b, c, chars, fromKey, Object.keys(rest).join(), typeof nothing].join('|');
        }
        f(1); f(1);
        "#,
    );
    for input in ["null", "undefined", "5"] {
        compiled(&format!(
            "function f(v) {{ try {{ const {{}} = v; const [q] = v; return String(q); }} catch (e) {{ return e.name + ':' + e.message; }} }} f({input}); f({input});"
        ));
        compiled(&format!(
            "function f(v) {{ const {{x}} = v; return x; }} try {{ f({input}); }} catch (e) {{}} try {{ f({input}); }} catch (e) {{ String(e.message); }}"
        ));
    }
    compiled(
        r#"
        var log = [];
        function make() {
            var o = {};
            o[Symbol.iterator] = function () {
                var i = 0;
                return {
                    next: function () { i++; return { value: i, done: i > 3 }; },
                    return: function () { log.push('close'); return { done: true }; }
                };
            };
            return o;
        }
        function f(mode) {
            try {
                const [a, b = 9] = make();
                if (mode === 1) {
                    const [x = (() => { throw 'default'; })()] = [undefined];
                    return x;
                }
                return a + b;
            } catch (e) {
                return 'caught ' + e;
            }
        }
        f(0); f(0);
        [f(0), f(1), log.join(',')].join('|');
        "#,
    );
}

#[test]
fn class_instance_fields_and_inherited_data_match_the_tree_walker() {
    let source = r#"
      class Fiber {
        constructor(n) { this.first = n; this.second = n + 1; this.empty = undefined; }
      }
      function touch(o, i) {
        o.second = o.second + o.first + i;
        return [o.first, o.second, String(o.empty)].join(':');
      }
      var a = new Fiber(1), b = { second: 8, first: 3 };
      var c = new Fiber(4);
      delete c.first;
      c.first = 9;
      var log = 0;
      Object.defineProperty(a, 'watched', {
        get: function () { return log; },
        set: function (v) { log += v; },
        configurable: true
      });
      function watch(o, v) { o.watched = v; return o.watched; }
      class List extends Array {}
      var list = new List();
      function grow(o) { o.length = 2; return o.length; }
      [touch(a, 1), touch(b, 2), touch(c, 3), touch(a, 4), watch(a, 5), grow(list)]
        .join('|');
    "#;
    compiled(source);
    let inherited = r#"
      var proto = { shared: 4, get twice() { return this.own * 2; } };
      var obj = Object.create(proto);
      obj.own = 3;
      function read(o, k) { return [o.shared, o.twice, o[k]].join(','); }
      var out = [read(obj, 'own'), read(obj, 'shared')];
      proto.shared = 6;
      out.push(read(obj, 'own'));
      obj.shared = 10;
      out.push(read(obj, 'shared'));
      [out.join('|'), read({ x: 7 }, 'x')].join(';');
    "#;
    compiled(inherited);
}

#[test]
fn cached_method_calls_follow_own_and_inherited_changes() {
    let result = compiled(
        r#"
      var proto = { run: function (x) { return this.n + x; } };
      var own = { n: 2, run: function (x, y) { return this.n + x + (y || 0); } };
      var inherited = Object.create(proto);
      inherited.n = 5;
      class Base { run(x) { return this.n + x + 10; } }
      class Derived extends Base { constructor() { super(); this.n = 1; } }
      var instance = new Derived();
      var plain = new Base(); plain.n = 3;
      var gets = 0;
      var getter = { get run() { gets++; return function (x) { return 100 + x; }; } };
      var traps = 0;
      var proxy = new Proxy(own, {
        get: function (target, key) { traps++; return target[key]; }
      });
      function call(o, x) { return o.run(x); }
      function dynamic(o, k, x) { return o[k](...[x, 1]); }
      var out = [];
      for (var i = 0; i < 3; i++) {
        out.push(call(own, i), call(inherited, i), call(instance, i), call(plain, i));
      }
      proto.run = function (x) { return 50 + x; };
      out.push(call(inherited, 1));
      Base.prototype.run = function (x) { return 70 + x; };
      out.push(call(plain, 1), call(instance, 2));
      delete own.n;
      out.push(dynamic(own, 'run', 4));
      own.run = function (x) { return 80 + x; };
      out.push(call(own, 2), call(getter, 1), call(proxy, 3));
      inherited.run = 4;
      try { call(inherited, 0); } catch (e) { out.push('error'); }
      out.push(gets, traps);
      out.join(',');
    "#,
    );
    assert_eq!(
        result,
        "2,5,11,13,3,6,12,14,4,7,13,15,51,71,72,NaN,82,101,83,error,1,1"
    );
}

#[test]
fn cached_plain_object_writes_preserve_accessors_and_restrictions() {
    let result = compiled(
        r#"
      var log = [];
      var a = { first: 0, x: 1 };
      var b = { x: 2 };
      var accessor = {
        get x() { return 30; },
        set x(v) { log.push('set' + v); }
      };
      var inherited = Object.create(accessor);
      var frozen = Object.freeze({ x: 4 });
      var readonly = {};
      Object.defineProperty(readonly, 'x', { value: 5, writable: false });
      var proxy = new Proxy({ x: 6 }, {
        set: function (target, key, value) { log.push('proxy' + value); target[key] = value; return true; }
      });
      function write(o, v) { o.x = v; }
      function dynamic(o, k, v) { o[k] = v; }
      for (var i = 0; i < 3; i++) {
        write(a, i); write(b, i + 10); dynamic(a, 'first', i + 20);
      }
      write(accessor, 7); write(inherited, 8);
      try { write(frozen, 9); } catch (e) { log.push('frozen'); }
      try { write(readonly, 9); } catch (e) { log.push('readonly'); }
      write(proxy, 11);
      delete a.x;
      write(a, 12);
      var child = { x: 1 };
      var parent = { label: 'parent' };
      function proto(o, p) { o.__proto__ = p; }
      proto(child, parent);
      var array = [1, 2, 3];
      function size(o, n) { o.length = n; }
      size(array, 1);
      var text = Object.create(null);
      text.x = '';
      write(text, 'unchanged');
      dynamic(a, 'new', 3);
      [a.x, a.first, a['new'], b.x, accessor.x, frozen.x, readonly.x,
       child.label, array.length, text.x, log.join('|')].join(',');
    "#,
    );
    assert_eq!(
        result,
        "12,22,3,12,30,4,5,parent,1,unchanged,set7|set8|proxy11"
    );
}

#[test]
fn indexed_array_calls_read_inherited_items() {
    let source = "function call(list, i) { return list[i](); } \
        var list = [function () { return 1; }, Math.floor.bind(null, 2.5)]; \
        Array.prototype[3] = function () { return 3; }; \
        call(list, 0); call(list, 0); \
        [call(list, 0), call(list, 1), call(list, 3), typeof list[3]].join();";
    assert_eq!(compiled(source), "1,2,3,function");
}

/// Runs `source` both ways, checks they agree, and gives the result (compiling is not required).
#[track_caller]
fn agreed(source: &str) -> String {
    let (walked, _) = run(source, limits(), true);
    let (result, _) = run(source, limits(), false);
    assert_eq!(result, walked, "{source}");
    result
}

#[test]
fn lexical_for_in_and_for_of_heads_shadow_outer_bindings() {
    for (body, expected) in [
        ("function f(o, a) { for (let o in a) {} return o; }", "outer"),
        ("function f(o, a) { for (const o in a) {} return o; }", "outer"),
        ("function f(o, a) { for (let o of [1, 2]) {} return o; }", "outer"),
        ("function f(o, a) { for (const o of [1, 2]) {} return o; }", "outer"),
        ("function f(o, a) { for (let [o] of [[1], [2]]) {} return o; }", "outer"),
        ("function f(o, a) { for (const { o } of [{ o: 1 }]) {} return o; }", "outer"),
        ("function f(o, a) { var seen = []; for (let o in a) seen.push(o); return o + ':' + seen.join(); }", "outer:k,m"),
        ("function f(o, a) { var t = ''; for (let o in a) { for (let o of [5]) t += o; t += o; } return t + o; }", "5k5mouter"),
        ("function f(o, a) { let x = 'x'; { for (let x in a) {} } return x + o; }", "xouter"),
        ("function f(o, a) { var fs = []; for (let o of [1, 2]) fs.push(() => o); return fs.map(function (g) { return g(); }).join() + o; }", "1,2outer"),
        // `var` and a bare name assign the binding outside the loop.
        ("function f(o, a) { for (o in a) {} return o; }", "m"),
        ("function f(o, a) { for (var o in a) {} return o; }", "m"),
        ("function f(o, a) { for (o of [1, 2]) {} return o; }", "2"),
        ("function f(o, a) { for ([o] of [[1], [2]]) {} return o; }", "2"),
        ("function f(o, a) { for ({ o } of [{ o: 3 }]) {} return o; }", "3"),
    ] {
        let source = format!("{body} f('outer', {{ k: 1, m: 2 }}); f('outer', {{ k: 1, m: 2 }});");
        assert_eq!(agreed(&source), expected, "{body}");
    }
    // A loop function called often enough runs as bytecode.
    compiled("function f(o, a) { for (let o in a) {} return o; } f(1, { k: 1 }); f(2, { k: 1 });");
    compiled("function f(o, a) { for (const o of a) {} return o; } f(1, [3]); f(2, [3]);");
    compiled("function f(o, a) { for (let [o] of a) {} return o; } f(1, [[3]]); f(2, [[3]]);");
}

#[test]
fn tailwind_merge_configs_keep_the_extend_parameter() {
    // tailwind-merge's `mergeConfigs`: the `for (let o in a)` must not overwrite the `o`
    // parameter that the next loop reads.
    let source = r#"
        function mergeConfigProperties(e, t) {
            if (t) for (let n in t) { let r = t[n]; void 0 !== r && (e[n] = (e[n] || []).concat(r)); }
        }
        function mergeConfigs(e, { extend: o = {}, override: a = {} }) {
            for (let o in a) e[o] = a[o];
            for (let t in o) mergeConfigProperties(e[t], o[t]);
            return e;
        }
        function make() {
            return mergeConfigs({ classGroups: { x: ['a'] }, theme: {} },
                { override: { theme: { c: ['z'] } }, extend: { classGroups: { x: ['b'], y: ['c'] } } });
        }
        var out = [];
        for (var i = 0; i < 12; i++) out.push(JSON.stringify(make()));
        out[0] === out[11] ? out[11] : out.join('|');
    "#;
    assert_eq!(
        agreed(source),
        r#"{"classGroups":{"x":["a","b"],"y":["c"]},"theme":{"c":["z"]}}"#
    );
}

#[test]
fn inline_step_unary_and_string_length_agree() {
    let source = r#"
        function run() {
            var n = 10, a = ++n, b = n--, c = --n;
            var s = "a".repeat(200) + "bc";
            var u = "é".repeat(150);
            var bits = (~5) + (-3) + (+7) + (typeof s === "string" ? 1 : 0) + (!0 ? 2 : 0) + (void 0 === undefined ? 4 : 0);
            return [a, b, c, n, s.length, u.length, bits].join(",");
        }
        run();
    "#;
    assert_eq!(agreed(source), "11,11,9,9,202,150,5");
}
