//! Tests of the garbage collector: what scripts can still reach survives a collection, what
//! they cannot is freed, and long-running pages stay inside the script heap.
use lumen_dom::Document;
use lumen_limits::ResourceLimits;

use crate::{ScriptContext, ScriptValue};

const SETUP: &str = r"
var keep = { name: 'kept', nested: { deep: [1, { x: 2 }] } };
function makeCounter() { var state = { n: 0 }; return function () { state.n += 1; return state.n; }; }
var counter = makeCounter(); counter();
var map = new Map(); map.set('k', { v: 'map value' }); map.extra = { v: 'map prop' };
var set = new Set(); set.add({ v: 'set value' });
class Point {
  constructor(x) { this.x = x; this.meta = { tag: 'pt' }; }
  double() { return this.x * 2; }
}
Point.make = function () { return new Point(5); };
var point = Point.make();
function Legacy() {}
Legacy.prototype.hello = function () { return 'hi ' + this.who; };
Legacy.config = { size: 3 };
Object.defineProperty(Legacy, 'stat', { get: function () { return { s: 'static' }; }, configurable: true });
var legacy = new Legacy(); legacy.who = 'there';
var bound = (function (a, b) { return this.base + a + b; }).bind({ base: 'b:' }, 'one');
var el = document.createElement('div'); el.expando = { e: 'expando' };
var listenerHits = [], timerResult = [], promiseResult = [], resolveLater;
(function () { var local = { msg: 'listener' }; el.addEventListener('ping', function () { listenerHits.push(local.msg); }); })();
(function () { var local = { msg: 'timer' }; setTimeout(function () { timerResult.push(local.msg); }, 10); })();
(function () {
  var local = { msg: 'promise' };
  new Promise(function (resolve) { resolveLater = resolve; }).then(function (v) { promiseResult.push(local.msg + v); });
})();
var garbage = 0;
for (var i = 0; i < 5000; i++) { var tmp = { i: i, s: 'x' + i, list: [i, i] }; garbage += tmp.i; }
";

const CHECK: &str = r"
[keep.nested.deep[1].x, counter(), map.get('k').v, Array.from(set)[0].v, point.double(),
 point.meta.tag, Point.make().x, legacy.hello(), Legacy.config.size, Legacy.stat.s,
 bound('two'), el.expando.e, map.extra.v, listenerHits.join(), timerResult.join(), promiseResult.join()].join('|')
";

fn collect(ctx: &mut ScriptContext, doc: &mut Document) -> crate::GcStats {
    ctx.collect_garbage(doc)
        .expect("no script is running between tasks")
}

#[test]
fn reachable_values_survive_collections() {
    let limits = ResourceLimits::browsing();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.eval_script(&mut doc, SETUP).unwrap();
    let stats = collect(&mut ctx, &mut doc);
    assert!(stats.objects_freed >= 5000, "{stats:?}");
    assert!(stats.heap_after < stats.heap_before, "{stats:?}");

    ctx.eval_script(
        &mut doc,
        "el.dispatchEvent(new Event('ping')); resolveLater('!');",
    )
    .unwrap();
    collect(&mut ctx, &mut doc);
    ctx.tick_timers(&mut doc, 20).unwrap();
    collect(&mut ctx, &mut doc);

    let value = ctx.eval_script(&mut doc, CHECK).unwrap();
    assert_eq!(
        value,
        ScriptValue::String(
            ("2|2|map value|set value|10|pt|5|hi there|3|static|b:onetwo|expando|map prop|listener|timer|promise!"
                .to_string()).into()
        )
    );
}

#[test]
fn long_running_pages_stay_inside_the_script_heap() {
    let limits = ResourceLimits::browsing();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.eval_script(
        &mut doc,
        "var kept = { total: 0 }; var big = 'x'.repeat(1000); \
         function churn() { for (var i = 0; i < 2000; i++) { \
             var o = { text: big + i, list: [i, big + i] }; kept.total += o.list[0] > -1 ? 1 : 0; } }",
    )
    .unwrap();
    // About 4 MB of garbage a task: 100 tasks pass the 128 MiB heap many times over.
    for _ in 0..100 {
        ctx.eval_script(&mut doc, "churn();").unwrap();
    }
    let value = ctx.eval_script(&mut doc, "String(kept.total)").unwrap();
    assert_eq!(value, ScriptValue::String("200000".into()));
    assert!(
        ctx.heap_bytes_used() < limits.max_script_heap_bytes / 4,
        "heap {} of {}",
        ctx.heap_bytes_used(),
        limits.max_script_heap_bytes
    );
}

fn small_heap() -> ResourceLimits {
    ResourceLimits {
        max_script_heap_bytes: 4 * 1024 * 1024,
        ..ResourceLimits::browsing()
    }
}

const CHURN: &str = "var big = 'x'.repeat(1000); var kept = 0; \
    function churn(n) { for (var i = 0; i < n; i++) { \
        var o = { text: big + i, list: [i, big + i] }; kept += o.list[0] > -1 ? 1 : 0; } }";

#[test]
fn one_task_that_drops_what_it_allocates_does_not_run_out_of_heap() {
    let limits = small_heap();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.eval_script(&mut doc, CHURN).unwrap();
    // About 5 MB of garbage in a single task, more than the 4 MiB heap.
    let value = ctx
        .eval_script(&mut doc, "churn(2500); String(kept)")
        .unwrap();
    assert_eq!(value, ScriptValue::String("2500".into()));
    assert!(ctx.heap_pressure_measurements() >= 1);
    assert!(ctx.heap_bytes_used() <= limits.max_script_heap_bytes);
}

