//! Runs page scripts on a thread with a large native stack.
//!
//! The script interpreter is recursive, so deep JavaScript call chains (component renderers
//! such as YouTube's walk their whole tree recursively) need much more native stack than the
//! caller's thread has: a Windows main thread has 1 MiB, and threads of async runtimes a few
//! MiB. Every script entry point of a page (loading, timers, events, `eval_script`) therefore
//! runs on a scoped worker with [`SCRIPT_STACK_BYTES`] of stack, and tells the script context
//! how much of it calls may use, so that a runaway recursion stops with a call depth error
//! instead of overflowing the stack. The stack is reserved address space: only the pages a
//! script actually reaches are committed.
//!
//! Inside the content sandbox no thread is started: a content process runs its whole request
//! loop on the large stack, and scripts get what is left of it. Elsewhere in the sandbox
//! scripts run on the calling thread with the script context's default stack budget.
use std::cell::Cell;

use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_script::ScriptContext;

thread_local! {
    /// Where the stack of this thread started, when it is a thread with the script stack.
    static SCRIPT_STACK_TOP: Cell<Option<usize>> = const { Cell::new(None) };
}

/// An address on the current stack, to measure how much of it is in use.
fn stack_position() -> usize {
    let marker = 0u8;
    std::ptr::from_ref(std::hint::black_box(&marker)) as usize
}

/// How much stack script calls may still use on this thread, when it is a thread with the
/// script stack: the budget less what the frames below this call already use.
pub(crate) fn remaining_script_stack() -> Option<usize> {
    SCRIPT_STACK_TOP
        .get()
        .map(|top| SCRIPT_STACK_BUDGET.saturating_sub(top.abs_diff(stack_position())))
}

/// The stack reserved for the thread that runs scripts.
pub(crate) const SCRIPT_STACK_BYTES: usize = 256 * 1024 * 1024;

/// How much of [`SCRIPT_STACK_BYTES`] script calls may use; the rest is left for the frames
/// of the engine and for the native code a script call reaches (parsing, layout queries).
pub(crate) const SCRIPT_STACK_BUDGET: usize = SCRIPT_STACK_BYTES - 32 * 1024 * 1024;

/// Start a script worker outside the sandbox, inheriting the caller's log directory.
pub(crate) fn spawn_worker<'scope, 'env: 'scope, T: Send + 'scope>(
    scope: &'scope std::thread::Scope<'scope, 'env>,
    work: impl FnOnce() -> T + Send + 'scope,
) -> std::io::Result<std::thread::ScopedJoinHandle<'scope, T>> {
    let log_dir = lumen_error::thread_log_dir_override();
    std::thread::Builder::new()
        .name("lumen-scripts".into())
        .stack_size(SCRIPT_STACK_BYTES)
        .spawn_scoped(scope, move || {
            lumen_error::set_thread_log_dir_override(log_dir);
            SCRIPT_STACK_TOP.set(Some(stack_position()));
            work()
        })
}

/// Runs `work` on a thread with a large stack and returns its result. `what` names the work
/// in the error written when the thread cannot run it.
pub(crate) fn run_on_script_stack<T, F>(what: &str, work: F) -> Result<T, LumenError>
where
    T: Send,
    F: FnOnce() -> T + Send,
{
    if crate::sandbox::is_content_sandbox_active() {
        return Ok(work());
    }
    std::thread::scope(|scope| {
        let worker = spawn_worker(scope, work);
        let failure = match worker {
            Ok(handle) => match handle.join() {
                Ok(result) => return Ok(result),
                Err(_) => "panicked",
            },
            Err(_) => "could not be started",
        };
        Err(record(
            ErrorTier::High,
            Subsystem::Script,
            "SCRIPT_WORKER_FAILED",
            format!("the script thread for {what} {failure}"),
        ))
    })
}

/// Runs `work` with `ctx` on the script thread, with the stack budget of that thread. Already
/// on that thread (a content process), it runs here with what is left of the stack; elsewhere
/// in the sandbox, here with the default budget.
pub(crate) fn with_script_stack<T, F>(
    ctx: &mut ScriptContext,
    what: &str,
    work: F,
) -> Result<T, LumenError>
where
    T: Send,
    F: FnOnce(&mut ScriptContext) -> T + Send,
{
    if let Some(budget) = remaining_script_stack() {
        ctx.set_stack_budget(budget);
        let result = work(ctx);
        ctx.reset_stack_budget();
        return Ok(result);
    }
    if crate::sandbox::is_content_sandbox_active() {
        return Ok(work(ctx));
    }
    run_on_script_stack(what, move || {
        ctx.set_stack_budget(SCRIPT_STACK_BUDGET);
        let result = work(ctx);
        ctx.reset_stack_budget();
        result
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_dom::Document;
    use lumen_limits::ResourceLimits;

    #[test]
    fn deep_recursion_runs_on_the_script_stack() {
        let mut limits = ResourceLimits::browsing();
        limits.max_script_call_depth = 2_000;
        let mut doc = Document::new(limits);
        let mut ctx = ScriptContext::new(limits);
        let result = with_script_stack(&mut ctx, "a test", |ctx| {
            ctx.eval_script(
                &mut doc,
                "function d(n) { return n > 0 ? d(n - 1) + 1 : 0; } d(1500);",
            )
        })
        .unwrap()
        .unwrap();
        assert_eq!(result.to_js_string(), "1500");
    }

    #[test]
    fn a_content_process_gives_scripts_the_rest_of_its_large_stack() {
        // A content process runs its request loop on the script stack and inside the sandbox;
        // scripts there must get that stack, not the budget of an ordinary thread.
        let result = run_on_script_stack("a test", || {
            let _sandbox = crate::sandbox::ScopedSandboxGuard::new(
                crate::sandbox::SandboxPolicy::strict_content(&ResourceLimits::browsing()),
            );
            assert!(crate::sandbox::is_content_sandbox_active());
            let budget = remaining_script_stack().expect("on the script stack");
            assert!(budget > SCRIPT_STACK_BUDGET / 2 && budget <= SCRIPT_STACK_BUDGET);
            let mut limits = ResourceLimits::browsing();
            limits.max_script_call_depth = 2_000;
            let mut doc = Document::new(limits);
            let mut ctx = ScriptContext::new(limits);
            with_script_stack(&mut ctx, "a test", |ctx| {
                ctx.eval_script(
                    &mut doc,
                    "function d(n) { return n > 0 ? d(n - 1) + 1 : 0; } d(1500);",
                )
            })
        })
        .unwrap()
        .unwrap()
        .unwrap();
        assert_eq!(result.to_js_string(), "1500");
        assert!(remaining_script_stack().is_none());
    }

    #[test]
    fn runaway_recursion_stops_with_a_call_depth_error() {
        let mut limits = ResourceLimits::browsing();
        limits.max_script_call_depth = usize::MAX;
        let mut doc = Document::new(limits);
        let mut ctx = ScriptContext::new(limits);
        // Without the script stack the default budget applies; either way it must not crash.
        let err = ctx
            .eval_script(&mut doc, "function f() { return f(); } f();")
            .unwrap_err();
        assert_eq!(err.code, "SCRIPT_CALL_DEPTH");
        assert!(err.message.contains("native stack"), "{}", err.message);
    }
}
