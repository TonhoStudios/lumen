#![forbid(unsafe_code)]

//! Safe, fuel- and memory-bounded embedded scripting layer for Lumen.
//!
//! Executes inline `<script>` blocks inside the untrusted content domain with zero `unsafe` code,
//! zero external dependencies, deterministic `BudgetCounter` fuel limits (`max_script_steps`),
//! recursion caps (`max_script_call_depth`), and heap budgets (`max_script_heap_bytes`).

mod array;
mod ast;
mod background_fetch;
mod bigint;
mod binary;
#[cfg(test)]
mod binary_tests;
mod binding_map;
mod bytecode;
#[cfg(test)]
mod bytecode_bench;
#[cfg(test)]
mod compat_tests;
mod computed_style;
#[cfg(test)]
mod conformance_tests;
mod date;
#[cfg(test)]
mod document_tests;
mod dom_api;
mod fast_hash;
pub mod forms;
#[cfg(test)]
mod gc_tests;
mod ident;
mod ident_chars;
pub mod identity;
#[cfg(test)]
mod interaction_tests;
mod js_string;
mod key_index;
mod lexer;
#[cfg(test)]
mod modern_syntax_tests;
mod numconv;
mod object;
mod object_pairs;
#[cfg(test)]
mod parallel_load_tests;
#[cfg(test)]
mod parse_probe;
mod parser;
mod regex_lite;
mod regex_unicode;
#[cfg(test)]
mod regression_tests;
#[cfg(test)]
mod runtime_builtins_tests;
mod scope;
mod suspend;
mod symbols;
mod text_eq;
mod url_api;
pub(crate) mod vm;
#[cfg(test)]
mod web_api_tests;

use lumen_dom::Document;
use lumen_error::LumenError;
use lumen_limits::ResourceLimits;

pub use array::JsArray;
pub use bigint::BigInt;
pub use binary::{Binary, BinaryKind, ElementKind};
pub use dom_api::cssom::REDIRECTED_SHEET_MARK;
pub use js_string::JsStr;
pub use object_pairs::ObjectPairs;
pub use vm::{
    ClickOutcome, CookieReadFn, CookieWriteFn, FetchResolver, FormSubmission, GcStats,
    ImageOutcome, PageLayout, PageNavigation, ScriptContext, ScriptEvent, ScriptEventKind,
    ScriptFetchKind, ScriptFetchRequest, ScriptFetchResponse, ScriptReferrer, ScriptValue,
};

/// Collects and executes all inline `<script>` elements in `doc` in document order under `limits`.
///
/// Any script syntax, runtime, or budget error is captured non-fatally into the returned warnings
/// vector without crashing the host or aborting subsequent `<script>` blocks (unless cumulative
/// `max_script_bytes` is reached).
pub fn execute_document_scripts(
    doc: &mut Document,
    limits: &ResourceLimits,
) -> (ScriptContext, Vec<LumenError>) {
    let scripts = doc.collect_script_texts();
    let mut ctx = ScriptContext::new(*limits);
    if scripts.is_empty() {
        let warnings = ctx.finish_document(doc);
        return (ctx, warnings);
    }
    let mut warnings = Vec::new();
    for source in scripts {
        if let Err(err) = ctx.eval_script(doc, &source) {
            warnings.push(err);
        }
    }
    warnings.extend(ctx.finish_document(doc));
    if ctx.pending_timer_count() > 0 {
        if let Err(err) = ctx.tick_timers(doc, 0) {
            warnings.push(err);
        }
    }
    (ctx, warnings)
}

#[cfg(test)]
mod tests {
    use lumen_error::{ErrorTier, ScopedThreadLogDir, Subsystem};
    use lumen_limits::LimitKind;

    use super::*;

    fn build_sample_doc(limits: ResourceLimits) -> Document {
        let mut doc = Document::new(limits);
        let root = doc.root();
        let html = doc.create_element("html", &[]).unwrap();
        let body = doc.create_element("body", &[]).unwrap();
        let title_div = doc
            .create_element("div", &[("id", "hero"), ("class", "banner")])
            .unwrap();
        let txt = doc.create_text("Initial").unwrap();
        let tile1 = doc.create_element("div", &[("class", "tile")]).unwrap();
        let tile2 = doc.create_element("div", &[("class", "tile")]).unwrap();
        let container = doc.create_element("section", &[("id", "box")]).unwrap();
        let btn = doc.create_element("button", &[("id", "btn")]).unwrap();

        doc.append_child(root, html).unwrap();
        doc.append_child(html, body).unwrap();
        doc.append_child(body, title_div).unwrap();
        doc.append_child(title_div, txt).unwrap();
        doc.append_child(body, tile1).unwrap();
        doc.append_child(body, tile2).unwrap();
        doc.append_child(body, container).unwrap();
        doc.append_child(body, btn).unwrap();
        doc
    }

    #[test]
    fn mutations_follow_shared_plain_objects_across_functions() {
        let _log_scope = ScopedThreadLogDir::new_temp("shared_script_objects");
        let limits = ResourceLimits::default();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let value = ctx
            .eval_script(
                &mut doc,
                r#"
            const registry = {};
            (function(scope) {
                scope.register = function(value) { this.registered = value; };
                scope = { registered: 99 };
            })(registry);

            const alias = registry;
            alias.register(42);
            (function(scope) {
                scope["extra"] = true;
                scope.container = JSON.parse('{"nested":{"value":7}}');
            })(registry);
            const nestedAlias = [registry.container.nested][0];
            nestedAlias.value += 1;
            const before = Object.keys(registry).join(",");
            Object.defineProperty(alias, "defined", {value: 5, configurable: true});
            const assigned = Object.assign(alias, {copied: 4});
            delete assigned["extra"];
            delete alias.defined;
            const {...snapshot} = assigned;
            const descriptor = Object.getOwnPropertyDescriptor(registry, "copied");
            const returned = (function() { return registry; })();
            registry === alias && registry === assigned && registry === returned
                && registry !== snapshot && registry !== {}
                && registry instanceof Object
                && before === "register,registered,extra,container"
                && registry.registered === 42 && registry.copied === 4
                && descriptor.value === 4
                && !( "extra" in registry ) && !registry.hasOwnProperty("defined")
                && Object.prototype.hasOwnProperty.call(registry, "registered")
                && JSON.stringify(snapshot.container) === '{"nested":{"value":8}}';
        "#,
            )
            .expect("object aliases see writes and deletes");
        assert_eq!(value, ScriptValue::Bool(true));
    }

    #[test]
    fn shared_objects_keep_history_snapshots_independent_and_bounded() {
        let _log_scope = ScopedThreadLogDir::new_temp("shared_object_history");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        ctx.set_location_href("https://example.test/");
        let value = ctx
            .eval_script(
                &mut doc,
                r#"
            const state = { nested: { value: 1 } };
            history.replaceState(state, "", "/snapshot");
            state.nested.value = 2;
            history.state.nested.value;
        "#,
            )
            .expect("history copies shared plain objects");
        assert_eq!(value, ScriptValue::Number(1.0));

        let error = ctx
            .eval_script(
                &mut doc,
                r#"
            const cycle = {};
            cycle.self = cycle;
            history.replaceState(cycle, "", "/circular");
        "#,
            )
            .expect_err("history does not recurse unboundedly");
        assert_eq!(error.code, LimitKind::JsonDepth.as_str());
        assert_eq!(ctx.location_href(), "https://example.test/snapshot");
        assert_eq!(
            ctx.eval_script(&mut doc, "JSON.stringify(cycle)")
                .unwrap_err()
                .code,
            "SCRIPT_TYPE_ERROR"
        );
    }

    #[test]
    fn evaluates_expressions_control_flow_functions_arrays_and_objects() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_basics");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);

