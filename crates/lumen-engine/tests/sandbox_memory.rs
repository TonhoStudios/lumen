//! The operating system holds every content process to `max_sandbox_memory_bytes`: a content
//! process that goes over it is stopped, the host reports `SANDBOX_MEMORY_BYTES`, and the
//! supervisor carries on with a fresh process.

use std::fs;

use lumen_engine::{maybe_run_sandbox_worker_from_env, RenderOptions, SandboxSupervisor};
use lumen_error::{ErrorTier, ScopedThreadLogDir};
use lumen_limits::ResourceLimits;

const MIB: usize = 1024 * 1024;

/// Host limits for these tests: the default profile, which content processes also use, with
/// a memory limit of `memory_mib` MiB.
fn options(memory_mib: usize) -> RenderOptions {
    RenderOptions {
        width: 400,
        height: 300,
        limits: ResourceLimits {
            max_sandbox_memory_bytes: memory_mib * MIB,
            ..ResourceLimits::default()
        },
    }
}

/// A document of nearly 4 MiB of text. Receiving it, keeping it and parsing it takes the
/// content process several copies of it.
fn large_document() -> String {
    let paragraph = format!("<p>{}</p>", "lumen ".repeat(5_000));
    let mut html = String::from("<!doctype html><body>");
    while html.len() + paragraph.len() < 4 * MIB - 64 {
        html.push_str(&paragraph);
    }
    html
}

#[test]
fn a_content_process_over_its_memory_limit_is_stopped_and_replaced() {
    if maybe_run_sandbox_worker_from_env() {
        return;
    }
    let logs = ScopedThreadLogDir::new_temp("sandbox_memory_over");
    let mut supervisor = SandboxSupervisor::spawn_for_test(
        options(16),
        "a_content_process_over_its_memory_limit_is_stopped_and_replaced",
    )
    .expect("a content process starts within 16 MiB, as in the strict profile");
    let first_pid = supervisor.worker_pid();

    let err = supervisor
        .render_html(&large_document())
        .expect_err("a document that needs more than the limit is not rendered");
    assert_eq!(err.code, "SANDBOX_MEMORY_BYTES", "{err:?}");
    assert_eq!(err.tier, ErrorTier::High);
    let high = fs::read_to_string(logs.path().join("high.jsonl")).expect("high log");
    assert!(high.contains("SANDBOX_MEMORY_BYTES"));
    assert!(high.contains("went over its memory limit of 16777216 bytes"));

    // A fresh process takes its place and renders what fits.
    assert_ne!(supervisor.worker_pid(), first_pid);
    assert_eq!(supervisor.restart_count(), 1);
    let out = supervisor
        .render_html("<!doctype html><body style='background:#123456'>")
        .expect("the replacement renders a small page");
    assert_eq!(out.framebuffer.pixel(10, 10), Some([0x12, 0x34, 0x56, 255]));
}

#[test]
fn a_content_process_that_cannot_start_within_its_limit_is_refused() {
    if maybe_run_sandbox_worker_from_env() {
        return;
    }
    let _logs = ScopedThreadLogDir::new_temp("sandbox_memory_start");
    let Err(err) = SandboxSupervisor::spawn_for_test(
        options(1),
        "a_content_process_that_cannot_start_within_its_limit_is_refused",
    ) else {
        panic!("a content process ran in 1 MiB");
    };
    assert_eq!(err.code, "SANDBOX_MEMORY_BYTES", "{err:?}");
}

#[test]
fn a_content_process_within_its_limit_renders_normally() {
    if maybe_run_sandbox_worker_from_env() {
        return;
    }
    let _logs = ScopedThreadLogDir::new_temp("sandbox_memory_within");
    let mut supervisor = SandboxSupervisor::spawn_for_test(
        options(256),
        "a_content_process_within_its_limit_renders_normally",
    )
    .expect("spawn");
    let pid = supervisor.worker_pid();
    let out = supervisor
        .render_html(&large_document())
        .expect("the same document fits in 256 MiB");
    assert!(out.metrics.display_items > 0);
    assert_eq!(supervisor.worker_pid(), pid);
    assert_eq!(supervisor.restart_count(), 0);
}
