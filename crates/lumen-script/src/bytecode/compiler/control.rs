//! Abrupt completions and exception handling, including shared finally blocks.

use super::*;

#[derive(Clone, Copy)]
pub(super) enum Cleanup {
    Iterator(u16),
    Try(usize),
}

struct Protected {
    start: Option<u32>,
    catch_reg: Option<Reg>,
    catches: bool,
    priority: u32,
    parts: Vec<usize>,
}

#[derive(Default)]
pub(super) struct Guard {
    handlers: Vec<Protected>,
    finalizer: Option<usize>,
}

pub(super) struct Finalizer {
    resume: Reg,
    jumps: Vec<usize>,
}

impl Compiler {
    fn push_guard(
        &mut self,
        handlers: Vec<(bool, Option<Reg>)>,
        finalizer: Option<usize>,
    ) -> Option<usize> {
        let id = self.guards.len();
        let base = u32::try_from(id).ok()?.checked_mul(2)?;
        let start = self.here()?;
        let handlers = handlers
            .into_iter()
            .map(|(catches, catch_reg)| Protected {
                start: Some(start),
                catch_reg,
                catches,
                priority: base + u32::from(catches),
                parts: Vec::new(),
            })
            .collect();
        self.guards.push(Guard {
            handlers,
            finalizer,
        });
        self.cleanups.push(Cleanup::Try(id));
        Some(id)
    }

    fn pause_guard(&mut self, id: usize) -> Option<()> {
        let now = self.here()?;
        let guard = self.guards.get_mut(id)?;
        for handler in &mut guard.handlers {
            if let Some(start) = handler.start.take() {
                if start != now {
                    handler.parts.push(self.handlers.len());
                    self.handlers.push(TryHandler {
                        start,
                        end: now,
                        catch_pc: 0,
                        catch_reg: handler.catch_reg,
                        catches: handler.catches,
                        priority: handler.priority,
                    });
                }
            }
        }
        Some(())
    }

    fn resume_guard(&mut self, id: usize) -> Option<()> {
        let now = self.here()?;
        for handler in &mut self.guards.get_mut(id)?.handlers {
            handler.start = Some(now);
        }
        Some(())
    }

    fn finish_guard(&mut self, id: usize) -> Option<()> {
        self.cleanups.pop()?;
        self.pause_guard(id)
    }

    fn target_guard(&mut self, id: usize, catches: bool, target: u32) -> Option<()> {
        let guard = self.guards.get(id)?;
        for handler in &guard.handlers {
            if handler.catches == catches {
                for &part in &handler.parts {
                    self.handlers.get_mut(part)?.catch_pc = target;
                }
            }
        }
        Some(())
    }

    fn enter_finalizer(&mut self, id: usize) -> Option<()> {
        let resume = self.finalizers.get(id)?.resume;
        let back = self.here()?.checked_add(2)?;
        self.emit(Op::Number {
            dst: resume,
            value: f64::from(back),
        })?;
        let jump = self.emit(Op::Jump { to: 0 })?;
        self.finalizers.get_mut(id)?.jumps.push(jump);
        Some(())
    }

    pub(super) fn has_active_finally(&self) -> bool {
        self.cleanups.iter().any(|cleanup| match cleanup {
            Cleanup::Try(id) => self
                .guards
                .get(*id)
                .is_some_and(|guard| guard.finalizer.is_some()),
            Cleanup::Iterator(_) => false,
        })
    }

    /// Leaves loops and try statements from the inside out: closes iterators and runs each
    /// finally block in the order the tree walker leaves them.
    pub(super) fn unwind(&mut self, keep: usize) -> Option<()> {
        let leaving = self.cleanups.get(keep..)?;
        if leaving
            .iter()
            .all(|cleanup| matches!(cleanup, Cleanup::Iterator(_)))
        {
            for index in (keep..self.cleanups.len()).rev() {
                if let Cleanup::Iterator(iterator) = self.cleanups[index] {
                    self.emit(Op::IterClose { iterator })?;
                }
            }
            return Some(());
        }
        let original = leaving.to_vec();
        for &cleanup in original.iter().rev() {
            self.cleanups.pop();
            match cleanup {
                Cleanup::Iterator(iterator) => {
                    self.emit(Op::IterClose { iterator })?;
                }
                Cleanup::Try(id) => {
                    self.pause_guard(id)?;
                    if let Some(finalizer) = self.guards.get(id)?.finalizer {
                        self.enter_finalizer(finalizer)?;
                    }
                }
            }
        }
        self.cleanups.extend_from_slice(&original);
        for cleanup in original {
            if let Cleanup::Try(id) = cleanup {
                self.resume_guard(id)?;
            }
        }
        Some(())
    }