        let val = ctx
            .eval_script(
                &mut doc,
                r#"
                function fib(n) {
                    if (n <= 1) return n;
                    return fib(n - 1) + fib(n - 2);
                }
                let arr = [1, 2, 3];
                arr.push(4);
                let sum = 0;
                for (let x of arr) {
                    sum += x;
                }
                const obj = { score: fib(6) + sum };
                let label = `Total=${obj.score}`;
                console.log("ok", label);
                label;
                "#,
            )
            .expect("eval script basics");
        assert_eq!(val, ScriptValue::String("Total=18".into()));
        assert_eq!(ctx.console_logs(), &["ok Total=18".to_string()]);
    }

    #[test]
    fn escaped_markup_and_unicode_literals_decode_before_dom_insertion() {
        let _logs = ScopedThreadLogDir::new_temp("escaped_markup");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let result = ctx
            .eval_script(
                &mut doc,
                r#"
            const box = document.getElementById("box");
            box.innerHTML = "\x3cspan\x3e\u00E9\x3c/span\x3e";
            box.querySelector("span").textContent === "é" &&
                "\ud83d\ude80" === "\u{1F680}" && `\x41` === "A";
        "#,
            )
            .unwrap();
        assert_eq!(result, ScriptValue::Bool(true));
        for invalid in [r#""\xG0""#, r#""\u{}""#, r#""\u{110000}""#, r#""\u12é""#] {
            assert_eq!(
                ctx.eval_script(&mut doc, invalid).unwrap_err().code,
                "SCRIPT_SYNTAX_ERROR"
            );
        }
    }

    #[test]
    fn regex_results_keep_capture_numbers_and_rollback_failed_alternatives() {
        let _logs = ScopedThreadLogDir::new_temp("regex_captures");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let result = ctx
            .eval_script(
                &mut doc,
                r#"
            const hits = /(?:(a)b|(a)(c))/.exec("ac");
            const repeated = "abb".match(/(a)(b)+b/);
            const lazy = /(x)+?y/.exec("xxy");
            hits.length === 4 && hits[0] === "ac" && hits[1] === undefined &&
                hits[2] === "a" && hits[3] === "c" && repeated[2] === "b" &&
                lazy[0] === "xxy" && lazy[1] === "x" && /no/.exec("yes") === null &&
                "aab".match(/(a)/g).length === 2;
        "#,
            )
            .unwrap();
        assert_eq!(result, ScriptValue::Bool(true));
    }

    #[test]
    fn intervals_share_timer_limits_and_can_cancel_themselves() {
        let _logs = ScopedThreadLogDir::new_temp("intervals");
        let mut limits = ResourceLimits::strict_for_tests();
        limits.max_pending_timers = 1;
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        ctx.eval_script(
            &mut doc,
            r#"
            let total = 0;
            const id = window.setInterval(function(n) {
                total += n;
                if (total === 4) clearInterval(id);
            }, 5, 2);
        "#,
        )
        .unwrap();
        assert!(ctx
            .eval_script(&mut doc, "setTimeout(function(){}, 0)")
            .is_err());
        assert_eq!(ctx.tick_timers(&mut doc, 4).unwrap(), 0);
        assert_eq!(ctx.tick_timers(&mut doc, 1).unwrap(), 1);
        assert_eq!(ctx.tick_timers(&mut doc, 50).unwrap(), 1);
        assert_eq!(ctx.pending_timer_count(), 0);
        assert_eq!(
            ctx.eval_script(&mut doc, "total").unwrap(),
            ScriptValue::Number(4.0)
        );
        ctx.eval_script(&mut doc, "const zero = setInterval(function(){}, 0);")
            .unwrap();
        assert_eq!(ctx.tick_timers(&mut doc, 0).unwrap(), 0);
        assert_eq!(ctx.tick_timers(&mut doc, 1).unwrap(), 1);
        ctx.eval_script(&mut doc, "window.clearInterval(zero);")
            .unwrap();
        assert_eq!(ctx.pending_timer_count(), 0);
        assert!(ctx.eval_script(&mut doc, "setInterval(null, 10)").is_err());
    }

    #[test]
    fn date_getters_work_as_methods_and_extracted_functions() {
        let _logs = ScopedThreadLogDir::new_temp("date_fields");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let result = ctx
            .eval_script(
                &mut doc,
                r#"
            const before = new Date(-1);
            const leap = new Date(951782400000);
            const hours = before.getHours;
            typeof hours === "function" && hours.call(before) === 23 &&
                before.getUTCMinutes() === 59 && before.getSeconds() === 59 &&
                before.getMilliseconds() === 999 && before.getDay() === 3 &&
                before.getMonth() === 11 && before.getFullYear() === 1969 &&
                leap.getUTCDate() === 29 && leap.getMonth() === 1 &&
                leap.getUTCFullYear() === 2000 && leap.getTimezoneOffset() === 0;
        "#,
            )
            .unwrap();
        assert_eq!(result, ScriptValue::Bool(true));
        assert!(ctx.eval_script(&mut doc, "hours.call({})").is_err());
    }

    #[test]
    fn new_on_bound_functions_constructs_the_original_target() {
        let _logs = ScopedThreadLogDir::new_temp("bound_constructor");
        let mut limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let value = ctx
            .eval_script(
                &mut doc,
                r#"
            function Service(a, b, c) { this.result = a * 100 + b * 10 + c; }
            Service.prototype.start = function() { return this.result; };
            const other = {result: 7};
            const Base = Function.prototype.bind.apply(Service, [other, 1]);
            const Configured = Base.bind(null, 2);
            const service = new Configured(3);
            service instanceof Service && service.start() === 123 && other.result === 7;
        "#,
            )
            .unwrap();
        assert_eq!(value, ScriptValue::Bool(true));
        limits.max_script_call_depth = 16;
        let mut limited = ScriptContext::new(limits);
        let error = limited
            .eval_script(
                &mut doc,
                r#"
            let C = function() {};
            for (let i = 0; i < 20; i++) C = C.bind(null);
            new C();
        "#,
            )
            .unwrap_err();
        assert_eq!(error.code, "SCRIPT_CALL_DEPTH");
    }

    #[test]
    fn nested_index_writes_persist_and_budget_sparse_growth() {
        let _logs = ScopedThreadLogDir::new_temp("indexed_queues");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let value = ctx.eval_script(&mut doc, r#"
            const state = {queues: []};
            let count = 0;
            function key() { count++; return "queues"; }
            state[key()][2] = [];
            state.queues[2].push(9);
            state.queues[2][0] += 1;
            count === 1 && state.queues.length === 3 && state.queues[0] === undefined && state.queues[2][0] === 10;
        "#).unwrap();
        assert_eq!(value, ScriptValue::Bool(true));
        let error = ctx
            .eval_script(&mut doc, "state.queues[1000000000] = 1;")
            .unwrap_err();
        assert_eq!(error.code, "SCRIPT_HEAP_BYTES");
    }

    #[test]
    fn computed_calls_keep_the_receiver_and_evaluate_keys_once() {
        let _logs = ScopedThreadLogDir::new_temp("computed_calls");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let value = ctx
            .eval_script(
                &mut doc,
                r#"
            let order = "";
            const obj = { base: 4, add: function(x) { return this.base + x; } };
            function target() { order += "t"; return obj; }
            function key() { order += "k"; return "add"; }
            function arg() { order += "a"; return 3; }
            const sum = target()[key()](arg());
            const list = [function() { return this.length; }];
            list["push"](9);
            sum === 7 && order === "tka" && list[0]() === 2 &&
                document["getElementById"]("hero")["getAttribute"]("id") === "hero";
        "#,
            )
            .unwrap();
        assert_eq!(value, ScriptValue::Bool(true));
        assert!(ctx.eval_script(&mut doc, "list[1]()").is_err());
    }

    #[test]
    fn saved_intrinsics_and_array_like_mapping() {
        let _logs = ScopedThreadLogDir::new_temp("saved_intrinsics");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let value = ctx.eval_script(&mut doc, r#"
            const original = Array.from;
            Array.from = function(source, mapper, receiver) {
                return original(source, mapper, receiver);
            };
            const source = { "0": 5, "1": 2, length: 2 };
            function map(v, i) { return this.base + v + i; }
            const result = Array.from(source, map, {base: 10});
            Object.keys = Object.keys;
            Number.isFinite = Number.isFinite;
            result.join(",") === "15,13" && Object.keys({x: 5}).length === 1 &&
                Number.isFinite(3) && original("ab", function(c) { return c.toUpperCase(); }).join("") === "AB";
        "#).unwrap();
        assert_eq!(value, ScriptValue::Bool(true));
        for invalid in [
            "Array.from(null)",
            "Array.from([], 1)",
            "Array.from({length: 1e30})",
        ] {
            assert!(ctx.eval_script(&mut doc, invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn selectors_follow_detached_subtrees_and_keep_document_order() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_detached_selectors");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let result = ctx
            .eval_script(
                &mut doc,
                r#"
                const panel = document.createElement("section");
                panel.classList.add("tile");
                const first = document.createElement("span");
                first.classList.add("tile");
                const second = document.createElement("span");
                second.classList.add("tile");
                panel.appendChild(first);
                panel.appendChild(second);
                const items = panel.querySelectorAll(".tile, span");
                const detached = panel.querySelector(".tile") === first &&
                    items.length === 2 && items[0] === first && items[1] === second &&
                    first.matches("section > span") && first.closest("section") === panel &&
                    first.closest(".tile") === first && first.closest("body") === null &&
                    panel.querySelector("section") === null;
                document.getElementById("box").appendChild(panel);
                detached && panel.querySelector(".tile") === first &&
                    panel.querySelectorAll(".tile").length === 2;
            "#,
            )
            .expect("query detached and attached elements");
        assert_eq!(result, ScriptValue::Bool(true));
    }

    #[test]
    fn element_selectors_enforce_the_selector_list_budget() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_element_selector_limits");
        let mut limits = ResourceLimits::strict_for_tests();
        limits.max_selectors_per_rule = 1;
        let mut doc = build_sample_doc(limits);
        for method in ["matches", "closest", "querySelector", "querySelectorAll"] {
            let mut ctx = ScriptContext::new(limits);
            let script = format!("document.createElement('span').{method}('div,span');");
            assert!(ctx.eval_script(&mut doc, &script).is_err(), "{method}");
        }
    }

    #[test]
    fn supports_dom_queries_classlist_inline_styles_and_event_bubbling() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_dom_events");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);

        ctx.eval_script(
            &mut doc,
            r###"
            const hero = document.getElementById("hero");
            hero.textContent = "Updated Title";
            hero.style.backgroundColor = "#0284c7";
            hero.classList.remove("banner");
            hero.classList.add("ready");
            hero.classList.toggle("active");

            const tiles = document.querySelectorAll(".tile");
            for (let t of tiles) {
                t.setAttribute("data-active", "yes");
                t.style.backgroundColor = "#16a34a";
            }

            const chip = document.createElement("span");
            chip.id = "chip";
            chip.textContent = "Child";
            document.getElementById("box").appendChild(chip);

            let clicks = 0;
            const btn = document.querySelector("#btn");
            btn.addEventListener("click", (ev) => {
                clicks++;
                ev.preventDefault();
                hero.textContent = `Clicks:${clicks}`;
            });
            "###,
        )
        .expect("eval dom mutations");

        let hero_id = doc.get_element_by_id("hero").expect("hero");
        assert_eq!(doc.text_content(hero_id), "Updated Title");
        assert_eq!(
            doc.get_inline_style_property(hero_id, "background-color")
                .as_deref(),
            Some("#0284c7")
        );
        assert!(!doc.has_class(hero_id, "banner"));
        assert!(doc.has_class(hero_id, "ready"));
        assert!(doc.has_class(hero_id, "active"));
        assert!(doc.get_element_by_id("chip").is_some());

        let btn_id = doc.get_element_by_id("btn").expect("btn");
        let prevented = ctx
            .dispatch_event(
                &mut doc,
                &ScriptEvent {
                    kind: ScriptEventKind::Click,
                    target: btn_id,
                    key: None,
                    value: None,
                },
            )
            .expect("dispatch click 1");
        assert!(prevented);
        assert_eq!(doc.text_content(hero_id), "Clicks:1");

        let _ = ctx
            .dispatch_event(
                &mut doc,
                &ScriptEvent {
                    kind: ScriptEventKind::Click,
                    target: btn_id,
                    key: None,
                    value: None,
                },
            )
            .expect("dispatch click 2");
        assert_eq!(doc.text_content(hero_id), "Clicks:2");
    }

    #[test]
    fn enforces_step_depth_heap_and_byte_budgets_fail_closed() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_limits");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);

        // 1. Infinite loop hits SCRIPT_STEPS without hanging.
        let mut ctx = ScriptContext::new(limits);
        let err_loop = ctx
            .eval_script(&mut doc, "while (true) {}")
            .expect_err("infinite loop must terminate on SCRIPT_STEPS");
        assert_eq!(err_loop.tier, ErrorTier::Medium);
        assert_eq!(err_loop.subsystem, Subsystem::Script);
        assert_eq!(err_loop.code, LimitKind::ScriptSteps.as_str());

        // 1b. With a time limit, a loop that would outlast the step ceiling stops on time,
        // and neither `catch` nor `finally` runs.
        let mut timed = limits;
        timed.max_script_steps = usize::MAX;
        timed.max_script_task_ms = 50;
        let mut ctx_timed = ScriptContext::new(timed);
        let started = std::time::Instant::now();
        let err_time = ctx_timed
            .eval_script(
                &mut doc,
                "var ran = ''; try { while (true) {} } catch (e) { ran = 'catch'; } finally { ran += 'finally'; }",
            )
            .expect_err("an endless loop must stop on SCRIPT_TIME");
        assert_eq!(err_time.code, LimitKind::ScriptTime.as_str());
        assert_eq!(err_time.tier, ErrorTier::Medium);
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        assert_eq!(
            ctx_timed.eval_script(&mut doc, "ran").expect("read ran"),
            ScriptValue::String("".into())
        );

        // 2. Infinite recursion hits SCRIPT_CALL_DEPTH without stack overflow.
        let mut ctx_rec = ScriptContext::new(limits);
        let err_rec = ctx_rec
            .eval_script(&mut doc, "function f() { return f(); } f();")
            .expect_err("infinite recursion must fail on SCRIPT_CALL_DEPTH");
        assert_eq!(err_rec.code, LimitKind::ScriptCallDepth.as_str());

        // 3. String growth bomb hits SCRIPT_HEAP_BYTES.
        let mut ctx_mem = ScriptContext::new(limits);
        let err_mem = ctx_mem
            .eval_script(
                &mut doc,
                "let s = '0123456789abcdef'; while (true) { s = s + s; }",
            )
            .expect_err("memory bomb must hit SCRIPT_HEAP_BYTES");
        assert_eq!(err_mem.code, LimitKind::ScriptHeapBytes.as_str());

        // 4. Oversized script source hits SCRIPT_BYTES before lexing.
        let mut ctx_bytes = ScriptContext::new(limits);
        let big = "let x = 1;".repeat(4000);
        let err_bytes = ctx_bytes
            .eval_script(&mut doc, &big)
            .expect_err("oversized script must fail on SCRIPT_BYTES");
        assert_eq!(err_bytes.code, LimitKind::ScriptBytes.as_str());
    }

    #[test]
    fn schedules_and_bounds_set_timeout_and_request_animation_frame() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_timers");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);

        ctx.eval_script(
            &mut doc,
            r##"
            const hero = document.getElementById("hero");
            let order = [];
            const idCancel = setTimeout(() => { order.push("canceled"); }, 5);
            clearTimeout(idCancel);
            setTimeout(() => {
                order.push("t0");
                hero.textContent = "T0";
            }, 0);
            requestAnimationFrame((ts) => {
                order.push(`raf:${ts}`);
                hero.style.setProperty("--bg", "#16a34a");
            });
            setTimeout((suffix) => {
                order.push(`t30:${suffix}`);
                hero.textContent = "T30";
            }, 30, "ok");
            "##,
        )
        .expect("schedule timers");

        assert_eq!(ctx.pending_timer_count(), 3);
        assert_eq!(ctx.tick_timers(&mut doc, 0).expect("tick 0ms"), 1);
        assert_eq!(
            doc.text_content(doc.get_element_by_id("hero").unwrap()),
            "T0"
        );
        assert_eq!(ctx.pending_timer_count(), 2);

        assert_eq!(ctx.tick_timers(&mut doc, 16).expect("tick 16ms"), 1);
        assert_eq!(
            doc.get_inline_style_property(doc.get_element_by_id("hero").unwrap(), "--bg")
                .as_deref(),
            Some("#16a34a")
        );
        assert_eq!(ctx.pending_timer_count(), 1);

        assert_eq!(ctx.tick_timers(&mut doc, 20).expect("tick 36ms"), 1);
        assert_eq!(
            doc.text_content(doc.get_element_by_id("hero").unwrap()),
            "T30"
        );
        assert_eq!(ctx.pending_timer_count(), 0);
        let joined = ctx
            .eval_script(&mut doc, "order.join(',')")
            .expect("read order");
        assert_eq!(joined, ScriptValue::String("t0,raf:16,t30:ok".into()));

        // Exceeding max_pending_timers fails closed with PENDING_TIMERS.
        let mut capped_ctx = ScriptContext::new(limits);
        let err = capped_ctx
            .eval_script(
                &mut doc,
                "for (let i = 0; i <= 40; i++) { setTimeout(() => {}, 10); }",
            )
            .expect_err("must reject excess pending timers");
        assert_eq!(err.tier, ErrorTier::Medium);
        assert_eq!(err.subsystem, Subsystem::Script);
        assert_eq!(err.code, LimitKind::PendingTimers.as_str());
    }

    #[test]
    fn supports_canvas_2d_math_json_limits_and_bounded_fetch() {
        let log_guard = ScopedThreadLogDir::new_temp("m8_script_canvas_json_fetch");
        let limits = ResourceLimits::default();
        let mut doc = Document::new(limits);
        let root = doc.root();
        let html = doc.create_element("html", &[]).unwrap();
        let body = doc.create_element("body", &[]).unwrap();
        let canvas = doc
            .create_element(
                "canvas",
                &[("id", "chart"), ("width", "80"), ("height", "40")],
            )
            .unwrap();
        let out = doc.create_element("div", &[("id", "out")]).unwrap();
        doc.append_child(root, html).unwrap();
        doc.append_child(html, body).unwrap();
        doc.append_child(body, canvas).unwrap();
        doc.append_child(body, out).unwrap();

        let mut ctx = ScriptContext::new(limits);
        ctx.register_fetch_response("/api/metrics.json", 200, "{\"ok\":true,\"bars\":[12,24]}")
            .unwrap();

        ctx.eval_script(
            &mut doc,
            r##"
            const c = document.getElementById("chart");
            const g = c.getContext("2d");
            g.fillStyle = "#102030";
            g.fillRect(0, 0, 80, 40);
            g.clearRect(10, 10, 8, 8);
            g.strokeStyle = "rgb(255, 255, 255)";
            g.strokeRect(2, 2, 76, 36);
            g.beginPath();
            g.arc(40, 20, 8, 0, Math.PI * 2);
            g.fillStyle = "#e74c3c";
            g.fill();
            g.fillStyle = "#ffffff";
            g.fillText("OK", 8, 28);

            const calc = Math.round(Math.sqrt(144) + Math.pow(2, 3));
            let fetchedData = "";
            const data = fetch("data:application/json,%7B%22n%22%3A7%7D").then(async (r) => {
                const parsed = await r.json();
                fetchedData = String(parsed.n) + ":" + String(calc) + ":" + r.headers.get("content-type");
            });

            let fetchedCb = "";
            const metrics = fetch("/api/metrics.json").then(async (r) => {
                if (r.ok && r.status === 200) {
                    const m = await r.json();
                    fetchedCb = JSON.stringify({ len: m.bars.length, ok: m.ok });
                }
            });

            let denied = "";
            const refused = fetch("file:///etc/passwd").catch((err) => {
                denied = err;
            });

            Promise.all([data, metrics, refused]).then(() => {
                document.getElementById("out").textContent = fetchedData + "|" + fetchedCb + "|" + denied;
            });
            "##,
        )
        .expect("canvas, math, json and fetch script must succeed");

        let out_text = doc.text_content(out);
        assert!(
            out_text.starts_with("7:20:application/json|{\"len\":2,\"ok\":true}|TypeError: Failed to fetch: FETCH_ORIGIN_DENIED"),
            "unexpected output text: {out_text}"
        );
        let surface = doc
            .canvas_surface(canvas)
            .expect("canvas surface should be allocated");
        assert_eq!(surface.width, 80);
        assert_eq!(surface.height, 40);
        assert!(
            surface
                .rgba_pixels
                .as_chunks::<4>()
                .0
                .iter()
                .any(|px| px[3] > 0),
            "canvas should contain non-transparent drawn pixels"
        );
        // Spot check clearRect hole at (14, 14) is cleared to transparent black.
        let hole_off = (14 * 80 + 14) * 4;
        assert_eq!(&surface.rgba_pixels[hole_off..hole_off + 4], &[0, 0, 0, 0]);
        // Spot check center of red arc circle at (40, 20).
        let center_off = (20 * 80 + 40) * 4;
        assert_eq!(surface.rgba_pixels[center_off], 0xe7);

        let medium_log = std::fs::read_to_string(log_guard.path().join("medium.jsonl"))
            .expect("FETCH_ORIGIN_DENIED should be recorded in medium.jsonl");
        assert!(medium_log.contains("FETCH_ORIGIN_DENIED"));

        // Enforce JSON depth limit cleanly.
        let mut tight = ResourceLimits::strict_for_tests();
        tight.max_json_depth = 3;
        let mut tight_doc = Document::new(tight);
        let mut tight_ctx = ScriptContext::new(tight);
        let json_err = tight_ctx
            .eval_script(&mut tight_doc, "JSON.parse('[[[[1]]]]');")
            .expect_err("deep JSON must exceed max_json_depth");
        assert_eq!(json_err.code, LimitKind::JsonDepth.as_str());
    }

    #[test]
    fn supports_web_storage_origin_isolation_dataset_and_dom_geometry() {
        let log_guard = ScopedThreadLogDir::new_temp("m9_script_storage_dataset_geometry");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let root = doc.root();
        let html = doc.create_element("html", &[]).unwrap();
        let body = doc.create_element("body", &[]).unwrap();
        let container = doc.create_element("section", &[("id", "wrap")]).unwrap();
        let txt = doc.create_text("ignored text").unwrap();
        let first_child = doc
            .create_element(
                "div",
                &[
                    ("id", "first"),
                    ("style", "left: 10px; top: 20px; width: 50px; height: 30px"),
                    ("data-user-id", "u-7"),
                ],
            )
            .unwrap();
        let comment = doc.create_comment("ignored comment").unwrap();
        let last_child = doc.create_element("span", &[("id", "last")]).unwrap();
        let empty = doc.create_element("div", &[("id", "empty")]).unwrap();

        doc.append_child(root, html).unwrap();
        doc.append_child(html, body).unwrap();
        doc.append_child(body, container).unwrap();
        doc.append_child(container, txt).unwrap();
        doc.append_child(container, first_child).unwrap();
        doc.append_child(container, comment).unwrap();
        doc.append_child(container, last_child).unwrap();
        doc.append_child(body, empty).unwrap();

        let mut ctx = ScriptContext::new(limits);
        assert_eq!(ctx.origin(), "local://document");
        ctx.set_origin("https://a.example");
        assert_eq!(ctx.origin(), "https://a.example");

        let a_res = ctx
            .eval_script(
                &mut doc,
                r#"
                localStorage.setItem("theme", "dark");
                localStorage.setItem("count", 42);
                localStorage.setItem("theme", "light");
                sessionStorage.setItem("token", "sess-a");
                const k0 = localStorage.key(0);
                const k1 = localStorage.key(1);
                const kNeg = localStorage.key(-1);
                const kOut = localStorage.key(99);
                const kNan = localStorage.key("abc");
                const missing = localStorage.getItem("missing");
                localStorage.removeItem("count");
                [
                    localStorage.length,
                    localStorage.getItem("theme"),
                    localStorage.getItem("count"),
                    k0,
                    k1,
                    kNeg,
                    kOut,
                    kNan,
                    missing,
                    sessionStorage.length,
                    sessionStorage.getItem("token")
                ];
                "#,
            )
            .expect("origin A storage operations");
        assert_eq!(
            a_res,
            ScriptValue::Array(JsArray::from(vec![
                ScriptValue::Number(1.0),
                ScriptValue::String("light".into()),
                ScriptValue::Null,
                ScriptValue::String("theme".into()),
                ScriptValue::String("count".into()),
                ScriptValue::Null,
                ScriptValue::Null,
                ScriptValue::Null,
                ScriptValue::Null,
                ScriptValue::Number(1.0),
                ScriptValue::String("sess-a".into()),
            ]))
        );

        // Origin B must be completely isolated from origin A.
        ctx.set_origin("https://b.example");
        let b_res = ctx
            .eval_script(
                &mut doc,
                r#"
                const beforeLen = localStorage.length;
                const beforeTheme = localStorage.getItem("theme");
                const beforeSess = sessionStorage.length;
                localStorage.setItem("theme", "b-dark");
                sessionStorage.setItem("s", "b");
                sessionStorage.clear();
                [beforeLen, beforeTheme, beforeSess, localStorage.getItem("theme"), sessionStorage.length];
                "#,
            )
            .expect("origin B storage operations");
        assert_eq!(
            b_res,
            ScriptValue::Array(JsArray::from(vec![
                ScriptValue::Number(0.0),
                ScriptValue::Null,
                ScriptValue::Number(0.0),
                ScriptValue::String("b-dark".into()),
                ScriptValue::Number(0.0),
            ]))
        );

        // Snapshot persistence preserves localStorage across contexts without leaking sessionStorage.
        let snapshot = ctx.local_storage_snapshot();
        let mut restored = ScriptContext::new(limits);
        restored.set_local_storage_snapshot(snapshot);
        restored.set_origin("https://a.example");
        let restored_a = restored
            .eval_script(
                &mut doc,
                "[localStorage.getItem('theme'), sessionStorage.getItem('token')]",
            )
            .expect("restored origin A");
        assert_eq!(
            restored_a,
            ScriptValue::Array(JsArray::from(vec![
                ScriptValue::String("light".into()),
                ScriptValue::Null,
            ]))
        );
        restored.set_origin("https://b.example");
        assert_eq!(
            restored
                .eval_script(&mut doc, "localStorage.getItem('theme')")
                .expect("restored origin B"),
            ScriptValue::String("b-dark".into())
        );

        // Fail-closed StorageEntries limit.
        let mut tight_entries = limits;
        tight_entries.max_storage_entries = 2;
        let mut entries_ctx = ScriptContext::new(tight_entries);
        entries_ctx
            .eval_script(
                &mut doc,
                "localStorage.setItem('a', '1'); localStorage.setItem('b', '2'); localStorage.setItem('a', 'updated');",
            )
            .expect("updating existing key within max_storage_entries must succeed");
        let entries_err = entries_ctx
            .eval_script(&mut doc, "localStorage.setItem('c', '3');")
            .expect_err("exceeding max_storage_entries must fail closed");
        assert_eq!(entries_err.tier, ErrorTier::Medium);
        assert_eq!(entries_err.subsystem, Subsystem::Script);
        assert_eq!(entries_err.code, LimitKind::StorageEntries.as_str());

        // Fail-closed StorageBytes limit.
        let mut tight_bytes = limits;
        tight_bytes.max_storage_bytes = 16;
        let mut bytes_ctx = ScriptContext::new(tight_bytes);
        bytes_ctx
            .eval_script(&mut doc, "sessionStorage.setItem('a', '12345');")
            .expect("6 bytes fits within 16 byte cap");
        let bytes_err = bytes_ctx
            .eval_script(&mut doc, "sessionStorage.setItem('b', '1234567890');")
            .expect_err("17 cumulative bytes must exceed max_storage_bytes");
        assert_eq!(bytes_err.tier, ErrorTier::Medium);
        assert_eq!(bytes_err.subsystem, Subsystem::Script);
        assert_eq!(bytes_err.code, LimitKind::StorageBytes.as_str());

        let medium_log = std::fs::read_to_string(log_guard.path().join("medium.jsonl"))
            .expect("storage limit breaches must be recorded in medium.jsonl");
        assert!(medium_log.contains("STORAGE_ENTRIES"));
        assert!(medium_log.contains("STORAGE_BYTES"));

        // dataset, tree traversal, and getBoundingClientRect() (estimated + laid-out).
        ctx.clear_dom_mutated();
        let dom_res = ctx
            .eval_script(
                &mut doc,
                r#"
                const wrap = document.getElementById("wrap");
                const first = document.getElementById("first");
                const last = document.getElementById("last");
                const empty = document.getElementById("empty");
                const html = document.documentElement;

                const initialUser = first.dataset.userId;
                const missingData = first.dataset.notSet;
                first.dataset.camelCase = "hello";
                first.dataset.UpperFirst = "ok";
                first.dataset["bracketProp"] = "yes";

                const rect = first.getBoundingClientRect();
                [
                    initialUser,
                    missingData,
                    first.dataset.camelCase,
                    wrap.children.length,
                    wrap.firstElementChild === first,
                    wrap.lastElementChild === last,
                    first.parentElement === wrap,
                    empty.firstElementChild,
                    empty.lastElementChild,
                    html.parentElement,
                    rect.x,
                    rect.y,
                    rect.width,
                    rect.height,
                    rect.top,
                    rect.left,
                    rect.right,
                    rect.bottom
                ];
                "#,
            )
            .expect("dataset, traversal, and estimated rect");
        assert!(ctx.dom_mutated());
        assert_eq!(
            doc.get_attribute(first_child, "data-camel-case"),
            Some("hello")
        );
        assert_eq!(
            doc.get_attribute(first_child, "data-upper-first"),
            Some("ok")
        );
        assert_eq!(
            doc.get_attribute(first_child, "data-bracket-prop"),
            Some("yes")
        );
        assert_eq!(
            dom_res,
            ScriptValue::Array(JsArray::from(vec![
                ScriptValue::String("u-7".into()),
                ScriptValue::Undefined,
                ScriptValue::String("hello".into()),
                ScriptValue::Number(2.0),
                ScriptValue::Bool(true),
                ScriptValue::Bool(true),
                ScriptValue::Bool(true),
                ScriptValue::Null,
                ScriptValue::Null,
                ScriptValue::Null,
                ScriptValue::Number(10.0),
                ScriptValue::Number(20.0),
                ScriptValue::Number(50.0),
                ScriptValue::Number(30.0),
                ScriptValue::Number(20.0),
                ScriptValue::Number(10.0),
                ScriptValue::Number(60.0),
                ScriptValue::Number(50.0),
            ]))
        );

        doc.set_layout_rect(first_child, 100.0, 200.0, 120.0, 45.0);
        let laid_out = ctx
            .eval_script(
                &mut doc,
                r#"
                const r = document.getElementById("first").getBoundingClientRect();
                [r.x, r.y, r.width, r.height, r.top, r.left, r.right, r.bottom];
                "#,
            )
            .expect("laid-out rect");
        assert_eq!(
            laid_out,
            ScriptValue::Array(JsArray::from(vec![
                ScriptValue::Number(100.0),
                ScriptValue::Number(200.0),
                ScriptValue::Number(120.0),
                ScriptValue::Number(45.0),
                ScriptValue::Number(200.0),
                ScriptValue::Number(100.0),
                ScriptValue::Number(220.0),
                ScriptValue::Number(245.0),
            ]))
        );
    }

    #[test]
    fn url_probes_do_not_report_expected_rejections() {
        let logs = ScopedThreadLogDir::new_temp("url_probe");
        let mut limits = ResourceLimits::strict_for_tests();
        limits.max_url_bytes = 64;
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let result = ctx
            .eval_script(
                &mut doc,
                r#"
            !URL.canParse('/relative') && URL.canParse('/relative', 'https://example.org/') &&
            !URL.canParse('javascript:void 0') && !URL.canParse('x', 'bad-base') &&
            !URL.canParse('https://example.org/' + 'a'.repeat(65))
        "#,
            )
            .unwrap();
        assert_eq!(result, ScriptValue::Bool(true));
        let log = std::fs::read_to_string(logs.path().join("medium.jsonl")).unwrap();
        assert!(log.contains("URL_BYTES"));
        assert!(!log.contains("INVALID_URL"));
    }

    #[test]
    fn supports_new_operator_url_and_url_search_params() {
        let log_guard = ScopedThreadLogDir::new_temp("m10_script_url_search_params");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);

        let res = ctx
            .eval_script(
                &mut doc,
                r##"
                const obj = { new: 7 };
                const objLit = { new: 9 };
                const abs = new URL("https://Example.COM:443/a/b/../c.html?k=1&msg=hello+world%21#top");
                const portUrl = URL("https://api.example:8443/v1");
                const dataUrl = new URL("data:text/plain,hello%20world#frag");
                const relFromBase = new URL("/a?b=1#c", "https://site.example/dir/page.html");
                const relDefault = new URL("rel.html", location.href);
                const relQuery = new URL("?x=1", "https://site.example/dir/page.html#old");
                const relHash = new URL("#h", "https://site.example/dir/page.html?keep=1");
                const chainVal = new window.URL("https://chain.example/p?x=42").searchParams.get("x");
                const emptySp = new URLSearchParams;

                // Live bidirectional synchronization between URL and URLSearchParams.
                const live = new URL("https://sync.example/start?a=1&b=2#end");
                live.searchParams.set("b", "two words");
                live.searchParams.append("c", "3");
                live.searchParams.delete("a");
                const afterSpHref = live.href;
                const afterSpSearch = live.search;

                live.pathname = "/updated/../final";
                live.search = "?z=9&z=10";
                live.hash = "bottom";
                const afterPropHref = live.href;
                const spFromProp = live.searchParams.getAll("z");
                const spSize = live.searchParams.size;

                // Clear searchParams removes '?' from href.
                live.searchParams.delete("z");
                const clearedSearch = live.search;

                // Standalone URLSearchParams initializers.
                const spStr = new URLSearchParams("?q=rust+lang&tag=web&tag=dom%21");
                const spArr = new URLSearchParams([["k1", "v1"], ["k2", "v2"], ["k1", "v3"]]);
                const spObj = URLSearchParams({ alpha: "one", beta: 2 });

                [
                    obj.new + objLit.new,
                    abs.href,
                    abs.origin,
                    abs.protocol,
                    abs.host,
                    abs.hostname,
                    abs.port,
                    abs.pathname,
                    abs.search,
                    abs.hash,
                    abs.toString(),
                    abs.searchParams.get("k"),
                    abs.searchParams.get("msg"),
                    abs.searchParams.get("missing"),
                    portUrl.port,
                    portUrl.host,
                    dataUrl.protocol,
                    dataUrl.origin,
                    dataUrl.pathname,
                    dataUrl.hash,
                    relFromBase.href,
                    relDefault.href,
                    relQuery.href,
                    relHash.href,
                    chainVal,
                    emptySp.size,
                    afterSpHref,
                    afterSpSearch,
                    afterPropHref,
                    spFromProp.join(","),
                    spSize,
                    clearedSearch,
                    spStr.get("q"),
                    spStr.getAll("tag").join("|"),
                    spStr.has("q"),
                    spStr.has("none"),
                    spArr.getAll("k1").join(","),
                    spObj.toString()
                ];
                "##,
            )
            .expect("URL and URLSearchParams operations must succeed");

        assert_eq!(
            res,
            ScriptValue::Array(JsArray::from(vec![
                ScriptValue::Number(16.0),
                ScriptValue::String(
                    "https://example.com/a/c.html?k=1&msg=hello+world%21#top".into()
                ),
                ScriptValue::String("https://example.com".into()),
                ScriptValue::String("https:".into()),
                ScriptValue::String("example.com".into()),
                ScriptValue::String("example.com".into()),
                ScriptValue::String(String::new().into()),
                ScriptValue::String("/a/c.html".into()),
                ScriptValue::String("?k=1&msg=hello+world%21".into()),
                ScriptValue::String("#top".into()),
                ScriptValue::String(
                    "https://example.com/a/c.html?k=1&msg=hello+world%21#top".into()
                ),
                ScriptValue::String("1".into()),
                ScriptValue::String("hello world!".into()),
                ScriptValue::Null,
                ScriptValue::String("8443".into()),
                ScriptValue::String("api.example:8443".into()),
                ScriptValue::String("data:".into()),
                ScriptValue::String("null".into()),
                ScriptValue::String("text/plain,hello%20world".into()),
                ScriptValue::String("#frag".into()),
                ScriptValue::String("https://site.example/a?b=1#c".into()),
                ScriptValue::String("local://document/rel.html".into()),
                ScriptValue::String("https://site.example/dir/page.html?x=1".into()),
                ScriptValue::String("https://site.example/dir/page.html?keep=1#h".into()),
                ScriptValue::String("42".into()),
                ScriptValue::Number(0.0),
                ScriptValue::String("https://sync.example/start?b=two+words&c=3#end".into()),
                ScriptValue::String("?b=two+words&c=3".into()),
                ScriptValue::String("https://sync.example/final?z=9&z=10#bottom".into()),
                ScriptValue::String("9,10".into()),
                ScriptValue::Number(2.0),
                ScriptValue::String(String::new().into()),
                ScriptValue::String("rust lang".into()),
                ScriptValue::String("web|dom!".into()),
                ScriptValue::Bool(true),
                ScriptValue::Bool(false),
                ScriptValue::String("v1,v3".into()),
                ScriptValue::String("alpha=one&beta=2".into()),
            ]))
        );

        // Unsafe and malformed URLs must fail closed with INVALID_URL.
        for bad in [
            r#"new URL("javascript:alert(1)")"#,
            r#"new URL("vbscript:msgbox(1)")"#,
            r#"new URL("")"#,
            r#"new URL("https://example.com/\u0001x")"#,
            r#"new URL("rel.html")"#,
            r#"new URL("https://")"#,
            r#"new URL("://broken")"#,
            r#"new URL("not a valid url")"#,
            r#"new URL("/a", "javascript:1")"#,
        ] {
            let err = ctx
                .eval_script(&mut doc, bad)
                .expect_err("unsafe or invalid URL must be rejected");
            assert_eq!(err.tier, ErrorTier::Medium);
            assert_eq!(err.subsystem, Subsystem::Script);
            assert_eq!(err.code, "INVALID_URL", "unexpected code for {bad}");
        }

        ctx.eval_script(
            &mut doc,
            r#"function probe() { try { new URL("private-relative-path"); } catch (e) {} } probe();"#,
        ).unwrap();

        // Enforce max_url_bytes cleanly.
        let mut tight = limits;
        tight.max_url_bytes = 32;
        let mut tight_ctx = ScriptContext::new(tight);
        let url_len_err = tight_ctx
            .eval_script(
                &mut doc,
                r#"new URL("https://example.com/this/url/is/definitely/too/long")"#,
            )
            .expect_err("oversized URL must fail closed");
        assert_eq!(url_len_err.code, LimitKind::UrlBytes.as_str());

        let base_len_err = tight_ctx
            .eval_script(
                &mut doc,
                r#"new URL("/ok", "https://example.com/this/base/url/is/too/long")"#,
            )
            .expect_err("oversized base URL must fail closed");
        assert_eq!(base_len_err.code, LimitKind::UrlBytes.as_str());

        // Deeply nested `new` chains stay bounded by max_script_call_depth.
        let deep_new = format!("{}Foo()", "new ".repeat(limits.max_script_call_depth + 4));
        let depth_err = ctx
            .eval_script(&mut doc, &deep_new)
            .expect_err("deep new nesting must hit SCRIPT_CALL_DEPTH");
        assert_eq!(depth_err.code, LimitKind::ScriptCallDepth.as_str());

        let medium_log = std::fs::read_to_string(log_guard.path().join("medium.jsonl"))
            .expect("URL errors must be recorded in medium.jsonl");
        assert!(medium_log.contains("INVALID_URL"));
        assert!(medium_log.contains("URL constructor base: disallowed"));
        assert!(!medium_log.contains("private-relative-path"));
        // The probe caught its own error: a low-severity diagnostic that says where.
        let low_log = std::fs::read_to_string(log_guard.path().join("low.jsonl")).unwrap();
        assert!(low_log.contains("INVALID_URL_IN_TRY"));
        assert!(low_log.contains("URL constructor input: relative URL without a base (in the function whose body starts at byte"));
        assert!(!low_log.contains("private-relative-path"));
        assert!(medium_log.contains("URL_BYTES"));
    }

    #[test]
    fn supports_window_location_and_history_navigation() {
        let log_guard = ScopedThreadLogDir::new_temp("m10_script_window_location_history");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);

        assert_eq!(ctx.viewport_size(), (800, 600));
        assert_eq!(ctx.location_href(), "local://document/");
        assert_eq!(ctx.history_length(), 1);
        assert_eq!(ctx.history_state(), &ScriptValue::Null);

        ctx.set_viewport_size(1280, 720);
        assert_eq!(ctx.viewport_size(), (1280, 720));
        ctx.set_location_href("https://app.example:8443/home?mode=view#top");
        assert_eq!(
            ctx.location_href(),
            "https://app.example:8443/home?mode=view#top"
        );

        ctx.register_fetch_response("/ping.json", 200, "{\"pong\":1}")
            .unwrap();

        let res = ctx
            .eval_script(
                &mut doc,
                r##"
                let timerRan = false;
                let fetchRes = 0;
                const tid = window.setTimeout(() => { timerRan = true; }, 0);
                const rafId = window.requestAnimationFrame(() => {});
                window.cancelAnimationFrame(rafId);
                window.fetch("/ping.json").then((r) => r.json()).then((r) => { fetchRes = r.pong; });

                const initialProps = [
                    window.innerWidth,
                    window.innerHeight,
                    window.document === document,
                    window.location === location,
                    window.history === history,
                    window.URL === URL,
                    window.URLSearchParams === URLSearchParams,
                    window.MutationObserver === MutationObserver,
                    location.href,
                    location.origin,
                    location.protocol,
                    location.host,
                    location.hostname,
                    location.port,
                    location.pathname,
                    location.search,
                    location.hash,
                    location.toString(),
                    history.length,
                    history.state
                ];

                location.hash = "sec2";
                const afterHashAssign = location.href;
                location.href = "/dashboard?ok=1";
                const afterHrefAssign = location.href;

                history.pushState({ page: 2 }, "P2", "/p2?x=1");
                history.pushState({ page: 3 }, "P3", "/p3#end");
                const len3 = history.length;
                const s3 = history.state.page;

                history.back();
                const backHref = location.href;
                const backState = history.state.page;

                // pushState after back() truncates forward history entry /p3.
                history.pushState({ page: 4 }, "P4", "/p4");
                const lenAfterTruncate = history.length;
                const stateAfterTruncate = history.state.page;

                history.go(-10); // clamps to 0
                const clampedStartHref = location.href;
                const clampedStartState = history.state;

                history.go(10); // clamps to last index (2)
                const clampedEndHref = location.href;
                const clampedEndState = history.state.page;

                history.back();
                history.forward();
                const afterBackForward = location.href;

                history.replaceState({ page: 40 }, "R40", "/p4-replaced");
                const lenAfterReplace = history.length;
                const replacedState = history.state.page;
                const replacedHref = location.href;

                [
                    [tid > 0],
                    initialProps,
                    [
                        afterHashAssign,
                        afterHrefAssign,
                        len3,
                        s3,
                        backHref,
                        backState,
                        lenAfterTruncate,
                        stateAfterTruncate,
                        clampedStartHref,
                        clampedStartState,
                        clampedEndHref,
                        clampedEndState,
                        afterBackForward,
                        lenAfterReplace,
                        replacedState,
                        replacedHref
                    ]
                ];
                "##,
            )
            .expect("window, location, and history flow must succeed");

        assert_eq!(
            ctx.eval_script(&mut doc, "fetchRes").unwrap(),
            ScriptValue::Number(1.0)
        );
        assert_eq!(ctx.tick_timers(&mut doc, 0).expect("tick window timer"), 1);
        assert_eq!(
            ctx.eval_script(&mut doc, "timerRan").unwrap(),
            ScriptValue::Bool(true)
        );
        assert_eq!(ctx.history_length(), 3);
        assert_eq!(ctx.location_href(), "https://app.example:8443/p4-replaced");
        assert_eq!(
            ctx.history_state(),
            &ScriptValue::Object(vec![("page".to_string(), ScriptValue::Number(40.0))].into())
        );

        assert_eq!(
            res,
            ScriptValue::Array(JsArray::from(vec![
                ScriptValue::Array(JsArray::from(vec![ScriptValue::Bool(true)])),
                ScriptValue::Array(JsArray::from(vec![
                    ScriptValue::Number(1280.0),
                    ScriptValue::Number(720.0),
                    ScriptValue::Bool(true),
                    ScriptValue::Bool(true),
                    ScriptValue::Bool(true),
                    ScriptValue::Bool(true),
                    ScriptValue::Bool(true),
                    ScriptValue::Bool(true),
                    ScriptValue::String("https://app.example:8443/home?mode=view#top".into()),
                    ScriptValue::String("https://app.example:8443".into()),
                    ScriptValue::String("https:".into()),
                    ScriptValue::String("app.example:8443".into()),
                    ScriptValue::String("app.example".into()),
                    ScriptValue::String("8443".into()),
                    ScriptValue::String("/home".into()),
                    ScriptValue::String("?mode=view".into()),
                    ScriptValue::String("#top".into()),
                    ScriptValue::String("https://app.example:8443/home?mode=view#top".into()),
                    ScriptValue::Number(1.0),
                    ScriptValue::Null,
                ])),
                ScriptValue::Array(JsArray::from(vec![
                    ScriptValue::String("https://app.example:8443/home?mode=view#sec2".into()),
                    ScriptValue::String("https://app.example:8443/home?mode=view#sec2".into()),
                    ScriptValue::Number(3.0),
                    ScriptValue::Number(3.0),
                    ScriptValue::String("https://app.example:8443/p2?x=1".into()),
                    ScriptValue::Number(2.0),
                    ScriptValue::Number(3.0),
                    ScriptValue::Number(4.0),
                    ScriptValue::String("https://app.example:8443/home?mode=view#top".into()),
                    ScriptValue::Null,
                    ScriptValue::String("https://app.example:8443/p4".into()),
                    ScriptValue::Number(4.0),
                    ScriptValue::String("https://app.example:8443/p4".into()),
                    ScriptValue::Number(3.0),
                    ScriptValue::Number(40.0),
                    ScriptValue::String("https://app.example:8443/p4-replaced".into()),
                ])),
            ]))
        );

        // `location.href = "/dashboard?ok=1"` queued a navigation without mutating the document's URL.
        assert_eq!(
            ctx.take_navigation(),
            Some(PageNavigation::Location {
                href: "/dashboard?ok=1".to_string(),
                url: Some("https://app.example:8443/dashboard?ok=1".to_string()),
                replace: false,
            })
        );

        // Cross-origin location.href queues a navigation without spoofing location.href or origin.
        ctx.eval_script(&mut doc, r#"location.href = "https://other.example/next";"#)
            .expect("cross-origin location.href queues navigation");
        assert_eq!(ctx.location_href(), "https://app.example:8443/p4-replaced");
        assert_eq!(
            ctx.take_navigation(),
            Some(PageNavigation::Location {
                href: "https://other.example/next".to_string(),
                url: Some("https://other.example/next".to_string()),
                replace: false,
            })
        );

        // location.replace sets replace: true.
        ctx.eval_script(&mut doc, r#"location.replace("/replaced");"#)
            .expect("location.replace queues replacement navigation");
        assert_eq!(
            ctx.take_navigation(),
            Some(PageNavigation::Location {
                href: "/replaced".to_string(),
                url: Some("https://app.example:8443/replaced".to_string()),
                replace: true,
            })
        );

        // Cross-origin history URLs must be rejected with HISTORY_ORIGIN_DENIED.
        let push_denied = ctx
            .eval_script(
                &mut doc,
                r#"history.pushState({}, "", "https://evil.example/other");"#,
            )
            .expect_err("cross-origin pushState must be denied");
        assert_eq!(push_denied.code, "HISTORY_ORIGIN_DENIED");

        let replace_denied = ctx
            .eval_script(
                &mut doc,
                r#"history.replaceState({}, "", "//evil.example/r");"#,
            )
            .expect_err("cross-origin replaceState must be denied");
        assert_eq!(replace_denied.code, "HISTORY_ORIGIN_DENIED");

        // HistoryEntries limit enforcement.
        let mut tight_hist = limits;
        tight_hist.max_history_entries = 2;
        let mut hist_ctx = ScriptContext::new(tight_hist);
        hist_ctx
            .eval_script(&mut doc, r#"history.pushState({ n: 1 }, "", "/one");"#)
            .expect("second history entry fits within cap of 2");
        let hist_err = hist_ctx
            .eval_script(&mut doc, r#"history.pushState({ n: 2 }, "", "/two");"#)
            .expect_err("third history entry must exceed max_history_entries");
        assert_eq!(hist_err.code, LimitKind::HistoryEntries.as_str());

        let medium_log = std::fs::read_to_string(log_guard.path().join("medium.jsonl"))
            .expect("history errors must be recorded in medium.jsonl");
        assert!(medium_log.contains("HISTORY_ORIGIN_DENIED"));
        assert!(medium_log.contains("HISTORY_ENTRIES"));
    }

    #[test]
    fn supports_mutation_observer_microtask_delivery_and_limits() {
        let log_guard = ScopedThreadLogDir::new_temp("m10_script_mutation_observer");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);

        let eval_res = ctx
            .eval_script(
                &mut doc,
                r##"
                const box = document.getElementById("box");
                const hero = document.getElementById("hero");
                const btn = document.getElementById("btn");

                let log = [];
                let sameObserver = false;
                const obs = new MutationObserver((records, observerArg) => {
                    sameObserver = observerArg === obs;
                    for (let r of records) {
                        log.push(
                            r.type + ":" +
                            (r.target.id || r.target.tagName || "TEXT") + ":" +
                            String(r.attributeName) + ":" +
                            r.addedNodes.length + ":" +
                            r.removedNodes.length
                        );
                    }
                });
                // Default options (no options arg) -> childList: true, attributes: true.
                obs.observe(box);

                const subLog = [];
                const subObs = new MutationObserver((recs) => {
                    for (let r of recs) {
                        subLog.push(r.type + ":" + r.target.id + ":" + String(r.attributeName));
                    }
                });
                // { subtree: true } without childList/attributes/characterData defaults to childList + attributes.
                subObs.observe(hero, { subtree: true });

                const child = document.createElement("span");
                child.id = "dyn";
                box.appendChild(child);
                child.setAttribute("data-temp", "1"); // not observed (subtree is false on box)
                box.setAttribute("data-role", "panel");
                box.removeAttribute("data-role");
                box.classList.add("open");
                box.classList.toggle("open");
                box.style.backgroundColor = "#123456";
                box.dataset.itemCount = "5";
                box.removeChild(child);

                // Descendant attribute via subtree on hero, plus characterData via explicit option.
                const subChild = document.createElement("em");
                subChild.id = "sub-em";
                hero.appendChild(subChild);
                subChild.setAttribute("data-sub", "ok");

                const txtObsLog = [];
                const txtObs = MutationObserver((recs) => {
                    for (let r of recs) {
                        txtObsLog.push(r.type + ":" + String(r.attributeName));
                    }
                });
                const tNode = document.createTextNode("hello");
                hero.appendChild(tNode);
                txtObs.observe(hero, { childList: true, characterData: true, subtree: true });
                tNode.textContent = "world";
                hero.textContent = "final";

                // Test takeRecords drains queue before microtask checkpoint.
                const takeTarget = document.createElement("div");
                const takenObsLog = [];
                const takenObs = new MutationObserver((recs) => {
                    takenObsLog.push("callback:" + recs.length);
                });
                takenObs.observe(takeTarget, { attributes: true });
                takeTarget.setAttribute("aria-label", "go");
                const drained = takenObs.takeRecords();

                // Test disconnect discards queued records and stops further ones.
                const discLog = [];
                const discObs = new MutationObserver((recs) => {
                    discLog.push(recs.length);
                });
                discObs.observe(btn, { attributes: true });
                btn.setAttribute("data-disc", "yes");
                discObs.disconnect();
                btn.setAttribute("data-disc", "no");

                // Register click + timeout that mutate DOM so dispatch_event & tick_timers flush too.
                btn.addEventListener("click", () => {
                    box.setAttribute("data-clicked", "true");
                });
                setTimeout(() => {
                    box.setAttribute("data-timed", "yes");
                }, 0);

                [drained.length, drained[0].attributeName, discLog.length];
                "##,
            )
            .expect("MutationObserver eval_script must succeed");

        assert_eq!(
            eval_res,
            ScriptValue::Array(JsArray::from(vec![
                ScriptValue::Number(1.0),
                ScriptValue::String("aria-label".into()),
                ScriptValue::Number(0.0),
            ]))
        );

        let after_eval = ctx
            .eval_script(
                &mut doc,
                "[sameObserver, log.join('|'), subLog.join('|'), txtObsLog.join('|'), takenObsLog.length, discLog.length]",
            )
            .expect("inspect microtask results after eval_script");
        assert_eq!(
            after_eval,
            ScriptValue::Array(JsArray::from(vec![
                ScriptValue::Bool(true),
                ScriptValue::String(
                    ("childList:box:null:1:0|attributes:box:data-role:0:0|attributes:box:data-role:0:0|attributes:box:class:0:0|attributes:box:class:0:0|attributes:box:style:0:0|attributes:box:data-item-count:0:0|childList:box:null:0:1"
                        .to_string()).into()
                ),
                ScriptValue::String(
                    ("childList:hero:null|attributes:sub-em:data-sub|childList:hero:null|childList:hero:null"
                        .to_string()).into()
                ),
                ScriptValue::String("characterData:null|childList:null".into()),
                ScriptValue::Number(0.0),
                ScriptValue::Number(0.0),
            ]))
        );

        // Verify dispatch_event flushes MutationObserver microtasks.
        let btn_id = doc.get_element_by_id("btn").expect("btn");
        ctx.dispatch_event(
            &mut doc,
            &ScriptEvent {
                kind: ScriptEventKind::Click,
                target: btn_id,
                key: None,
                value: None,
            },
        )
        .expect("dispatch click");
        assert_eq!(
            ctx.eval_script(&mut doc, "log[log.length - 1]").unwrap(),
            ScriptValue::String("attributes:box:data-clicked:0:0".into())
        );

        // Verify tick_timers flushes MutationObserver microtasks.
        assert_eq!(ctx.tick_timers(&mut doc, 0).expect("tick timer"), 1);
        assert_eq!(
            ctx.eval_script(&mut doc, "log[log.length - 1]").unwrap(),
            ScriptValue::String("attributes:box:data-timed:0:0".into())
        );

        // Enforce non-function callback rejection.
        let bad_cb = ctx
            .eval_script(&mut doc, "new MutationObserver(123);")
            .expect_err("non-function MutationObserver callback must fail");
        assert_eq!(bad_cb.code, "SCRIPT_TYPE_ERROR");

        // Enforce LimitKind::MutationObservers.
        let mut obs_ctx = ScriptContext::new(limits);
        let obs_limit_err = obs_ctx
            .eval_script(
                &mut doc,
                &format!(
                    "for (let i = 0; i <= {}; i++) {{ new MutationObserver(() => {{}}); }}",
                    limits.max_mutation_observers
                ),
            )
            .expect_err("exceeding max_mutation_observers must fail closed");
        assert_eq!(obs_limit_err.tier, ErrorTier::Medium);
        assert_eq!(obs_limit_err.subsystem, Subsystem::Script);
        assert_eq!(obs_limit_err.code, LimitKind::MutationObservers.as_str());

        // Enforce LimitKind::MutationRecords.
        let mut rec_ctx = ScriptContext::new(limits);
        let rec_limit_err = rec_ctx
            .eval_script(
                &mut doc,
                &format!(
                    r#"
                    const b = document.getElementById("box");
                    const o = new MutationObserver(() => {{}});
                    o.observe(b, {{ attributes: true }});
                    for (let i = 0; i <= {}; i++) {{
                        b.setAttribute("data-n", String(i));
                    }}
                    "#,
                    limits.max_mutation_records
                ),
            )
            .expect_err("exceeding max_mutation_records must fail closed");
        assert_eq!(rec_limit_err.tier, ErrorTier::Medium);
        assert_eq!(rec_limit_err.subsystem, Subsystem::Script);
        assert_eq!(rec_limit_err.code, LimitKind::MutationRecords.as_str());

        let medium_log = std::fs::read_to_string(log_guard.path().join("medium.jsonl"))
            .expect("mutation observer limit breaches must be recorded in medium.jsonl");
        assert!(medium_log.contains("MUTATION_OBSERVERS"));
        assert!(medium_log.contains("MUTATION_RECORDS"));
    }

    #[test]
    fn supports_try_catch_finally_promises_async_await_microtask_limits_and_fetch_resolver() {
        use std::sync::Arc;
        let log_guard = ScopedThreadLogDir::new_temp("m11_async_try_catch_fetch");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        ctx.set_location_href("https://app.example/index.html");

        // 1. try / catch / finally / throw
        let try_res = ctx
            .eval_script(
                &mut doc,
                r#"
                let trace = [];
                function risky(flag) {
                    try {
                        trace.push("try");
                        if (flag) throw "boom";
                        return "ok";
                    } catch (e) {
                        trace.push("catch:" + e);
                        return "recovered";
                    } finally {
                        trace.push("finally");
                    }
                }
                const a = risky(false);
                const b = risky(true);
                [a, b, trace.join("|")];
                "#,
            )
            .expect("try/catch/finally must succeed");
        assert_eq!(
            try_res,
            ScriptValue::Array(JsArray::from(vec![
                ScriptValue::String("ok".into()),
                ScriptValue::String("recovered".into()),
                ScriptValue::String("try|finally|try|catch:boom|finally".into()),
            ]))
        );

        // 2. Hard resource limit errors MUST NOT be catchable by JS try/catch!
        let err_fuel = ctx
            .eval_script(
                &mut doc,
                "try { while (true) {} } catch (e) { 'swallowed'; }",
            )
            .expect_err("SCRIPT_STEPS must never be swallowed by try/catch");
        assert_eq!(err_fuel.code, LimitKind::ScriptSteps.as_str());

        // 3. Promise chaining + microtasks + async/await + rejected await caught by try/catch
        let mut async_ctx = ScriptContext::new(limits);
        async_ctx.set_location_href("https://app.example/page.html");
        async_ctx.set_fetch_resolver(Some(Arc::new(|origin, req| {
            assert_eq!(origin, "https://app.example");
            assert_eq!(req.method, "GET");
            if req.url == "https://app.example/api/data.json" {
                Ok(ScriptFetchResponse {
                    status: 200,
                    headers: vec![
                        ("Content-Type".to_string(), "application/json".to_string()),
                        ("X-Lumen".to_string(), "m11".to_string()),
                    ],
                    body: "{\"msg\":\"hello\"}".to_string(),
                    binary_body: None,
                })
            } else {
                Err(lumen_error::record(
                    ErrorTier::Medium,
                    Subsystem::Net,
                    "CORS_ORIGIN_DENIED",
                    "blocked cross-origin response",
                ))
            }
        })));

        async_ctx
            .eval_script(
                &mut doc,
                r#"
                let log = [];
                Promise.resolve(10)
                    .then((x) => x * 2)
                    .then((y) => { log.push("p:" + String(y)); });

                Promise.reject("bad")
                    .catch((e) => { log.push("rej:" + e); return "fixed"; })
                    .finally(() => { log.push("fin"); })
                    .then((v) => { log.push("after:" + v); });

                const custom = new Promise((resolve) => {
                    resolve("manual");
                });
                custom.then((v) => { log.push("np:" + v); });

                async function runLive() {
                    const resp = await fetch("/api/data.json");
                    const ct = resp.headers.get("content-type");
                    const hasX = resp.headers.has("X-Lumen");
                    const data = await resp.json();
                    let deniedErr = "";
                    try {
                        await fetch("https://evil.example/secret.json");
                    } catch (err) {
                        deniedErr = err;
                    }
                    document.getElementById("hero").textContent =
                        data.msg + "|" + ct + "|" + String(hasX) + "|" + deniedErr;
                }
                runLive();
                "#,
            )
            .expect("async/await + fetch resolver must succeed");

        let hero_text = doc.text_content(doc.get_element_by_id("hero").unwrap());
        assert!(
            hero_text.starts_with(
                "hello|application/json|true|TypeError: Failed to fetch: CORS_ORIGIN_DENIED"
            ),
            "unexpected hero text: {hero_text}"
        );
        let log_val = async_ctx
            .eval_script(&mut doc, "log.join(',')")
            .expect("read microtask log");
        assert_eq!(
            log_val,
            ScriptValue::String("rej:bad,np:manual,p:20,fin,after:fixed".into())
        );

        // 4. Microtask bomb fails closed with MICROTASKS.
        let mut tight_micro = limits;
        tight_micro.max_microtasks = 4;
        let mut micro_ctx = ScriptContext::new(tight_micro);
        let err_micro = micro_ctx
            .eval_script(
                &mut doc,
                "let p = Promise.resolve(1); for (let i = 0; i < 10; i++) { p = p.then((x) => x + 1); }",
            )
            .expect_err("microtask flood must hit MICROTASKS");
        assert_eq!(err_micro.tier, ErrorTier::Medium);
        assert_eq!(err_micro.subsystem, Subsystem::Script);
        assert_eq!(err_micro.code, LimitKind::Microtasks.as_str());

        let medium_log = std::fs::read_to_string(log_guard.path().join("medium.jsonl"))
            .expect("MICROTASKS / CORS_ORIGIN_DENIED must log to medium.jsonl");
        assert!(medium_log.contains("MICROTASKS"));
        assert!(medium_log.contains("CORS_ORIGIN_DENIED"));
    }

    #[test]
    fn supports_m12_classes_inheritance_switch_destructuring_spread_map_set() {
        let _log_guard = ScopedThreadLogDir::new_temp("m12_syntax_and_collections");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);

        let res = ctx
            .eval_script(
                &mut doc,
                r#"
                class Animal {
                    constructor(name) {
                        this.name = name;
                        this.tags = [];
                    }
                    addTag(t) {
                        this.tags.push(t);
                    }
                    speak() {
                        return this.name + ":sound";
                    }
                }

                class Dog extends Animal {
                    constructor(name, breed) {
                        super(name);
                        this.breed = breed;
                    }
                    speak() {
                        return super.speak() + ":woof(" + this.breed + ")";
                    }
                }

                const dog = new Dog("Rex", "Lab");
                dog.addTag("good");
                dog.addTag("boy");

                // Switch with strict === matching, break, fallthrough, and continue in loop.
                const swOut = [];
                for (let item of [1, "1", 2, 3, 99]) {
                    switch (item) {
                        case 1:
                            swOut.push("num1");
                            break;
                        case "1":
                            swOut.push("str1");
                            continue;
                        case 2:
                        case 3:
                            swOut.push("2or3:" + String(item));
                            break;
                        default:
                            swOut.push("def");
                    }
                    swOut.push("after");
                }

                // Destructuring (object, array, nested, defaults, holes)
                const payload = {
                    a: 10,
                    b: 20,
                    zero: 0,
                    nested: { inner: [100, 200, 300] },
                };
                const {
                    a,
                    b: renamedB,
                    missing = 42,
                    zero = 99,
                    nested: { inner: [first, , third = 0] },
                } = payload;

                // Spread in array literals, object literals, and function calls
                function sum4(x, y, z, w) {
                    return x + y + z + w;
                }
                const part = [2, 3];
                const combinedArr = [1, ...part, 4];
                const spreadCall = sum4(...combinedArr);
                const baseObj = { k1: "a", k2: "b" };
                const mergedObj = { ...baseObj, k2: "override", k3: "c" };

                // Map & Set
                const m = new Map([["init", 1]]);
                m.set("two", 2).set("two", 22);
                const mapHasTwo = m.has("two");
                const mapGetTwo = m.get("two");
                const mapEntries = [];
                for (const [k, v] of m) {
                    mapEntries.push(k + "=" + String(v));
                }
                const mapDel = m.delete("init");
                const mapSizeAfterDel = m.size;
                m.clear();

                const s = new Set([10, 20, 10]);
                s.add(30).add(20);
                const setVals = [];
                for (const v of s) {
                    setVals.push(v);
                }
                const setDel = s.delete(20);
                const setHas20 = s.has(20);
                const setSizeAfterDel = s.size;
                s.clear();

                [
                    typeof Dog,
                    dog.speak(),
                    dog.tags.join(","),
                    swOut.join("|"),
                    a + renamedB + missing + zero + first + third,
                    combinedArr.join(","),
                    spreadCall,
                    mergedObj.k1 + ":" + mergedObj.k2 + ":" + mergedObj.k3,
                    window.Map === Map,
                    window.Set === Set,
                    mapHasTwo,
                    mapGetTwo,
                    mapEntries.join(","),
                    mapDel,
                    mapSizeAfterDel,
                    m.size,
                    setVals.join(","),
                    setDel,
                    setHas20,
                    setSizeAfterDel,
                    s.size,
                ];
                "#,
            )
            .expect("M12 syntax and collection features must succeed");

        assert_eq!(
            res,
            ScriptValue::Array(JsArray::from(vec![
                ScriptValue::String("function".into()),
                ScriptValue::String("Rex:sound:woof(Lab)".into()),
                ScriptValue::String("good,boy".into()),
                ScriptValue::String("num1|after|str1|2or3:2|after|2or3:3|after|def|after".into()),
                ScriptValue::Number(472.0), // 10 + 20 + 42 + 0 + 100 + 300
                ScriptValue::String("1,2,3,4".into()),
                ScriptValue::Number(10.0),
                ScriptValue::String("a:override:c".into()),
                ScriptValue::Bool(true),
                ScriptValue::Bool(true),
                ScriptValue::Bool(true),
                ScriptValue::Number(22.0),
                ScriptValue::String("init=1,two=22".into()),
                ScriptValue::Bool(true),
                ScriptValue::Number(1.0),
                ScriptValue::Number(0.0),
                ScriptValue::String("10,20,30".into()),
                ScriptValue::Bool(true),
                ScriptValue::Bool(false),
                ScriptValue::Number(2.0),
                ScriptValue::Number(0.0),
            ]))
        );

        // Calling a class without `new` fails with SCRIPT_TYPE_ERROR.
        let no_new_err = ctx
            .eval_script(&mut doc, "Dog('x', 'y');")
            .expect_err("invoking class without new must fail");
        assert_eq!(no_new_err.code, "SCRIPT_TYPE_ERROR");

        // Recursive constructor hits SCRIPT_CALL_DEPTH cleanly.
        let rec_err = ctx
            .eval_script(
                &mut doc,
                "class Boom { constructor() { new Boom(); } } new Boom();",
            )
            .expect_err("recursive class instantiation must hit SCRIPT_CALL_DEPTH");
        assert_eq!(rec_err.code, LimitKind::ScriptCallDepth.as_str());
    }

    #[test]
    fn supports_m12_inner_html_custom_event_and_dispatch_event() {
        let _log_guard = ScopedThreadLogDir::new_temp("m12_inner_html_and_custom_events");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);

        ctx.clear_dom_mutated();
        let res = ctx
            .eval_script(
                &mut doc,
                r#"
                const box = document.getElementById("box");
                box.innerHTML = "<span>old</span>";

                const moLog = [];
                const mo = new MutationObserver((recs) => {
                    for (const r of recs) {
                        moLog.push(r.type + ":" + r.removedNodes.length + ":" + r.addedNodes.length);
                    }
                });
                mo.observe(box, { childList: true });

                let scriptExecuted = false;
                box.innerHTML = '<div id="card" data-x="1"><b>Hi</b><script>scriptExecuted = true;</script><br></div><p>End &amp; Done</p>';
                const serialized = box.innerHTML;

                // Event / CustomEvent + dispatchEvent bubbling, preventDefault, stopPropagation
                const card = document.getElementById("card");
                const parentSeen = [];
                const rootSeen = [];
                const boxSeen = [];

                document.body.addEventListener("item-select", (ev) => {
                    rootSeen.push(ev.type + ":" + String(ev.detail.id));
                });
                box.addEventListener("item-select", (ev) => {
                    boxSeen.push(ev.currentTarget.id + ":" + ev.target.id + ":" + String(ev.detail.id));
                    ev.preventDefault();
                    ev.stopPropagation();
                });
                card.addEventListener("item-select", (ev) => {
                    parentSeen.push(ev.currentTarget.id + ":" + String(ev.detail.id));
                });

                const ce = new CustomEvent("item-select", {
                    detail: { id: 7 },
                    bubbles: true,
                    cancelable: true,
                });
                const notCanceled = card.dispatchEvent(ce);

                // Non-bubbling and non-cancelable Event
                let nonBubbleBoxHit = false;
                box.addEventListener("ping", () => { nonBubbleBoxHit = true; });
                card.addEventListener("ping", (ev) => { ev.preventDefault(); });
                const plainEv = new Event("ping", { bubbles: false, cancelable: false });
                const plainNotCanceled = card.dispatchEvent(plainEv);

                [
                    scriptExecuted,
                    serialized,
                    window.Event === Event,
                    window.CustomEvent === CustomEvent,
                    notCanceled,
                    ce.defaultPrevented,
                    parentSeen.join(","),
                    boxSeen.join(","),
                    rootSeen.length,
                    plainNotCanceled,
                    plainEv.defaultPrevented,
                    nonBubbleBoxHit,
                    moLog.join("|"),
                ];
                "#,
            )
            .expect("innerHTML and CustomEvent/dispatchEvent must succeed");

        assert!(ctx.dom_mutated());
        let injected = doc.elements_by_tag_name("script");
        assert_eq!(injected.len(), 1, "injected <script> via innerHTML stays");
        assert!(
            ctx.is_script_started(injected[0]),
            "injected <script> via innerHTML is marked as already started"
        );
        assert_eq!(
            res,
            ScriptValue::Array(JsArray::from(vec![
                ScriptValue::Bool(false),
                ScriptValue::String(
                    ("<div id=\"card\" data-x=\"1\"><b>Hi</b><script>scriptExecuted = true;</script><br></div><p>End &amp; Done</p>"
                        .to_string())
                    .into()
                ),
                ScriptValue::Bool(true),
                ScriptValue::Bool(true),
                ScriptValue::Bool(false),
                ScriptValue::Bool(true),
                ScriptValue::String("card:7".into()),
                ScriptValue::String("box:card:7".into()),
                ScriptValue::Number(0.0),
                ScriptValue::Bool(true),
                ScriptValue::Bool(false),
                ScriptValue::Bool(false),
                ScriptValue::String("childList:1:2".into()),
            ]))
        );

        // innerHTML exceeds max_string_bytes -> fail closed.
        let mut tight = limits;
        tight.max_string_bytes = 32;
        let mut tight_ctx = ScriptContext::new(tight);
        let big_html = format!("<p>{}</p>", "a".repeat(64));
        let err = tight_ctx
            .eval_script(
                &mut doc,
                &format!("document.getElementById('hero').innerHTML = '{big_html}';"),
            )
            .expect_err("oversized innerHTML must fail with STRING_BYTES");
        assert_eq!(err.code, LimitKind::StringBytes.as_str());
    }

    #[test]
    fn interactive_fetch_enforces_budgets_and_abort_before_delivery() {
        use std::sync::Arc;
        let _log = ScopedThreadLogDir::new_temp("m13_fetch");
        let mut limits = ResourceLimits::strict_for_tests();
        limits.max_subresources_per_document = 1;
        limits.max_http_body_bytes = 10;
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        ctx.set_location_href("http://localhost/index.html");
        ctx.set_fetch_resolver(Some(Arc::new(|_, _| {
            Ok(ScriptFetchResponse {
                status: 200,
                headers: Vec::new(),
                body: "oversized response".into(),
                binary_body: None,
            })
        })));
        ctx.enable_interactive_fetch(|| Ok(()));
        ctx.eval_script(
            &mut doc,
            r#"
            let reason = "";
            let busy = "";
            const ctrl = new AbortController();
            fetch("/first", {signal: ctrl.signal}).catch((e) => { reason = e.name; });
            fetch("/second").catch((e) => { busy = String(e); });
            ctrl.abort();
        "#,
        )
        .unwrap();
        ctx.tick_timers(&mut doc, 0).unwrap();
        assert_eq!(
            ctx.eval_script(&mut doc, "busy").unwrap(),
            ScriptValue::String("TypeError: Failed to fetch: FETCH_BUSY".into())
        );
        assert_eq!(
            ctx.eval_script(&mut doc, "reason").unwrap(),
            ScriptValue::String("AbortError".into())
        );
        let rejected = ctx
            .eval_script(
                &mut doc,
                r#"try { await fetch("/large"); } catch(e) { reason = String(e); } reason;"#,
            )
            .unwrap();
        assert_eq!(
            rejected,
            ScriptValue::String("TypeError: Failed to fetch: HTTP_BODY_BYTES".into())
        );
    }

    #[test]
    fn interactive_async_xhr_runs_in_background_and_respects_abort() {
        use std::sync::{Arc, Condvar, Mutex};
        let _log = ScopedThreadLogDir::new_temp("m13_xhr_bg");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        ctx.set_location_href("http://localhost/index.html");
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let gate_worker = Arc::clone(&gate);
        ctx.set_fetch_resolver(Some(Arc::new(move |_, req| {
            let (lock, cvar) = &*gate_worker;
            let mut ready = lock.lock().unwrap();
            while !*ready {
                ready = cvar.wait(ready).unwrap();
            }
            Ok(ScriptFetchResponse {
                status: 200,
                headers: vec![("content-type".into(), "text/plain".into())],
                body: format!("ok:{}", req.url),
                binary_body: None,
            })
        })));
        ctx.enable_interactive_fetch(|| Ok(()));
        ctx.eval_script(
            &mut doc,
            r#"
            let order = [];
            let result = "";
            let abortedFired = false;
            const x1 = new XMLHttpRequest();
            x1.open("GET", "/data", true);
            x1.onloadstart = () => order.push("loadstart");
            x1.onload = () => { result = x1.responseText; order.push("load"); };
            x1.send();
            order.push("after-send");

            const x2 = new XMLHttpRequest();
            x2.open("GET", "/cancel", true);
            x2.onload = () => { abortedFired = true; };
            x2.send();
            x2.abort();
        "#,
        )
        .unwrap();
        // `send()` returned immediately without blocking on the gated worker.
        assert!(ctx.has_pending_fetches());
        assert_eq!(
            ctx.eval_script(&mut doc, "order.join(',')").unwrap(),
            ScriptValue::String("loadstart,after-send".into())
        );

        // Release the worker and poll until delivered.
        {
            let (lock, cvar) = &*gate;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
        for _ in 0..100 {
            ctx.tick_timers(&mut doc, 0).unwrap();
            if !ctx.has_pending_fetches() && ctx.pending_timer_count() == 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!ctx.has_pending_fetches());
        assert_eq!(
            ctx.eval_script(&mut doc, "result").unwrap(),
            ScriptValue::String("ok:http://localhost/data".into())
        );
        assert_eq!(
            ctx.eval_script(&mut doc, "order.join(',')").unwrap(),
            ScriptValue::String("loadstart,after-send,load".into())
        );
        assert_eq!(
            ctx.eval_script(&mut doc, "abortedFired").unwrap(),
            ScriptValue::Bool(false)
        );
    }

    #[test]
    fn supports_m12_abort_controller_extended_fetch_and_document_cookie() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};

        let log_guard = ScopedThreadLogDir::new_temp("m12_abort_fetch_cookie");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        ctx.set_location_href("https://app.example/home");

        let resolver_calls = Arc::new(AtomicUsize::new(0));
        let resolver_calls_clone = Arc::clone(&resolver_calls);
        let captured_req: Arc<Mutex<Option<ScriptFetchRequest>>> = Arc::new(Mutex::new(None));
        let captured_req_clone = Arc::clone(&captured_req);

        ctx.set_fetch_resolver(Some(Arc::new(move |origin, req| {
            assert_eq!(origin, "https://app.example");
            resolver_calls_clone.fetch_add(1, Ordering::SeqCst);
            *captured_req_clone.lock().unwrap() = Some(req.clone());
            Ok(ScriptFetchResponse {
                status: 201,
                headers: vec![
                    ("Content-Type".to_string(), "application/json".to_string()),
                    ("X-Echo".to_string(), "ok".to_string()),
                ],
                body: "{\"created\":true}".to_string(),
                binary_body: None,
            })
        })));

        let fetch_res = ctx
            .eval_script(
                &mut doc,
                r#"
                const ac1 = new AbortController();
                let abortEvents = 0;
                ac1.signal.addEventListener("abort", (ev) => {
                    abortEvents++;
                });
                const initialAborted = ac1.signal.aborted;
                ac1.abort("user-cancelled");
                ac1.abort("ignored-second");

                let abortedErr = "";
                fetch("/api/items", { method: "post", signal: ac1.signal }).catch((e) => {
                    abortedErr = e;
                });

                const ac2 = new AbortController();
                let okStatus = 0;
                let okEcho = "";
                let okCreated = false;
                async function doPost() {
                    const resp = await fetch("/api/items", {
                        method: "post",
                        headers: { "X-Token": "secret-123" },
                        body: '{"name":"widget"}',
                        signal: ac2.signal,
                    });
                    okStatus = resp.status;
                    okEcho = resp.headers.get("x-echo");
                    const json = await resp.json();
                    okCreated = json.created;
                }
                doPost();

                [
                    window.AbortController === AbortController,
                    initialAborted,
                    ac1.signal.aborted,
                    ac1.signal.reason,
                    abortEvents,
                ];
                "#,
            )
            .expect("AbortController and extended fetch must succeed");

        assert_eq!(
            fetch_res,
            ScriptValue::Array(JsArray::from(vec![
                ScriptValue::Bool(true),
                ScriptValue::Bool(false),
                ScriptValue::Bool(true),
                ScriptValue::String("user-cancelled".into()),
                ScriptValue::Number(1.0),
            ]))
        );
        // `fetch` rejects with the reason given to `abort`.
        assert_eq!(
            ctx.eval_script(&mut doc, "abortedErr").unwrap(),
            ScriptValue::String("user-cancelled".into())
        );
        // Resolver must only be invoked once (for ac2, NOT for aborted ac1).
        assert_eq!(resolver_calls.load(Ordering::SeqCst), 1);
        let req = captured_req
            .lock()
            .unwrap()
            .clone()
            .expect("captured fetch request");
        assert_eq!(req.url, "https://app.example/api/items");
        assert_eq!(req.method, "POST");
        assert_eq!(
            req.headers,
            vec![
                (
                    "content-type".to_string(),
                    "text/plain;charset=UTF-8".to_string()
                ),
                ("x-token".to_string(), "secret-123".to_string())
            ]
        );
        assert_eq!(req.body.as_deref(), Some(&b"{\"name\":\"widget\"}"[..]));

        let async_fetch_out = ctx
            .eval_script(&mut doc, "[okStatus, okEcho, okCreated]")
            .expect("inspect async POST output");
        assert_eq!(
            async_fetch_out,
            ScriptValue::Array(JsArray::from(vec![
                ScriptValue::Number(201.0),
                ScriptValue::String("ok".into()),
                ScriptValue::Bool(true),
            ]))
        );

        // document.cookie fallback store: origin isolation, HttpOnly ignored, Max-Age=0 removal.
        ctx.set_origin("https://a.example");
        let cookie_a = ctx
            .eval_script(
                &mut doc,
                r#"
                document.cookie = "theme=dark; Path=/";
                document.cookie = "sid=abc; HttpOnly";
                document.cookie = "theme=light";
                document.cookie = "temp=1";
                document.cookie = "temp=1; Max-Age=0";
                document.cookie;
                "#,
            )
            .expect("cookie fallback writes");
        assert_eq!(cookie_a, ScriptValue::String("theme=light; sid=abc".into()));

        ctx.set_origin("https://b.example");
        assert_eq!(
            ctx.eval_script(&mut doc, "document.cookie").unwrap(),
            ScriptValue::String(String::new().into())
        );

        // Enforce COOKIES_PER_ORIGIN and COOKIE_BYTES limits fail-closed.
        let mut tight_cookies = limits;
        tight_cookies.max_cookies_per_origin = 2;
        tight_cookies.max_cookie_bytes = 24;
        let mut cookie_ctx = ScriptContext::new(tight_cookies);
        cookie_ctx
            .eval_script(
                &mut doc,
                "document.cookie = 'a=1'; document.cookie = 'b=2'; document.cookie = 'a=9';",
            )
            .expect("2 cookies plus update within limit");
        let count_err = cookie_ctx
            .eval_script(&mut doc, "document.cookie = 'c=3';")
            .expect_err("3rd cookie must hit COOKIES_PER_ORIGIN");
        assert_eq!(count_err.code, LimitKind::CookiesPerOrigin.as_str());

        let bytes_err = cookie_ctx
            .eval_script(
                &mut doc,
                "document.cookie = 'oversized=0123456789abcdef012345';",
            )
            .expect_err("oversized cookie must hit COOKIE_BYTES");
        assert_eq!(bytes_err.code, LimitKind::CookieBytes.as_str());

        let invalid_err = cookie_ctx
            .eval_script(&mut doc, "document.cookie = 'missing_equals';")
            .expect_err("malformed cookie must fail");
        assert_eq!(invalid_err.code, "INVALID_COOKIE");

        // Host cookie_bridge delegation.
        let bridge_store: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let bridge_read_ref = Arc::clone(&bridge_store);
        let bridge_write_ref = Arc::clone(&bridge_store);
        let mut bridge_ctx = ScriptContext::new(limits);
        bridge_ctx.set_origin("https://bridge.example");
        bridge_ctx.set_cookie_bridge(
            Arc::new(move |origin| {
                bridge_read_ref
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|(o, _)| o == origin)
                    .map(|(_, c)| c.clone())
                    .collect::<Vec<_>>()
                    .join("; ")
            }),
            Arc::new(move |origin, raw| {
                bridge_write_ref
                    .lock()
                    .unwrap()
                    .push((origin.to_owned(), raw.to_owned()));
                Ok(())
            }),
        );
        let bridged_val = bridge_ctx
            .eval_script(
                &mut doc,
                "document.cookie = 'host=yes'; window.document.cookie;",
            )
            .expect("cookie bridge must round-trip");
        assert_eq!(bridged_val, ScriptValue::String("host=yes".into()));
        assert_eq!(
            bridge_store.lock().unwrap().as_slice(),
            &[("https://bridge.example".to_string(), "host=yes".to_string())]
        );

        let medium_log = std::fs::read_to_string(log_guard.path().join("medium.jsonl"))
            .expect("cookie limit errors must be logged in medium.jsonl");
        assert!(medium_log.contains("COOKIES_PER_ORIGIN"));
        assert!(medium_log.contains("COOKIE_BYTES"));
    }

    #[test]
    fn supports_for_in_bitwise_operators_and_regex_literals() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_for_in_bitwise_regex");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);

        let val = ctx
            .eval_script(
                &mut doc,
                r#"
                const obj = { a: 1, b: 2, c: 3 };
                let keys = "";
                for (let k in obj) {
                    keys += k;
                }
                let bareKeys = "";
                let bk = "";
                for (bk in obj) {
                    bareKeys += bk;
                }
                let sumOf = 0;
                let item = 0;
                for (item of [10, 20, 30]) {
                    sumOf += item;
                }
                let bits = (0b1100 & 0b1010) | (1 << 4);
                bits ^= 0b0011;
                bits >>= 1;
                let ushr = (-1) >>> 24;
                let notZero = ~0;
                let hasA = ("a" in obj) && !("z" in obj);
                let re = /^https?:\/\/[^/]+/i;
                let div = 20;
                div /= 4;
                let rem = 17;
                rem %= 5;
                `${keys}|${bareKeys}|${sumOf}|${bits}|${ushr}|${notZero}|${hasA}|${re.source}|${re.flags}|${div}|${rem}`;
                "#,
            )
            .expect("eval for..in, bitwise, and regex");
        // 0b1100 & 0b1010 = 8; 8 | 16 = 24; 24 ^ 3 = 27; 27 >> 1 = 13
        // (-1) >>> 24 = 255; ~0 = -1; div = 5; rem = 2
        assert_eq!(
            val,
            ScriptValue::String("abc|abc|60|13|255|-1|true|^https?:\\/\\/[^/]+|i|5|2".into())
        );
    }

    #[test]
    fn supports_regexp_engine_date_object_array_and_web_constructors() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_stage2_builtins");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);

        let val = ctx
            .eval_script(
                &mut doc,
                r#"
                const re = new RegExp("^https?://[a-z]+\\.[a-z]+", "i");
                const reHit = re.test("HTTPS://youtube.com/watch");
                const reMiss = re.test("ftp://example.com");
                const matches = "a12b34c56".match(/\d+/g).join(",");
                const replaced = "foo-123-bar-456".replace(/\d+/g, "X");
                const parts = "one,  two;three".split(/[,;]\s*/).join("|");
                const searchIdx = "hello world".search(/world/);

                const d = new Date(1700000000000);
                const dMs = d.getTime();
                const dPlus = +d;
                const nowOk = Date.now() > 0 && performance.now() > 0;

                const o = Object.assign({ a: 1 }, { b: 2 });
                const keys = Object.keys(o).join(",");
                const fromE = Object.fromEntries([["x", 9]]);
                const isArr = Array.isArray([1, 2]) && !Array.isArray(o);
                const arrFrom = Array.from("hi").join("-");

                const te = new TypeError("bad");
                const wm = new WeakMap(), wk = {};
                wm.set(wk, 42);
                const enc = new TextEncoder().encode("AB");
                const dec = new TextDecoder().decode(enc);
                const img = new Image(100, 50);
                const xhr = new XMLHttpRequest();
                const io = new IntersectionObserver(() => {});
                io.observe(document.documentElement);
                const u8 = new Uint8Array(3);

                `${reHit}|${reMiss}|${matches}|${replaced}|${parts}|${searchIdx}|${dMs === dPlus}|${nowOk}|${keys}|${fromE.x}|${isArr}|${arrFrom}|${te.name}|${wm.get(wk)}|${dec}|${img.width}|${xhr.readyState}|${u8.length}|${navigator.onLine}|${globalThis === window}`;
                "#,
            )
            .expect("eval stage 2 builtins");
        assert_eq!(
            val,
            ScriptValue::String(
                ("true|false|12,34,56|foo-X-bar-X|one|two|three|6|true|true|a,b|9|true|h-i|TypeError|42|AB|100|0|3|true|true"
                    .to_string()).into()
            )
        );
    }

    #[test]
    fn supports_minified_js_comma_optional_chaining_fn_call_apply_bind_and_window_listeners() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_stage3_minified");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);

        let val = ctx
            .eval_script(
                &mut doc,
                r#"
                var a = 1, b = 2, c;
                if (a = 10, b > 1) { c = a + b; }
                let doCount = 0;
                do { doCount++; } while (doCount < 3);

                const obj = { nested: { val: 7 }, dropMe: 99 };
                delete obj.dropMe;
                const optOk = obj?.nested?.val;
                const optMiss = obj?.missing?.deep;
                const coalesced = optMiss ?? "fallback";
                let la = null;
                la ??= "set";
                const v0 = void 0;
                const half = .5;
                const isArrInst = [1, 2] instanceof Array;
                const isReInst = /abc/ instanceof RegExp;

                let afterIfRe = false;
                if (true) afterIfRe = /ok/.test("ok");

                function addToThis(x, y) { return this.base + x + y; }
                const callRes = addToThis.call({ base: 10 }, 2, 3);
                const applyRes = addToThis.apply({ base: 20 }, [4, 5]);
                const bound = addToThis.bind({ base: 30 }, 6);
                const bindRes = bound(7);

                window.addEventListener("resize", () => {});
                document.addEventListener("DOMContentLoaded", () => {});
                window.removeEventListener("resize", () => {});

                `${c}|${doCount}|${"dropMe" in obj}|${optOk}|${coalesced}|${la}|${typeof v0}|${half}|${isArrInst}|${isReInst}|${afterIfRe}|${callRes}|${applyRes}|${bindRes}`;
                "#,
            )
            .expect("eval stage 3 minified js");
        assert_eq!(
            val,
            ScriptValue::String(
                ("12|3|false|7|fallback|set|undefined|0.5|true|true|true|15|29|43".to_string())
                    .into()
            )
        );
    }

    #[test]
    fn supports_es6_object_methods_computed_keys_pow_and_full_array_prototype() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_stage4_es6_arrays");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);

        let val = ctx
            .eval_script(
                &mut doc,
                r#"
                const key = "dyn";
                const obj = {
                    [key]: 42,
                    add(a, b) { return a + b; },
                    get label() { return "ok"; },
                    ["fn" + 1](x) { return x * 2; },
                };
                let p = 2 ** 3;
                p **= 2;

                let arr = [1, 2, 3, 4];
                const first = arr.shift();
                arr.unshift(10);
                const removed = arr.splice(1, 2, 20, 30);
                const mapped = arr.map(x => x + 1).filter(x => x > 15);
                const sum = mapped.reduce((a, b) => a + b, 0);
                const found = arr.find(x => x >= 20);
                const fIdx = arr.findIndex(x => x >= 20);
                const hasSome = arr.some(x => x === 30);
                const allPos = arr.every(x => x > 0);
                const sliced = arr.slice(1, 3).concat([99]).join(",");
                const flatStr = [[1, 2], [3]].flat().join("-");
                const idxOf = arr.indexOf(30);

                `${obj.dyn}|${obj.add(3, 4)}|${obj.fn1(5)}|${p}|${first}|${removed.join(",")}|${sum}|${found}|${fIdx}|${hasSome}|${allPos}|${sliced}|${flatStr}|${idxOf}`;
                "#,
            )
            .expect("eval stage 4 es6 & array methods");
        // arr after unshift/splice: [10, 20, 30, 4]
        // mapped (>15): [21, 31], sum = 52
        assert_eq!(
            val,
            ScriptValue::String("42|7|10|64|1|2,3|52|20|1|true|true|20,30,99|1-2-3|2".into())
        );
    }

    #[test]
    fn supports_labeled_statements_ternary_commas_and_unicode_ident_escapes() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_stage5_labels");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);

        let val = ctx
            .eval_script(
                &mut doc,
                r#"
                let hits = 0;
                outer: for (let i = 0; i < 5; i++) {
                    for (let j = 0; j < 5; j++) {
                        hits++;
                        if (i === 1 && j === 2) break outer;
                    }
                }
                let blk = 0;
                done: {
                    blk = 10;
                    break done;
                    blk = 99;
                }
                let t = 0;
                const tern = true ? t = 5, t + 1 : 0;
                let \u0061lpha = 7;
                `${hits}|${blk}|${tern}|${alpha}`;
                "#,
            )
            .expect("eval stage 5 labels & unicode");
        // i=0: 5 hits, i=1: j=0,1,2 -> 3 hits => total 8
        assert_eq!(val, ScriptValue::String("8|10|6|7".into()));
    }

    #[test]
    fn supports_create_element_ns_generators_hoisting_and_error_formatting() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_stage6_hoisting_gen");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);

        let val = ctx
            .eval_script(
                &mut doc,
                r#"
                const hoistedRes = laterFn(20);
                function laterFn(x) { return x + 22; }
                function* genFn(v) { yield v; }
                const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
                const byTag = document.getElementsByTagName("div").length;
                `${hoistedRes}|${typeof genFn}|${svg.tagName}|${byTag > 0}`;
                "#,
            )
            .expect("eval stage 6 hoisting, generator, createElementNS");
        assert_eq!(val, ScriptValue::String("42|function|svg|true".into()));

        let err = ctx
            .eval_script(&mut doc, r#"throw new TypeError("boom");"#)
            .expect_err("uncaught TypeError must format nicely");
        assert!(
            err.message.contains("TypeError: boom"),
            "unexpected error message: {}",
            err.message
        );
    }

    #[test]
    fn closures_keep_live_bindings_from_their_declaration_scope() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_lexical_bindings");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let result = ctx
            .eval_script(
                &mut doc,
                r#"
                function makeRegistry() {
                    var table = {};
                    var count = 0;
                    return {
                        add: function(key) {
                            table[key] = table[key] || [];
                            table[key].push(++count);
                            return table[key].length;
                        },
                        count: function() { return count; }
                    };
                }
                const first = makeRegistry();
                const second = makeRegistry();
                const shadowed = (function(table, count) {
                    return first.add("opacity") === 1
                        && first.add("opacity") === 2
                        && first.count() === 2
                        && typeof table === "function" && count === 99;
                })(function() {}, 99);
                shadowed && second.count() === 0
                    && second.add("opacity") === 1 && first.count() === 2;
            "#,
            )
            .expect("closures only read and write their lexical environments");
        assert_eq!(result, ScriptValue::Bool(true));
    }

    #[test]
    fn array_methods_update_nested_receivers_without_reevaluating_their_paths() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_array_method_receiver");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let result = ctx
            .eval_script(
                &mut doc,
                r#"
                const table = { group: { nested: [[], []], direct: [] } };
                var reads = 0;
                var index = 0;
                function getTable() { reads++; return table; }
                function arg() { return reads * 10 + index; }
                getTable().group.nested[index++].push(arg());
                table.group.direct.push(22);
                reads === 1 && index === 1
                    && table.group.nested[0].length === 1
                    && table.group.nested[0][0] === 11
                    && table.group.nested[1].length === 0
                    && table.group.direct[0] === 22;
            "#,
            )
            .expect("mutations go back to the evaluated array receiver");
        assert_eq!(result, ScriptValue::Bool(true));
    }

    #[test]
    fn array_literal_elisions_preserve_length_and_absent_indices() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_array_elisions");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let result = ctx
            .eval_script(
                &mut doc,
                r#"
            const list = [, 4, , undefined,];
            let visits = 0;
            const mapped = list.map(function(value, index) { visits++; return index; });
            const spread = [...list];
            const read = new Array(2);
            list.length === 4 && list[0] === undefined && !(0 in list)
                && !list.hasOwnProperty(2) && list.hasOwnProperty(3)
                && Object.keys(list).join(",") === "1,3"
                && visits === 2 && mapped.length === 4 && !(0 in mapped) && mapped[3] === 3
                && 0 in spread && list.indexOf(undefined) === 3 && list.includes(undefined)
                && list.findIndex(function(value) { return value === undefined; }) === 0
                && list.join(",") === ",4,," && JSON.stringify(list) === "[null,4,null,null]"
                && read.length === 2 && !(0 in read) && [1,].length === 1;
        "#,
            )
            .expect("array holes are absent indices, not explicit undefined items");
        assert_eq!(result, ScriptValue::Bool(true));
    }

    #[test]
    fn global_numeric_checks_can_be_extracted_and_coerce_primitive_values() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_global_is_nan");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let result = ctx
            .eval_script(
                &mut doc,
                r#"
            const check = window.isNaN;
            check === isNaN && check() && check("invalid") && check(undefined)
                && !check("123") && !check("") && !check(true) && !check(null) && !check([])
                && check([2, 3]) && isFinite === window.isFinite && isFinite("4")
                && !isFinite("Infinity") && !isFinite("invalid") && !isFinite();
        "#,
            )
            .expect("global numeric coercion is callable");
        assert_eq!(result, ScriptValue::Bool(true));
    }

    #[test]
    fn get_computed_style_and_dom_contains_are_callable_functions() {
        let _log_scope = ScopedThreadLogDir::new_temp("computed_style_script");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        ctx.set_external_stylesheets(&std::collections::HashMap::from([(
            "/fixture.css".to_owned(),
            ".test-style { opacity: 0.25; color: red; }".to_owned(),
        )]));
        let result = ctx.eval_script(&mut doc, r#"
            const target = document.getElementById("hero");
            document.body.innerHTML = '<link rel="stylesheet" href="/fixture.css"><div id="styled" class="test-style"></div>';
            const el = document.getElementById("styled");
            const contains = document.contains.bind(document);
            const style = getComputedStyle(el);
            el.style.setProperty("opacity", "0.7");
            contains(el) && !contains(target) && window.getComputedStyle === getComputedStyle
                && style.color === "rgb(255, 0, 0)" && style.getPropertyValue("opacity") === "0.25"
                && window.getComputedStyle(el).opacity === "0.7";
        "#).expect("computed styles use the cascade and refresh when the DOM changes");
        assert_eq!(result, ScriptValue::Bool(true));
    }

    #[test]
    fn array_methods_are_callable_values_with_an_explicit_receiver() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_array_methods_as_values");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let result = ctx
            .eval_script(
                &mut doc,
                r#"
            const lists = { group: [[1], []] };
            let index = 0;
            const append = lists.group[0].push;
            const length = append.apply(lists.group[index++], [2, 3]);
            const another = Array.prototype.push.call(lists.group[1], 4);
            const slice = Array.prototype.slice;
            length === 3 && another === 1 && index === 1
                && lists.group[0].join(",") === "1,2,3" && lists.group[1][0] === 4
                && slice.call(lists.group[0], 1).join(",") === "2,3";
        "#,
            )
            .expect("array calls update the explicit receiver and evaluate its path only once");
        assert_eq!(result, ScriptValue::Bool(true));
    }

    #[test]
    fn insert_before_updates_sibling_links_and_can_delegate_through_node_prototype() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_insert_before");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let result = ctx
            .eval_script(
                &mut doc,
                r#"
            const parent = document.getElementById("box");
            const first = document.createElement("i");
            const second = document.createElement("b");
            const third = document.createElement("em");
            parent.appendChild(first);
            parent.appendChild(second);
            const original = Node.prototype.insertBefore;
            Element.prototype.insertBefore = function(child, reference) {
                return original.call(this, child, reference);
            };
            parent.insertBefore(third, second);
            parent.insertBefore(first, null);
            const same = parent.insertBefore(third, third) === third;
            same && parent.children.length === 3
                && parent.children[0] === third && parent.children[1] === second
                && parent.children[2] === first;
        "#,
            )
            .expect("DOM order and node receiver survive a prototype wrapper");
        assert_eq!(result, ScriptValue::Bool(true));
        let error = ctx
            .eval_script(
                &mut doc,
                r#"
            parent.insertBefore(first, document.getElementById("hero"));
        "#,
            )
            .expect_err("an unrelated reference cannot change the tree");
        assert_eq!(error.code, "DOM_REFERENCE_NOT_CHILD");
        assert_eq!(
            ctx.eval_script(&mut doc, "parent.children[2] === first")
                .unwrap(),
            ScriptValue::Bool(true)
        );
    }

    #[test]
    fn dom_nodes_keep_script_properties_and_use_their_dom_prototypes() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_dom_properties");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let result = ctx.eval_script(&mut doc, r#"
            const first = document.getElementById("hero");
            const alias = document.getElementById("hero");
            const second = document.createElement("div");
            first._queue = [];
            alias["_queue"].push(2);
            function install(ctor, value) {
                const prototype = ctor.prototype;
                if (!prototype.hasOwnProperty("tagged")) {
                    Object.defineProperty(prototype, "tagged", {value: function() { return value; }});
                }
            }
            install(Document, "doc");
            install(DocumentFragment, "fragment");
            install(CharacterData, "text");
            install(Element, "element");
            install(Element, "unexpected override");
            Node.prototype.marker = function() { return "node"; };
            const fragment = document.createDocumentFragment();
            const text = document.createTextNode("test");
            first._queue[0] === 2 && second._queue === undefined
                && document.tagged() === "doc" && fragment.tagged() === "fragment"
                && text.tagged() === "text" && first.tagged() === "element" && first.marker() === "node";
        "#).expect("nodes share their own script properties and inherit the correct prototypes");
        assert_eq!(result, ScriptValue::Bool(true));
    }

    #[test]
    fn functions_keep_properties_and_methods_through_aliases() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_function_properties");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let result = ctx
            .eval_script(
                &mut doc,
                r#"
            function effect(value) { return value + 1; }
            const target = document.createElement("div");
            (function(callback) {
                callback._target = target;
                callback["steps"] = [];
                callback.steps.push(3);
                callback.size = function() { return this.steps.length; };
                Object.defineProperty(callback, "label", {value: "f"});
            })(effect);
            const alias = effect;
            alias(4) === 5 && alias["_target"] === target
                && alias.steps[0] === 3 && alias.size() === 1
                && alias.label === "f" && alias.hasOwnProperty("_target");
        "#,
            )
            .expect("a function is callable and retains its own stored properties");
        assert_eq!(result, ScriptValue::Bool(true));
    }

    #[test]
    fn math_methods_can_be_extracted_and_called_as_functions() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_math_functions");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let result = ctx
            .eval_script(
                &mut doc,
                r#"
                const abs = Math.abs;
                const maximum = window.Math["max"];
                const {floor} = Math;
                abs === window.Math.abs && abs(-3) === 3
                    && abs.call(Math, -4) === 4 && maximum.apply(null, [2, 8]) === 8
                    && floor(4.9) === 4 && Math.sqrt(9) === 3
                    && typeof Math.nonexistent === "undefined";
            "#,
            )
            .expect("Math methods are readable function values");
        assert_eq!(result, ScriptValue::Bool(true));
    }

    #[test]
    fn dom_elements_resolve_methods_installed_on_element_prototype() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_element_prototype");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let result = ctx
            .eval_script(
                &mut doc,
                r#"
                const element = document.createElement("div");
                const before = typeof element.collect;
                window.Element.prototype.collect = function(items) {
                    this.id = "updated";
                    return items.length;
                };
                const callback = element["collect"];
                const initial = element.collect([1, 2]);
                const original = Element.prototype.collect;
                Element.prototype.collect = function(items) {
                    return original.call(this, items) + 3;
                };
                const after = element.collect([1]);
                const parent = document.createElement("section");
                parent.appendChild(element);
                before === "undefined" && typeof callback === "function"
                    && initial === 2 && after === 4 && element.id === "updated"
                    && parent.contains(element)
                    && Object.prototype.collect === undefined;
            "#,
            )
            .expect("method lookup follows the element prototype and binds the DOM receiver");
        assert_eq!(result, ScriptValue::Bool(true));
    }

    #[test]
    fn supports_contextual_keywords_iife_hoisting_live_closures_and_nested_writeback() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_stage7_closures_nested");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);

        let val = ctx
            .eval_script(
                &mut doc,
                r#"
                function of(async) { return async + 1; }
                const kwRes = of(41);

                const iifeHoist = (function() {
                    function first() { return second(); }
                    function second() { return 7; }
                    return first();
                })();

                const liveClosure = (function() {
                    var h;
                    function run() { return h(); }
                    h = () => 99;
                    return run();
                })();

                const counter = (function() {
                    let n = 0;
                    function inc() { n += 5; }
                    inc();
                    inc();
                    return n;
                })();

                const root = { a: { b: {} } };
                root.a.b.fn = () => "nested";
                const nestedRes = root.a.b.fn();

                `${kwRes}|${iifeHoist}|${liveClosure}|${counter}|${nestedRes}`;
                "#,
            )
            .expect("eval stage 7 closures & nested writeback");
        assert_eq!(val, ScriptValue::String("42|7|99|10|nested".into()));
    }

    #[test]
    fn browsing_inner_html_bounds_markup_separately_from_text_nodes() {
        let _logs = ScopedThreadLogDir::new_temp("inner_html_limits");
        // Markup gets its own budget, larger than the one of a single string.
        let limits = ResourceLimits {
            max_string_bytes: 64 * 1024,
            max_inner_html_bytes: Some(256 * 1024),
            ..ResourceLimits::browsing()
        };
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let markup = format!("<i>{}</i>", "a".repeat(1200)).repeat(64);
        assert!(markup.len() > limits.max_string_bytes);
        let script = format!("const tpl = document.createElement('template'); tpl.innerHTML = '{markup}'; tpl.innerHTML.length;");
        assert_eq!(
            ctx.eval_script(&mut doc, &script).unwrap(),
            ScriptValue::Number(markup.len() as f64)
        );
        let oversized = format!("tpl.innerHTML = '{}';", markup.repeat(4));
        assert_eq!(
            ctx.eval_script(&mut doc, &oversized).unwrap_err().code,
            "STRING_BYTES"
        );
        assert_eq!(
            ctx.eval_script(&mut doc, "tpl.content.childNodes.length")
                .unwrap(),
            ScriptValue::Number(64.0)
        );
        let text = format!(
            "tpl.textContent = '{}';",
            "b".repeat(limits.max_string_bytes + 1)
        );
        assert_eq!(
            ctx.eval_script(&mut doc, &text).unwrap_err().code,
            "STRING_BYTES"
        );
    }

    #[test]
    fn dynamic_template_clones_insert_children_in_order() {
        let _logs = ScopedThreadLogDir::new_temp("template_clone");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let result = ctx
            .eval_script(
                &mut doc,
                r#"
            const t = document.createElement('template');
            const source = t.content;
            t.innerHTML = '<i>A</i><b>B</b>';
            const copy = t.cloneNode(true).content.cloneNode(true);
            const host = document.createElement('section');
            const end = document.createTextNode('C');
            host.appendChild(end);
            const inserted = host.insertBefore(copy,end);
            t !== source && t.firstChild === null && source.nodeType === 11 &&
            source.childNodes.length === 2 && copy.nodeName === '#document-fragment' &&
            inserted === copy && copy.childNodes.length === 0 && host.textContent === 'ABC';
        "#,
            )
            .unwrap();
        assert_eq!(result, ScriptValue::Bool(true));
        assert_eq!(
            ctx.eval_script(&mut doc, "source.firstChild.appendChild(source)")
                .unwrap_err()
                .code,
            "DOM_CYCLE"
        );
    }

    #[test]
    fn unsupported_media_does_not_claim_playback_or_expose_methods_on_divs() {
        let _logs = ScopedThreadLogDir::new_temp("media_empty");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        ctx.eval_script(
            &mut doc,
            r#"
            const video = document.createElement("video");
            let rejection = "";
            video.currentTime = 3;
            video.src = "clip.mp4";
            video.controls = true;
            video.paused = false;
            video.load();
            video.pause();
            video.play().catch(function(e){rejection=e.name;});
        "#,
        )
        .unwrap();
        let result = ctx
            .eval_script(
                &mut doc,
                r#"
            rejection === "NotSupportedError" && video.currentTime === 0 &&
            video.getAttribute("src") === "clip.mp4" && video.hasAttribute("controls") &&
            video.paused && video.readyState === 0 && video.canPlayType("video/mp4") === "" &&
            typeof document.createElement("audio").load === "function" &&
            typeof document.createElement("div").load === "undefined";
        "#,
            )
            .unwrap();
        assert_eq!(result, ScriptValue::Bool(true));
    }

    #[test]
    fn json_parse_syntax_errors_are_catchable_but_resource_limits_are_not() {
        let _logs = ScopedThreadLogDir::new_temp("json_catch");
        let mut limits = ResourceLimits::strict_for_tests();
        limits.max_string_bytes = 20;
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let result = ctx
            .eval_script(
                &mut doc,
                r#"
            let caught = "";
            try { JSON.parse(""); } catch(e) {caught = e.name;}
            caught;
        "#,
            )
            .unwrap();
        assert_eq!(result, ScriptValue::String("SyntaxError".into()));
        let err = ctx
            .eval_script(
                &mut doc,
                r#"try {JSON.parse('"123456789012345678901"');} catch(e) {}"#,
            )
            .unwrap_err();
        assert_eq!(err.code, "STRING_BYTES");
    }

    #[test]
    fn svg_namespace_methods_and_anchor_urls_follow_attribute_changes() {
        let _logs = ScopedThreadLogDir::new_temp("svg_anchor");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        ctx.set_location_href("https://example.org/current/index.html");
        let result=ctx.eval_script(&mut doc,r##"
            const ref = document.createElementNS("http://www.w3.org/2000/svg","use");
            const ns = "http://www.w3.org/1999/xlink";
            ref.setAttribute("href","#base");
            Element.prototype.setAttributeNS.call(ref,ns,"href","#icon");
            const found = ref.hasAttributeNS(ns,"href") && ref.getAttributeNS(ns,"href") === "#icon";
            ref.removeAttributeNS(ns,"href");
            const a = document.createElement("a");
            a.href = "../watch?v=1";
            const url = a.href;
            a.removeAttribute("href");
            found && !ref.hasAttributeNS(ns,"href") && ref.getAttribute("href") === "#base" &&
            url === "https://example.org/watch?v=1" && a.href === "";
        "##).unwrap();
        assert_eq!(result, ScriptValue::Bool(true));
    }

    #[test]
    fn custom_elements_upgrade_once_and_follow_connectivity() {
        let _logs = ScopedThreadLogDir::new_temp("custom_element_dom");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let result=ctx.eval_script(&mut doc,r#"
            const box=document.getElementById("box");
            const old=document.createElement("x-card");
            box.appendChild(old);
            const detached=document.createElement("x-card");
            let built=0, entered=0, left=0;
            class Card extends HTMLElement {
                constructor(){super();built++;this.value=7;}
                connectedCallback(){entered++;this.textContent=this.label();}
                disconnectedCallback(){left++;}
                label(){return "item"+this.value;}
            }
            customElements.define("x-card",Card);
            const proto=Object.getPrototypeOf(old);
            const lookup = window.customElements.get;
            const ready=old.textContent==="item7" && built===1 && typeof customElements.define==="function" && lookup.call(customElements,"x-card")===Card;
            customElements.upgrade(detached);
            customElements.upgrade(detached);
            const fresh=document.createElement("x-card");
            old.remove();
            box.appendChild(old);
            box.appendChild(fresh);
            proto.constructor===Card && Object.getPrototypeOf(proto).constructor===HTMLElement &&
            Object.getPrototypeOf(HTMLElement.prototype).constructor===Element &&
            HTMLElement.call(old)===old && ready && entered===3 && built===3 && left===1 && detached.label()==="item7" && fresh instanceof Card;
        "#).unwrap();
        assert_eq!(result, ScriptValue::Bool(true));
    }

    #[test]
    fn script_sources_reflect_relative_attributes_and_resolve_on_read() {
        let _logs = ScopedThreadLogDir::new_temp("script_src");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        ctx.set_location_href("https://example.org/page/index.html");
        let result=ctx.eval_script(&mut doc,r#"
            const tag=document.createElement("script");
            const empty=tag.src;
            tag.src="bundle.js";
            const raw=tag.getAttribute("src"), full=tag.src;
            tag.removeAttribute("src");
            empty==="" && tag.src==="" && raw==="bundle.js" && full==="https://example.org/page/bundle.js";
        "#).unwrap();
        assert_eq!(result, ScriptValue::Bool(true));
    }

    #[test]
    fn constructor_descriptors_keep_lazy_getters_for_prototype_walks() {
        let _logs = ScopedThreadLogDir::new_temp("static_getters");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let result=ctx.eval_script(&mut doc,r#"
            function Base(){}
            function Child(){}
            Child.prototype=Object.create(Base.prototype);
            Child.prototype.constructor=Child;
            let reads=0;
            function attrs(){reads++;return [this===Base];}
            Object.defineProperties(Base,{observedAttributes:{get:attrs,configurable:true}});
            function find(c){
                for(;c;){
                    const d=Object.getOwnPropertyDescriptor(c,"observedAttributes");
                    if(d)return d.get;
                    c=Object.getPrototypeOf(c.prototype).constructor;
                }
            }
            const f=find(Child);
            f===attrs && reads===0 && Base.observedAttributes[0] && Base["observedAttributes"][0] && reads===2;
        "#).unwrap();
        assert_eq!(result, ScriptValue::Bool(true));
    }

    #[test]
    fn readiness_fires_once_in_order_before_timers() {
        let _logs = ScopedThreadLogDir::new_temp("readiness");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        ctx.eval_script(&mut doc,r#"
            let trace = document.readyState;
            function ready(e) {if(e.target === document && this === document) trace += ":" + e.type;}
            function skip(){trace += "bad";}
            document.addEventListener("readystatechange",function(){trace += ":" + document.readyState;});
            document.addEventListener("DOMContentLoaded",ready);
            document.addEventListener("DOMContentLoaded",ready);
            window.addEventListener("load",skip);
            window.removeEventListener("load",skip);
            window.onload = function(e){if (this === window) trace += ":" + e.type;};
            setTimeout(function(){trace += ":timer";},0);
        "#).unwrap();
        assert!(ctx.finish_document(&mut doc).is_empty());
        assert!(ctx.finish_document(&mut doc).is_empty());
        ctx.tick_timers(&mut doc, 0).unwrap();
        assert_eq!(
            ctx.eval_script(&mut doc, "trace").unwrap(),
            ScriptValue::String("loading:interactive:DOMContentLoaded:complete:load:timer".into())
        );
    }

    #[test]
    fn nested_zero_delay_timers_yield_and_reset_after_errors() {
        let _logs = ScopedThreadLogDir::new_temp("timer_nesting");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        ctx.eval_script(
            &mut doc,
            r#"
            let count = 0;
            function next() {
                count++;
                if(count === 7) throw new Error("stop");
                setTimeout(next, 0);
            }
            setTimeout(next, 0);
        "#,
        )
        .unwrap();
        assert_eq!(ctx.tick_timers(&mut doc, 0).unwrap(), 6);
        assert_eq!(ctx.tick_timers(&mut doc, 3).unwrap(), 0);
        assert_eq!(
            ctx.tick_timers(&mut doc, 1).unwrap_err().code,
            "SCRIPT_UNCAUGHT_THROW"
        );
        ctx.eval_script(&mut doc, "setTimeout(function(){count++;},0)")
            .unwrap();
        assert_eq!(ctx.tick_timers(&mut doc, 0).unwrap(), 1);
        assert_eq!(
            ctx.eval_script(&mut doc, "count").unwrap(),
            ScriptValue::Number(8.0)
        );
    }

    #[test]
    fn nested_var_bindings_are_local_to_each_recursive_call() {
        let _logs = ScopedThreadLogDir::new_temp("recursive_dom");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let result = ctx
            .eval_script(
                &mut doc,
                r#"
            var node = 7;
            function build(depth, svg) {
                if (svg) { var node = document.createElement('svg'); }
                else node = document.createElement('div');
                if (depth) node.appendChild(build(depth - 1, false));
                return node;
            }
            function local(param) {
                var param;
                function other(){var outside;}
                if (false) {var hidden;}
                try { if(false){var later;} } catch(e) {}
                return param === 9 && outside === 12 && hidden === undefined && later === undefined;
            }
            var hidden = 1, later = 2, outside = 12;
            const tree = build(2, false);
            tree.firstChild.firstChild.tagName === "DIV" && node === 7 && local(9);
        "#,
            )
            .unwrap();
        assert_eq!(result, ScriptValue::Bool(true));
    }

    #[test]
    fn indirect_calls_invoke_sequence_result_once_in_source_order() {
        let _logs = ScopedThreadLogDir::new_temp("indirect_calls");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let result = ctx
            .eval_script(
                &mut doc,
                r#"
            const helpers = { merge: Object.assign };
            let order = "";
            function mark(n) { order += n; return n; }
            function invoke(n) { mark("c"); return n; }
            const opts = (0, helpers.merge)({}, {enabled: false}, {enabled: true});
            const result = (mark("a"), invoke)(mark("b"));
            opts.enabled === true && order === "abc" && result === "b";
        "#,
            )
            .unwrap();
        assert_eq!(result, ScriptValue::Bool(true));
        assert_eq!(
            ctx.eval_script(&mut doc, "(0, 42)()").unwrap_err().code,
            "SCRIPT_TYPE_ERROR"
        );
    }

    #[test]
    fn prototype_lookup_preserves_direct_parent_constructors() {
        let _logs = ScopedThreadLogDir::new_temp("prototype_parent");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let result = ctx
            .eval_script(
                &mut doc,
                r#"
            class Base {}
            class Mid extends Base {}
            class Leaf extends Mid {}
            function Legacy() {}
            Legacy.prototype = Object.create(Mid.prototype);
            Legacy.prototype.constructor = Legacy;
            [Mid, Base].includes(Object.getPrototypeOf(Leaf.prototype).constructor) &&
            Object.getPrototypeOf(Leaf) === Mid &&
            Object.getPrototypeOf(Mid.prototype).constructor === Base &&
            Object.getPrototypeOf(Legacy.prototype).constructor === Mid &&
            Object.getPrototypeOf(Object.create(Base.prototype)).constructor === Base &&
            Object.getPrototypeOf(Object.prototype) === null;
        "#,
            )
            .unwrap();
        assert_eq!(result, ScriptValue::Bool(true));
    }

    #[test]
    fn when_defined_waits_for_the_matching_constructor() {
        let _logs = ScopedThreadLogDir::new_temp("custom_elements_pending");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        ctx.eval_script(
            &mut doc,
            r#"
            let seen = 0;
            function Ready() {}
            customElements.whenDefined("x-ready").then(function(c){if(c === Ready) seen += 1;});
            customElements.whenDefined("x-ready").then(function(c){if(c === Ready) seen += 2;});
            customElements.whenDefined("x-other").then(function(){seen += 16;});
        "#,
        )
        .unwrap();
        assert_eq!(
            ctx.eval_script(&mut doc, "seen").unwrap(),
            ScriptValue::Number(0.0)
        );
        ctx.eval_script(
            &mut doc,
            r#"
            customElements.define("x-ready", Ready);
            customElements.whenDefined("x-ready").then(function(c){if(c === Ready) seen += 4;});
        "#,
        )
        .unwrap();
        assert_eq!(
            ctx.eval_script(&mut doc, "seen").unwrap(),
            ScriptValue::Number(7.0)
        );
    }

    #[test]
    fn large_applications_can_define_more_than_a_thousand_custom_elements() {
        let _logs = ScopedThreadLogDir::new_temp("custom_elements_many");
        let limits = ResourceLimits::browsing();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let defined = ctx
            .eval_script(
                &mut doc,
                r#"
                for (var i = 0; i < 1500; i++) {
                    customElements.define("x-many-" + i, function() {});
                }
                var count = 0;
                for (var j = 0; j < 1500; j++) {
                    if (typeof customElements.get("x-many-" + j) === "function") count++;
                }
                count
            "#,
            )
            .unwrap();
        assert_eq!(defined, ScriptValue::Number(1500.0));
    }

    #[test]
    fn duplicate_custom_element_definitions_throw_a_catchable_error() {
        let _logs = ScopedThreadLogDir::new_temp("custom_elements_duplicate");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let caught = ctx
            .eval_script(
                &mut doc,
                r#"
                function First() {}
                customElements.define("x-twice", First);
                var name = "";
                try { customElements.define("x-twice", function() {}); }
                catch (e) { name = e.name; }
                name + ":" + (customElements.get("x-twice") === First)
            "#,
            )
            .unwrap();
        assert_eq!(caught, ScriptValue::String("NotSupportedError:true".into()));
    }

    #[test]
    fn observed_attribute_changes_reach_attribute_changed_callback() {
        let _logs = ScopedThreadLogDir::new_temp("custom_elements_attributes");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let seen = ctx
            .eval_script(
                &mut doc,
                r#"
                var log = [];
                var early = document.createElement("x-watch");
                early.setAttribute("mode", "a");
                early.setAttribute("other", "z");
                document.body.appendChild(early);
                class Watch extends HTMLElement {
                    attributeChangedCallback(name, oldValue, newValue) {
                        log.push(name + ":" + oldValue + ">" + newValue);
                    }
                    connectedCallback() { log.push("connected"); }
                }
                Watch.observedAttributes = ["mode", "disable-upgrade"];
                customElements.define("x-watch", Watch);
                early.setAttribute("mode", "b");
                early.setAttribute("other", "y");
                early.setAttribute("disable-upgrade", "true");
                early.removeAttribute("disable-upgrade");
                log.join(",")
            "#,
            )
            .unwrap();
        assert_eq!(
            seen,
            ScriptValue::String(
                "mode:null>a,connected,mode:a>b,disable-upgrade:null>true,disable-upgrade:true>null"
                    .into()
            )
        );
    }

    #[test]
    fn inherited_es5_observed_attributes_are_read_at_definition() {
        let _logs = ScopedThreadLogDir::new_temp("custom_elements_es5_attributes");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let seen = ctx
            .eval_script(
                &mut doc,
                r#"
                var log = [];
                function inherits(F, q) {
                    F.prototype = Object.create(q.prototype);
                    F.prototype.constructor = F;
                    Object.setPrototypeOf(F, q);
                }
                var Base = function() { return HTMLElement.call(this) || this; };
                inherits(Base, HTMLElement);
                Object.defineProperties(Base, {
                    observedAttributes: { configurable: true, get: function() { return ["state"]; } }
                });
                Base.prototype.attributeChangedCallback = function(name, oldValue, newValue) {
                    log.push(name + "=" + newValue);
                };
                var App = function() { return Base.apply(this, arguments) || this; };
                inherits(App, Base);
                customElements.define("x-es5-app", App);
                var el = document.createElement("x-es5-app");
                document.body.appendChild(el);
                el.setAttribute("state", "on");
                log.join(",")
            "#,
            )
            .unwrap();
        assert_eq!(seen, ScriptValue::String("state=on".into()));
    }

    #[test]
    fn a_page_can_wrap_custom_elements_define() {
        let _logs = ScopedThreadLogDir::new_temp("custom_elements_wrapped");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let seen = ctx
            .eval_script(
                &mut doc,
                r#"
                var names = [];
                var original = customElements.define;
                customElements.define = function(name, ctor) {
                    names.push(name);
                    return original.call(customElements, name, ctor);
                };
                customElements.define("x-wrapped", function() {});
                names.join(",") + ":" + typeof customElements.get("x-wrapped")
            "#,
            )
            .unwrap();
        assert_eq!(seen, ScriptValue::String("x-wrapped:function".into()));
    }

    #[test]
    fn supports_promise_static_methods_legacy_init_event_symbol_and_custom_elements() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_stage8_promise_symbol");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);

        let val = ctx
            .eval_script(
                &mut doc,
                r#"
                const nativePromise = Promise.toString().includes("native code");
                const ev = document.createEvent("Event");
                ev.initEvent("yt-navigate", true, false);
                const s1 = Symbol("a");
                const s2 = Symbol("a");
                const symUnique = s1 !== s2 && Symbol.for("x") === Symbol.for("x");
                customElements.define("yt-test", class extends HTMLElement {});
                const hasCustom = typeof customElements.get("yt-test") === "function";
                `${nativePromise}|${ev.type}|${ev.bubbles}|${symUnique}|${Symbol.iterator}|${hasCustom}`;
                "#,
            )
            .expect("eval stage 8 promise/symbol/customElements");
        assert_eq!(
            val,
            ScriptValue::String("true|yt-navigate|true|true|@@iterator|true".into())
        );
    }

    #[test]
    fn supports_plain_object_identity_number_bool_to_string_and_element_remove_listener() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_stage9_identity");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);

        let val = ctx
            .eval_script(
                &mut doc,
                r#"
                const secret = {};
                const alias = secret;
                const other = {};
                const sameId = (secret === alias) && (secret !== other);
                const jsonClean = JSON.stringify({ a: 1 });
                const hex = (255).toString(16);
                const fixed = (3.14159).toFixed(2);
                const boolStr = true.toString();
                const btn = document.getElementById("btn");
                btn.removeEventListener("click", () => {});
                `${sameId}|${jsonClean}|${hex}|${fixed}|${boolStr}`;
                "#,
            )
            .expect("eval stage 9 object identity & primitives");
        assert_eq!(
            val,
            ScriptValue::String("true|{\"a\":1}|ff|3.14|true".into())
        );
    }

    #[test]
    fn supports_es5_function_prototypes_and_object_prototype_helpers() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_stage10_prototypes");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);

        let val = ctx
            .eval_script(
                &mut doc,
                r#"
                function Widget(name) { this.name = name; }
                Widget.prototype.describe = function(prefix) { return prefix + ":" + this.name; };
                const w = new Widget("yt");
                const desc = w.describe("ok");

                const hasOwn1 = Object.prototype.hasOwnProperty.call({ a: 1 }, "a");
                const hasOwn2 = Object.prototype.hasOwnProperty.call({ a: 1 }, "b");
                const hasOwnDirect = ({ x: 5 }).hasOwnProperty("x");
                const tagArr = Object.prototype.toString.call([1, 2]);
                const tagRe = Object.prototype.toString.call(/abc/);
                `${desc}|${hasOwn1}|${hasOwn2}|${hasOwnDirect}|${tagArr}|${tagRe}`;
                "#,
            )
            .expect("eval stage 10 prototypes");
        assert_eq!(
            val,
            ScriptValue::String("ok:yt|true|false|true|[object Array]|[object RegExp]".into())
        );
    }

    #[test]
    fn supports_es5_object_create_inheritance_and_primitive_has_own_property() {
        let _log_scope = ScopedThreadLogDir::new_temp("script_stage11_es5_inherit");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);

        let val = ctx
            .eval_script(
                &mut doc,
                r#"
                function Parent() {}
                Parent.prototype.greet = function() { return "hi"; };
                function Child() {}
                Child.prototype = Object.create(Parent.prototype);
                Child.prototype.extra = function() { return "!"; };
                const c = new Child();
                const res = c.greet() + c.extra();
                const arrHas = [10, 20].hasOwnProperty(1) && ![10].hasOwnProperty(5);
                const strHas = "ab".hasOwnProperty(0);
                `${res}|${arrHas}|${strHas}`;
                "#,
            )
            .expect("eval stage 11 es5 inheritance");
        assert_eq!(val, ScriptValue::String("hi!|true|true".into()));
    }

    fn heap_test_limits() -> ResourceLimits {
        let mut limits = ResourceLimits::strict_for_tests();
        limits.max_script_steps = 2_000_000;
        limits.max_script_bytes = 64 * 1024;
        limits
    }

    const KILOBYTE_STRING: &str = r#"
        var s = "";
        for (var i = 0; i < 100; i++) { s += "0123456789"; }
    "#;

    #[test]
    fn replacing_stored_values_does_not_grow_the_script_heap() {
        let _logs = ScopedThreadLogDir::new_temp("heap_replacement");
        let limits = heap_test_limits();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        ctx.eval_script(&mut doc, KILOBYTE_STRING).unwrap();
        let value = ctx
            .eval_script(
                &mut doc,
                r#"
            class Holder { constructor() { this.v = ""; } }
            function Proto() {}
            var holder = new Holder();
            var plain = {};
            var latest = "";
            for (var n = 0; n < 2000; n++) {
                holder.v = s;
                plain.v = s;
                Proto.prototype.v = s;
                latest = s;
            }
            holder.v.length + plain.v.length + Proto.prototype.v.length + latest.length;
        "#,
            )
            .unwrap();
        assert_eq!(value, ScriptValue::Number(4000.0));
        assert!(
            ctx.heap_bytes_used() < limits.max_script_heap_bytes / 2,
            "heap grew to {} bytes",
            ctx.heap_bytes_used()
        );
    }

    #[test]
    fn local_bindings_return_their_heap_when_the_call_ends() {
        let _logs = ScopedThreadLogDir::new_temp("heap_frames");
        let limits = heap_test_limits();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        ctx.eval_script(&mut doc, KILOBYTE_STRING).unwrap();
        let before = ctx.heap_bytes_used();
        let value = ctx
            .eval_script(
                &mut doc,
                r#"
            function measure() { let local = s; const again = local; return again.length; }
            var total = 0;
            for (var n = 0; n < 2000; n++) { total += measure(); }
            total;
        "#,
            )
            .unwrap();
        assert_eq!(value, ScriptValue::Number(2_000_000.0));
        assert!(
            ctx.heap_bytes_used() < before + 64 * 1024,
            "heap grew from {before} to {} bytes",
            ctx.heap_bytes_used()
        );
    }

    #[test]
    fn closures_keep_their_captured_bindings_charged() {
        let _logs = ScopedThreadLogDir::new_temp("heap_closures");
        let limits = heap_test_limits();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        ctx.eval_script(&mut doc, KILOBYTE_STRING).unwrap();
        let err = ctx
            .eval_script(
                &mut doc,
                r#"
            var kept = [];
            function capture() { let local = s; return function() { return local; }; }
            for (var n = 0; n < 2000; n++) { kept.push(capture()); }
        "#,
            )
            .unwrap_err();
        assert_eq!(err.code, "SCRIPT_HEAP_BYTES");
    }

    #[test]
    fn json_methods_can_be_stored_and_called_as_functions() {
        let _logs = ScopedThreadLogDir::new_temp("json_values");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let value = ctx
            .eval_script(
                &mut doc,
                r#"
            var lib = {};
            lib.stringify = window.JSON.stringify;
            var parse = JSON.parse;
            var caught = "";
            try { parse("{bad"); } catch (e) { caught = e.name; }
            typeof JSON.parse + "|" + lib.stringify(parse('[1,{"a":"b"}]')) + "|" + caught;
        "#,
            )
            .unwrap();
        assert_eq!(
            value,
            ScriptValue::String(r#"function|[1,{"a":"b"}]|SyntaxError"#.into())
        );
    }

    #[test]
    fn classic_for_loops_do_not_log_backtracked_syntax_errors() {
        let logs = ScopedThreadLogDir::new_temp("for_backtrack");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let value = ctx
            .eval_script(
                &mut doc,
                "var n = 0; for (var i = 0; i < 3; i++) { n++; } for (; n < 5;) { n++; } n;",
            )
            .unwrap();
        assert_eq!(value, ScriptValue::Number(5.0));
        let medium = std::fs::read_to_string(logs.path().join("medium.jsonl")).unwrap_or_default();
        assert!(!medium.contains("SCRIPT_SYNTAX_ERROR"), "{medium}");

        let err = ctx
            .eval_script(&mut doc, "for (var = 1; ;) {}")
            .unwrap_err();
        assert_eq!(err.code, "SCRIPT_SYNTAX_ERROR");
        let medium = std::fs::read_to_string(logs.path().join("medium.jsonl")).unwrap_or_default();
        assert!(medium.contains("SCRIPT_SYNTAX_ERROR"), "{medium}");
    }

    #[test]
    fn in_operator_sees_static_accessors_inherited_statics_and_element_members() {
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let value = ctx
            .eval_script(
                &mut doc,
                "function A() {} \
                 Object.defineProperties(A, { template: { get: function () { return 1; } } }); \
                 function B() {} Object.setPrototypeOf(B, A); \
                 var el = document.getElementById('hero'); el.custom = 1; \
                 ['template' in A, 'template' in B, 'missing' in A, 'prototype' in A, \
                  'appendChild' in el, 'custom' in el, 'missing' in el, \
                  'push' in [], 0 in [5], 1 in [5], 'a' in { a: undefined }].join();",
            )
            .unwrap();
        assert_eq!(
            value,
            ScriptValue::String("true,true,false,true,true,true,false,true,true,false,true".into())
        );
    }

    #[test]
    fn tagged_template_literals_pass_array_and_expressions() {
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let value = ctx
            .eval_script(
                &mut doc,
                "function tag(parts, a, b) { return parts.join('|') + ':' + a + ':' + b; } \
                 function plain(parts) { return parts.join(''); } \
                 let cond = ''; if (true) `ok`; \
                 tag`hi ${1 + 2} mid ${'x'}!` + '|' + plain`abc`;",
            )
            .unwrap();
        assert_eq!(value, ScriptValue::String("hi | mid |!:3:x|abc".into()));
    }

    #[test]
    fn large_ascii_and_utf8_string_slicing_and_indexing_are_accurate() {
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let value = ctx
            .eval_script(
                &mut doc,
                "const a = 'abcdef'.repeat(40); \
                 const u = ('abçé😀').repeat(40); \
                 [a.length, a[200], a.charAt(200), a.charCodeAt(200), a.slice(198, 204), \
                  u.length, u[197], u[199], u.charCodeAt(197), u.slice(195, 200), u.substring(196, 199)].join('|');",
            )
            .unwrap();
        assert_eq!(
            value,
            ScriptValue::String("240|c|c|99|abcdef|200|ç|😀|231|abçé😀|bçé".into())
        );
    }

    #[test]
    fn script_type_error_includes_callee_expression_and_origin() {
        let _logs = ScopedThreadLogDir::new_temp("type_err_ctx");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let err = ctx
            .eval_script(
                &mut doc,
                "function run() { const s = 'abc'; return s.join(','); } run();",
            )
            .unwrap_err();
        assert_eq!(err.code, "SCRIPT_TYPE_ERROR");
        assert!(err.message.contains("calling s.join"), "{}", err.message);
        assert!(err.message.contains("line 1:"), "{}", err.message);
    }

    #[test]
    fn multiline_script_error_reports_line_and_column() {
        let _logs = ScopedThreadLogDir::new_temp("line_col_err");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = build_sample_doc(limits);
        let mut ctx = ScriptContext::new(limits);
        let err = ctx
            .eval_script(&mut doc, "let a = 1;\nlet b = 2;\nfor (var = 1;;) {}")
            .unwrap_err();
        assert_eq!(err.code, "SCRIPT_SYNTAX_ERROR");
        assert!(err.message.contains("line 3:"), "{}", err.message);
    }
}
