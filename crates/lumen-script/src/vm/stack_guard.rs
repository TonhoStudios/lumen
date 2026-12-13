//! Keeps script recursion within the native stack of the thread that runs it.
//!
//! The interpreter evaluates JavaScript recursively, so every script call also uses the stack
//! of the Rust thread. How much depends on the build (an optimized build uses about 10 KiB a
//! call, a debug build more than 100 KiB) and on the thread (1 MiB for a Windows main thread,
//! a few MiB for others). Running out of it aborts the whole process. The call depth limit
//! alone cannot prevent that, so each call also measures the stack used since the outermost
//! script call on this thread and stops with the call depth error before the stack budget
//! of the thread is spent. Embedders that run scripts on a thread with a large stack raise
//! the budget with [`ScriptContext::set_stack_budget`](super::ScriptContext::set_stack_budget).
use std::thread::ThreadId;

/// The budget used when the embedder did not say how large the thread's stack is. An
/// optimized build stays within a 1 MiB Windows main thread; a debug build, whose frames are
/// much larger, assumes the 2 MiB threads Rust and async runtimes start.
pub(crate) const DEFAULT_STACK_BUDGET: usize = if cfg!(debug_assertions) {
    1536 * 1024
} else {
    640 * 1024
};

/// Where the outermost script call of the current thread started.
#[derive(Debug, Clone, Default)]
pub(crate) struct StackGuard {
    thread: Option<ThreadId>,
    /// The highest (outermost) stack address seen for a first-level call on `thread`.
    base: usize,
}

/// An address on the current stack: the stack grows down on every supported platform.
#[inline(never)]
fn stack_address() -> usize {
    let marker = 0u8;
    std::hint::black_box(std::ptr::addr_of!(marker)) as usize
}

impl StackGuard {
    /// Records the stack position of a call at `depth` (1 for the outermost call) and returns
    /// how many bytes of stack the script calls on this thread use now.
    pub(crate) fn used(&mut self, depth: usize) -> usize {
        let here = stack_address();
        let thread = std::thread::current().id();
        if self.thread != Some(thread) {
            self.thread = Some(thread);
            self.base = here;
        } else if depth <= 1 && here > self.base {
            self.base = here;
        }
        self.base.saturating_sub(here)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[inline(never)]
    fn nested(guard: &mut StackGuard, levels: usize) -> usize {
        let pad = std::hint::black_box([0u8; 512]);
        if levels == 0 {
            return guard.used(2) + usize::from(pad[0]);
        }
        nested(guard, levels - 1)
    }

    #[test]
    fn deeper_calls_use_more_stack() {
        let mut guard = StackGuard::default();
        assert_eq!(guard.used(1), 0);
        let shallow = nested(&mut guard, 1);
        let deep = nested(&mut guard, 20);
        assert!(deep > shallow, "{deep} <= {shallow}");
        assert!(deep >= 20 * 512, "{deep}");
    }
}
