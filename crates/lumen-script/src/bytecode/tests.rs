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
    for body in [
        "return arguments.length;",
        "return eval('1 + 1');",
        "class A {} return typeof A;",
        "try { return 1; } finally {}",
        "var v, s = 0; for (v of [1, 2]) { s += v; } return s;",
        "var [a, b] = [1, 2]; return a + b;",
        "outer: for (;;) { break outer; } return 1;",
    ] {
        walked(&format!("function f() {{ {body} }} f(); f();"));
    }
    walked("var w = { v: 1 }, f; with (w) { f = function () { return v; }; } f(); f();");
    walked("function* g() { yield 1; } g().next().value + g().next().value;");
}

#[test]
fn delete_object_spread_computed_keys_and_optional_calls_compile() {
    for body in [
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
fn a_function_that_makes_closures_is_walked_and_its_leaves_compile() {
    let source = "function f() { var v = 2; var g = () => v++; g(); g(); return v; } f(); f();";
    let (result, calls) = run(source, limits(), false);
    assert_eq!(result, "4");
    // The arrow's second call of each closure site, never `f`.
    assert_eq!(calls, 3);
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
