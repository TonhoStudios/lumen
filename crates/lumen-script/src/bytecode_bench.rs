//! Interpreter microbenchmarks, run by hand:
//! `cargo test -p lumen-script --release -- --ignored --nocapture interpreter_benchmark`.
use std::time::Instant;

use lumen_dom::Document;
use lumen_limits::ResourceLimits;

use crate::ScriptContext;

const WORKLOADS: &[(&str, &str)] = &[
    (
        "local_arithmetic",
        "function f(n) { var s = 0, k = 3; for (var i = 0; i < n; i++) { \
         var x = (i * k) % 7; if (x > 2) { s = s + x; } else { s = s - 1; } } return s; } \
         f(600000);",
    ),
    (
        "recursive_calls",
        "function fib(n) { if (n < 2) return n; return fib(n - 1) + fib(n - 2); } fib(20);",
    ),
    (
        "objects_and_methods",
        "function f(n) { var list = [], o = { total: 0 }; for (var i = 0; i < 64; i++) \
         list.push({ v: i }); for (var j = 0; j < n; j++) { var item = list[j % list.length]; \
         o.total = o.total + item.v + Math.max(item.v, 3); } return o.total; } f(60000);",
    ),
    (
        "closures",
        "function make(step) { var total = 0; return function (x) { total = total + x * step; \
         return total; }; } function f(n) { var add = make(2), r = 0; \
         for (var i = 0; i < n; i++) { r = add(i); } return r; } f(60000);",
    ),
    (
        "walked_functions",
        "function f(n) { var s = 0; try { for (var i = 0; i < n; i++) { s += i % 5; } } \
         finally { s += 1; } return s; } f(100000);",
    ),
    (
        "warm_up_only",
        "var t = 0; var fs = []; for (var k = 0; k < 300; k++) { fs.push(Function('a', \
         'var b = a + 1; if (b > 2) { b = b * 3; } return b;')); } \
         for (var k = 0; k < 300; k++) { for (var c = 0; c < 32; c++) { t += fs[k](k); } } t;",
    ),
    (
        "cold_loops",
        "var t = 0; var fs = []; for (var k = 0; k < 300; k++) { fs.push(Function('a', \
         'var b = 0; for (var i = 0; i < 2; i++) { b += a; } return b;')); } \
         for (var k = 0; k < 300; k++) { t += fs[k](k); } t;",
    ),
];

#[test]
#[ignore = "benchmark, run by hand in a release build"]
fn interpreter_benchmark() {
    let limits = ResourceLimits {
        max_script_steps: 1_000_000_000,
        max_script_task_ms: 600_000,
        ..ResourceLimits::browsing()
    };
    for ((name, source), walk) in WORKLOADS.iter().flat_map(|w| [(w, true), (w, false)]) {
        let mut best = f64::MAX;
        let mut result = String::new();
        for _ in 0..7 {
            let mut doc = Document::new(limits);
            let mut context = ScriptContext::new(limits);
            // The built-in library loads before the clock starts.
            context.eval_script(&mut doc, "0").unwrap();
            context.tree_walking_only = walk;
            let start = Instant::now();
            let value = context.eval_script(&mut doc, source).unwrap();
            best = best.min(start.elapsed().as_secs_f64() * 1000.0);
            result = value.to_js_string();
        }
        let how = if walk { "tree walker" } else { "bytecode" };
        println!("BENCH {name} ({how}): {best:.2} ms (result {result})");
    }
}

/// The deepest recursion the default stack budget allows, both ways.
#[test]
#[ignore = "measurement, run by hand"]
fn interpreter_benchmark_recursion_depth() {
    let limits = ResourceLimits {
        max_script_steps: 1_000_000_000,
        ..ResourceLimits::browsing()
    };
    for (name, source) in [
        (
            "plain",
            "function d(n) { return n === 0 ? 0 : 1 + d(n - 1); }",
        ),
        (
            "method",
            "var o = { d: function (n) { if (n === 0) { return 0; } return 1 + o.d(n - 1); } }; \
             function d(n) { return o.d(n); }",
        ),
    ] {
        for walk in [true, false] {
            let fits = |depth: usize| {
                let mut doc = Document::new(limits);
                let mut context = ScriptContext::new(limits);
                context.tree_walking_only = walk;
                context
                    .eval_script(&mut doc, &format!("{source} d(1); d(1); d({depth});"))
                    .is_ok()
            };
            let (mut low, mut high) = (1, 20_000);
            while low + 1 < high {
                let middle = (low + high) / 2;
                if fits(middle) {
                    low = middle;
                } else {
                    high = middle;
                }
            }
            let how = if walk { "tree walker" } else { "bytecode" };
            println!("BENCH depth {name} ({how}): {low}");
        }
    }
}
