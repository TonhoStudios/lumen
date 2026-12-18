use crate::{
    AdaptiveStepPolicy, ResourceSample, ScriptContext, ScriptValue, SimulatedResourceReadings,
    StepBudgetGrantReason, StepBudgetStopReason,
};
use lumen_dom::Document;
use lumen_error::ScopedThreadLogDir;
use lumen_limits::{LimitKind, ResourceLimits};

fn doc_with_body(limits: ResourceLimits) -> Document {
    lumen_html::parse_html("<!doctype html><html><body></body></html>", &limits)
        .expect("parse empty body document")
        .document
}

fn healthy_readings() -> SimulatedResourceReadings {
    SimulatedResourceReadings {
        cpu_ms_per_1k_steps: 1,
        elapsed_ms_per_1k_steps: 2,
        cpu_ms_override: None,
        elapsed_ms_override: None,
        heap_used_bytes_override: Some(1024),
        heap_limit_bytes_override: Some(1024 * 1024),
    }
}

#[test]
fn adaptive_step_budget_is_disabled_by_default() {
    let logs = ScopedThreadLogDir::new_temp("adaptive_budget_default_off");
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    assert!(!ctx.adaptive_step_policy().enabled);

    let err = ctx
        .eval_script(&mut doc, "let i = 0; while (true) { i = i + 1; }")
        .expect_err("fixed budget must stop infinite loop");
    assert_eq!(err.code, LimitKind::ScriptSteps.as_str());
    assert!(
        err.message.contains("reason FIXED_LIMIT"),
        "expected FIXED_LIMIT reason, got: {}",
        err.message
    );
    let stats = ctx.adaptive_step_stats();
    assert!(!stats.enabled);
    assert_eq!(stats.extension_count, 0);
    assert_eq!(
        stats.last_stop_reason,
        Some(StepBudgetStopReason::FixedLimit)
    );
    drop(logs);
}

#[test]
fn simple_script_runs_without_extensions() {
    let logs = ScopedThreadLogDir::new_temp("adaptive_budget_simple");
    let mut limits = ResourceLimits::strict_for_tests();
    limits.max_script_steps = 500;
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.set_adaptive_step_policy(AdaptiveStepPolicy::experimental_from_initial(500));
    ctx.set_simulated_resource_readings(Some(healthy_readings()));

    let value = ctx.eval_script(&mut doc, "20 + 22").expect("simple script");
    assert_eq!(value, ScriptValue::Number(42.0));
    let stats = ctx.adaptive_step_stats();
    assert_eq!(stats.extension_count, 0);
    assert_eq!(stats.total_granted_steps, 0);
    assert!(stats.document_used_steps > 0);
    drop(logs);
}

#[test]
fn distinct_dom_progress_extends_budget_and_logs_low_severity_event() {
    let logs = ScopedThreadLogDir::new_temp("adaptive_budget_dom_progress");
    let limits = ResourceLimits {
        max_script_steps: 400,
        ..Default::default()
    };
    let script = r#"
        const box = document.createElement("div");
        document.body.appendChild(box);
        for (let i = 0; i < 40; i++) {
            const row = document.createElement("p");
            row.textContent = "row-" + i;
            box.appendChild(row);
        }
        box.children.length;
    "#;

    // Baseline: fixed budget cuts the useful batch task short.
    let mut doc_fixed = doc_with_body(limits);
    let mut ctx_fixed = ScriptContext::new(limits);
    let fixed_err = ctx_fixed
        .eval_script(&mut doc_fixed, script)
        .expect_err("fixed 400-step limit should stop table/row construction");
    assert_eq!(fixed_err.code, LimitKind::ScriptSteps.as_str());

    // Adaptive: same initial 400 steps extends gradually up to the absolute cap.
    let mut doc_adaptive = doc_with_body(limits);
    let mut ctx_adaptive = ScriptContext::new(limits);
    ctx_adaptive.set_adaptive_step_policy(AdaptiveStepPolicy {
        enabled: true,
        grant_step_size: 200,
        max_execution_steps: 2_000,
        max_document_steps: 4_000,
        check_margin_steps: 40,
        max_execution_cpu_ms: 250,
        max_execution_elapsed_ms: 500,
        max_heap_pressure_percent: 75,
        device_capacity_scale_percent: 100,
    });
    ctx_adaptive.set_simulated_resource_readings(Some(healthy_readings()));

    let value = ctx_adaptive
        .eval_script(&mut doc_adaptive, script)
        .expect("adaptive budget should let distinct row rendering finish");
    assert_eq!(value, ScriptValue::Number(40.0));

    let stats = ctx_adaptive.adaptive_step_stats();
    assert!(stats.extension_count >= 1);
    assert!(stats.total_granted_steps >= 200);
    let last_ext = stats.last_extension.expect("extension summary recorded");
    assert_eq!(last_ext.reason, StepBudgetGrantReason::ProgressAndHeadroom);
    assert!(last_ext.new_budget > last_ext.previous_budget);

    let low_log = std::fs::read_to_string(logs.path().join("low.jsonl"))
        .expect("extension diagnostic must be written to low.jsonl");
    assert!(low_log.contains("SCRIPT_STEP_BUDGET_EXTENDED"));
    assert!(low_log.contains("PROGRESS_AND_HEADROOM"));
    assert!(!low_log.contains("row-"));
    assert!(!low_log.contains("createElement"));
}

