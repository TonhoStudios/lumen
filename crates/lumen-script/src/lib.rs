#![forbid(unsafe_code)]

//! Safe, fuel- and memory-bounded embedded scripting layer for Lumen.
//!
//! Executes inline `<script>` blocks inside the untrusted content domain with zero `unsafe` code,
//! zero external dependencies, deterministic `BudgetCounter` fuel limits (`max_script_steps`),
//! recursion caps (`max_script_call_depth`), and heap budgets (`max_script_heap_bytes`).

mod ast;
mod dom_api;
mod lexer;
mod parser;
mod vm;

use lumen_dom::Document;
use lumen_error::LumenError;
use lumen_limits::ResourceLimits;

pub use vm::{ScriptContext, ScriptEvent, ScriptEventKind, ScriptValue};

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
        return (ctx, Vec::new());
    }
    let mut warnings = Vec::new();
    for source in scripts {
        if let Err(err) = ctx.eval_script(doc, &source) {
            warnings.push(err);
        }
    }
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
        assert_eq!(val, ScriptValue::String("Total=18".to_string()));
        assert_eq!(ctx.console_logs(), &["ok Total=18".to_string()]);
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
        assert_eq!(joined, ScriptValue::String("t0,raf:16,t30:ok".to_string()));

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
}