    pub(super) fn try_stmt(
        &mut self,
        try_block: &[Stmt],
        catch_param: Option<&JsStr>,
        catch_block: Option<&[Stmt]>,
        finally_block: Option<&[Stmt]>,
    ) -> Option<()> {
        if catch_block.is_none() && finally_block.is_none() {
            return None;
        }
        let finalizer = if finally_block.is_some() {
            let resume = self.temp()?;
            self.finalizers.push(Finalizer {
                resume,
                jumps: Vec::new(),
            });
            Some(self.finalizers.len() - 1)
        } else {
            None
        };
        let exception = if finalizer.is_some() {
            Some(self.temp()?)
        } else {
            None
        };

        // The catch binding belongs to the catch scope, which is opened after the try block.
        // Reserve its register now so the handler knows where to put the exception.
        let catch_reg = match (catch_block, catch_param) {
            (Some(_), Some(name)) => {
                if is_reserved(name) {
                    return None;
                }
                let reg = Reg::try_from(self.next_lexical).ok()?;
                self.next_lexical += 1;
                Some(reg)
            }
            _ => None,
        };

        let mut try_handlers = Vec::new();
        if catch_block.is_some() {
            try_handlers.push((true, catch_reg));
        }
        if finalizer.is_some() {
            try_handlers.push((false, exception));
        }
        let try_guard = self.push_guard(try_handlers, finalizer)?;
        self.enter_scope()?;
        for stmt in try_block {
            self.stmt(stmt)?;
        }
        self.leave_scope();
        self.finish_guard(try_guard)?;

        let mut normal = vec![self.emit(Op::Jump { to: 0 })?];
        let mut catch_guard = None;
        if let Some(catch_block) = catch_block {
            let catch_pc = self.here()?;
            self.target_guard(try_guard, true, catch_pc)?;
            if finalizer.is_some() {
                catch_guard = Some(self.push_guard(vec![(false, exception)], finalizer)?);
            }
            self.enter_scope()?;
            if let (Some(name), Some(reg)) = (catch_param, catch_reg) {
                self.declare_scope_binding(name, reg)?;
            }
            for stmt in catch_block {
                self.stmt(stmt)?;
            }
            self.leave_scope();
            if let Some(id) = catch_guard {
                self.finish_guard(id)?;
            }
        } else {
            // Without a catch the try block falls straight into the normal completion.
            let jump = normal.pop()?;
            self.patch_here(jump)?;
        }

        for jump in normal {
            self.patch_here(jump)?;
        }

        if let (Some(finally_block), Some(id), Some(exception)) =
            (finally_block, finalizer, exception)
        {
            self.enter_finalizer(id)?;
            let end = self.emit(Op::Jump { to: 0 })?;

            let exception_pc = self.here()?;
            self.target_guard(try_guard, false, exception_pc)?;
            if let Some(guard) = catch_guard {
                self.target_guard(guard, false, exception_pc)?;
            }
            self.enter_finalizer(id)?;
            self.emit(Op::Throw { src: exception })?;

            let entry = self.here()?;
            let jumps = std::mem::take(&mut self.finalizers.get_mut(id)?.jumps);
            for jump in jumps {
                self.patch(jump, entry);
            }
            self.enter_scope()?;
            for stmt in finally_block {
                self.stmt(stmt)?;
            }
            self.leave_scope();
            let resume = self.finalizers.get(id)?.resume;
            self.emit(Op::EndFinally { resume })?;
            self.patch_here(end)?;
        }
        Some(())
    }
}
