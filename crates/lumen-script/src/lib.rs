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
            fetch("data:application/json,%7B%22n%22%3A7%7D").then((r) => {
                const parsed = r.json();
                fetchedData = String(parsed.n) + ":" + String(calc);
            });

            let fetchedCb = "";
            fetch("/api/metrics.json", (r) => {
                if (r.ok && r.status === 200) {
                    const m = r.json();
                    fetchedCb = JSON.stringify({ len: m.bars.length, ok: m.ok });
                }
            });

            let denied = "";
            fetch("file:///etc/passwd").catch((err) => {
                denied = err;
            });

            document.getElementById("out").textContent = fetchedData + "|" + fetchedCb + "|" + denied;
            "##,
        )
        .expect("canvas, math, json and fetch script must succeed");

        let out_text = doc.text_content(out);
        assert!(
            out_text.starts_with("7:20|{\"len\":2,\"ok\":true}|FETCH_ORIGIN_DENIED"),
            "unexpected output text: {out_text}"
        );
        let surface = doc
            .canvas_surface(canvas)
            .expect("canvas surface should be allocated");
        assert_eq!(surface.width, 80);
        assert_eq!(surface.height, 40);
        assert!(
            surface.rgba_pixels.chunks_exact(4).any(|px| px[3] > 0),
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
}