#[test]
fn garbage_of_one_task_never_takes_more_than_one_more_heap() {
    let limits = small_heap();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.eval_script(&mut doc, CHURN).unwrap();
    // About 24 MB of garbage in one task: it stays allocated until the task ends, so the
    // task stops once garbage and live data together reach twice the heap limit.
    let err = ctx.eval_script(&mut doc, "churn(12000);").unwrap_err();
    assert_eq!(err.code, "SCRIPT_HEAP_BYTES", "{err:?}");
    // The collection before the next task frees that garbage, and the same work split into
    // smaller tasks passes.
    for _ in 0..6 {
        ctx.eval_script(&mut doc, "churn(2000);").unwrap();
    }
    assert!(ctx.heap_bytes_used() <= limits.max_script_heap_bytes);
}

#[test]
fn one_task_that_keeps_what_it_allocates_still_hits_the_heap_limit() {
    let limits = small_heap();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    let err = ctx
        .eval_script(
            &mut doc,
            "var big = 'x'.repeat(1000); var keep = []; \
             for (var i = 0; i < 20000; i++) { keep.push({ text: big + i }); }",
        )
        .unwrap_err();
    assert_eq!(err.code, "SCRIPT_HEAP_BYTES", "{err:?}");
    // A full heap is measured again only after it grew, not on every statement.
    assert!(
        ctx.heap_pressure_measurements() < 16,
        "{}",
        ctx.heap_pressure_measurements()
    );
}

#[test]
fn measuring_during_a_call_still_counts_what_its_callers_hold() {
    // Most of the heap grows inside `helper`, so the measurements run there, while the
    // array that really fills the heap lives in the scope of `outer`, its caller.
    let limits = small_heap();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    let err = ctx
        .eval_script(
            &mut doc,
            "var big = 'x'.repeat(1000); var huge = 'y'.repeat(20000); \
             function helper(i) { var scratch = { s: huge + i }; return scratch.s.length; } \
             function outer() { var mine = []; \
                 for (var i = 0; i < 20000; i++) { mine.push({ text: big + i }); helper(i); } } \
             outer();",
        )
        .unwrap_err();
    assert_eq!(err.code, "SCRIPT_HEAP_BYTES", "{err:?}");
}

#[test]
fn collections_wait_until_no_script_is_running() {
    let limits = ResourceLimits::browsing();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.eval_script(&mut doc, "var a = { b: { c: 'still here' } };")
        .unwrap();
    for _ in 0..3 {
        collect(&mut ctx, &mut doc);
    }
    let value = ctx.eval_script(&mut doc, "a.b.c").unwrap();
    assert_eq!(value, ScriptValue::String("still here".into()));
}

#[test]
fn unreachable_nodes_are_freed_and_reachable_ones_survive() {
    let limits = ResourceLimits::browsing();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    // Nodes the built-in library made for itself are not what this counts.
    ctx.eval_script(&mut doc, "1").unwrap();
    collect(&mut ctx, &mut doc);
    ctx.eval_script(
        &mut doc,
        r"
        var page = document.createElement('main'); document.appendChild(page);
        var kept = document.createElement('section');
        kept.appendChild(document.createTextNode('kept text')); kept.marker = { m: 'expando' };
        var hits = []; kept.addEventListener('ping', function () { hits.push('heard'); });
        var tpl = document.createElement('template'); tpl.innerHTML = '<b>in template</b>';
        page.appendChild(tpl);
        var shadowHost = document.createElement('div'); page.appendChild(shadowHost);
        shadowHost.attachShadow({ mode: 'open' }).innerHTML = '<i>shadow</i>';
        var removed = document.createElement('p'); removed.textContent = 'removed';
        page.appendChild(removed); page.removeChild(removed);
        for (var i = 0; i < 300; i++) {
          var junk = document.createElement('div');
          junk.appendChild(document.createElement('span')); junk.junkData = { i: i };
          junk.addEventListener('ping', function () {});
        }
        ",
    )
    .unwrap();
    let before = doc.live_node_count();
    let stats = collect(&mut ctx, &mut doc);
    // 300 junk trees of two nodes; the global `junk` still holds the last one.
    assert_eq!(stats.nodes_freed, 598, "{stats:?}");
    assert_eq!(doc.live_node_count(), before - stats.nodes_freed);

    let value = ctx
        .eval_script(
            &mut doc,
            r"
            page.appendChild(kept); kept.dispatchEvent(new Event('ping')); page.appendChild(removed);
            [kept.textContent, kept.marker.m, hits.join(), tpl.content.firstChild.textContent,
             shadowHost.shadowRoot.firstChild.textContent, removed.textContent,
             page.childNodes.length].join('|')
            ",
        )
        .unwrap();
    assert_eq!(
        value,
        ScriptValue::String("kept text|expando|heard|in template|shadow|removed|4".into())
    );
}

#[test]
fn pages_that_replace_their_nodes_stay_inside_the_node_limit() {
    let limits = ResourceLimits {
        max_dom_nodes: 2_000,
        ..ResourceLimits::browsing()
    };
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.eval_script(
        &mut doc,
        "var list = document.createElement('ul'); document.appendChild(list); \
         function render(n) { while (list.firstChild) list.removeChild(list.firstChild); \
             for (var i = 0; i < 200; i++) { var li = document.createElement('li'); \
                 li.textContent = n + ':' + i; list.appendChild(li); } }",
    )
    .unwrap();
    // Every render leaves 400 nodes behind: 50 renders are ten times the limit.
    for n in 0..50 {
        ctx.eval_script(&mut doc, &format!("render({n});")).unwrap();
    }
    let value = ctx
        .eval_script(
            &mut doc,
            "list.childNodes.length + ' ' + list.lastChild.textContent",
        )
        .unwrap();
    assert_eq!(value, ScriptValue::String("200 49:199".into()));
    assert!(doc.live_node_count() < 2_000);
}