#[test]
fn repetitive_same_node_mutation_stops_with_no_progress() {
    let logs = ScopedThreadLogDir::new_temp("adaptive_budget_same_node");
    let limits = ResourceLimits {
        max_script_steps: 300,
        ..Default::default()
    };
    let script = r#"
        const el = document.createElement("div");
        document.body.appendChild(el);
        for (let i = 0; i < 100; i++) {
            el.textContent = "same-" + i;
        }
    "#;
    let mut doc = doc_with_body(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.set_adaptive_step_policy(AdaptiveStepPolicy {
        enabled: true,
        grant_step_size: 200,
        max_execution_steps: 2_000,
        max_document_steps: 4_000,
        check_margin_steps: 30,
        max_execution_cpu_ms: 250,
        max_execution_elapsed_ms: 500,
        max_heap_pressure_percent: 75,
        device_capacity_scale_percent: 100,
    });
    ctx.set_simulated_resource_readings(Some(healthy_readings()));

    // First extension may happen when the node was just created and appended; subsequent
    // checks see zero new distinct nodes and must terminate with NO_PROGRESS before the cap.
    let err = ctx
        .eval_script(&mut doc, script)
        .expect_err("repetitive overwrite of the same node must stop");
    assert_eq!(err.code, LimitKind::ScriptSteps.as_str());
    assert!(
        err.message.contains("reason NO_PROGRESS"),
        "expected NO_PROGRESS, got: {}",
        err.message
    );
    let stats = ctx.adaptive_step_stats();
    assert!(stats.document_used_steps < 2_000);
    assert_eq!(
        stats.last_stop_reason,
        Some(StepBudgetStopReason::NoProgress)
    );
    drop(logs);
}

#[test]
fn memory_pressure_cpu_and_elapsed_limits_deny_extensions() {
    let logs = ScopedThreadLogDir::new_temp("adaptive_budget_resource_gates");
    let limits = ResourceLimits {
        max_script_steps: 200,
        ..Default::default()
    };

    let cases = [
        (
            SimulatedResourceReadings {
                heap_used_bytes_override: Some(800),
                heap_limit_bytes_override: Some(1_000),
                ..healthy_readings()
            },
            StepBudgetStopReason::MemoryPressure,
        ),
        (
            SimulatedResourceReadings {
                cpu_ms_override: Some(250),
                ..healthy_readings()
            },
            StepBudgetStopReason::CpuBudget,
        ),
        (
            SimulatedResourceReadings {
                elapsed_ms_override: Some(500),
                ..healthy_readings()
            },
            StepBudgetStopReason::ElapsedBudget,
        ),
    ];

    for (readings, expected_reason) in cases {
        let mut doc = Document::new(limits);
        let mut ctx = ScriptContext::new(limits);
        ctx.set_adaptive_step_policy(AdaptiveStepPolicy {
            enabled: true,
            grant_step_size: 200,
            max_execution_steps: 2_000,
            max_document_steps: 4_000,
            check_margin_steps: 20,
            max_execution_cpu_ms: 250,
            max_execution_elapsed_ms: 500,
            max_heap_pressure_percent: 75,
            device_capacity_scale_percent: 100,
        });
        ctx.set_simulated_resource_readings(Some(readings));
        ctx.record_step_progress_units(10);

        let err = ctx
            .eval_script(&mut doc, "let n = 0; while (true) { n = n + 1; }")
            .expect_err("resource gate must block budget extension");
        assert_eq!(err.code, LimitKind::ScriptSteps.as_str());
        assert!(
            err.message.contains(expected_reason.as_str()),
            "expected {}, got: {}",
            expected_reason.as_str(),
            err.message
        );
        assert_eq!(ctx.adaptive_step_stats().extension_count, 0);
    }
    drop(logs);
}

#[test]
fn timers_share_document_step_ceiling() {
    let logs = ScopedThreadLogDir::new_temp("adaptive_budget_timers");
    let limits = ResourceLimits {
        max_script_steps: 400,
        ..Default::default()
    };
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.set_adaptive_step_policy(AdaptiveStepPolicy {
        enabled: true,
        grant_step_size: 100,
        max_execution_steps: 500,
        max_document_steps: 600,
        check_margin_steps: 20,
        max_execution_cpu_ms: 250,
        max_execution_elapsed_ms: 500,
        max_heap_pressure_percent: 75,
        device_capacity_scale_percent: 100,
    });
    ctx.set_simulated_resource_readings(Some(healthy_readings()));

    ctx.eval_script(
        &mut doc,
        r#"
            setInterval(function () {
                let s = 0;
                for (let i = 0; i < 10; i++) { s = s + i; }
            }, 10);
        "#,
    )
    .expect("schedule interval");

    let mut hit_doc_cap = false;
    for _ in 0..10 {
        if let Err(err) = ctx.tick_timers(&mut doc, 10) {
            assert_eq!(err.code, LimitKind::ScriptSteps.as_str());
            assert!(
                err.message.contains("reason DOCUMENT_CAP"),
                "expected DOCUMENT_CAP, got: {}",
                err.message
            );
            hit_doc_cap = true;
            break;
        }
    }
    assert!(hit_doc_cap, "timer chain must eventually hit DOCUMENT_CAP");
    drop(logs);
}

#[test]
fn device_capacity_scale_only_reduces_grant_size() {
    let mut policy = AdaptiveStepPolicy {
        enabled: true,
        grant_step_size: 200,
        max_execution_steps: 1_000,
        max_document_steps: 2_000,
        check_margin_steps: 20,
        max_execution_cpu_ms: 250,
        max_execution_elapsed_ms: 500,
        max_heap_pressure_percent: 75,
        device_capacity_scale_percent: 50,
    };
    assert_eq!(policy.scaled_grant_size(), 100);
    policy.device_capacity_scale_percent = 250;
    assert_eq!(policy.scaled_grant_size(), 200);
    policy.device_capacity_scale_percent = 0;
    assert_eq!(policy.scaled_grant_size(), 0);

    let sample = ResourceSample {
        cpu_ms: 0,
        elapsed_ms: 0,
        heap_used_bytes: 75,
        heap_limit_bytes: 100,
    };
    assert!(sample.exceeds_memory_pressure(75));
    assert!(!sample.exceeds_memory_pressure(76));
}

#[test]
fn execution_cap_stops_even_with_continuous_progress() {
    let logs = ScopedThreadLogDir::new_temp("adaptive_budget_exec_cap");
    let limits = ResourceLimits {
        max_script_steps: 200,
        ..Default::default()
    };
    let mut doc = doc_with_body(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.set_adaptive_step_policy(AdaptiveStepPolicy {
        enabled: true,
        grant_step_size: 150,
        max_execution_steps: 450,
        max_document_steps: 2_000,
        check_margin_steps: 20,
        max_execution_cpu_ms: 250,
        max_execution_elapsed_ms: 500,
        max_heap_pressure_percent: 75,
        device_capacity_scale_percent: 100,
    });
    ctx.set_simulated_resource_readings(Some(healthy_readings()));

    let err = ctx
        .eval_script(
            &mut doc,
            r#"
                while (true) {
                    const el = document.createElement("span");
                    document.body.appendChild(el);
                }
            "#,
        )
        .expect_err("absolute execution cap must terminate continuous DOM growth");
    assert_eq!(err.code, LimitKind::ScriptSteps.as_str());
    assert!(
        err.message.contains("reason EXECUTION_CAP"),
        "expected EXECUTION_CAP, got: {}",
        err.message
    );
    let stats = ctx.adaptive_step_stats();
    assert!(stats.extension_count >= 1);
    assert!(stats.document_used_steps <= 451);
    drop(logs);
}
