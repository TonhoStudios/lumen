//! Iterators of for...of loops in compiled functions.

use super::bytecode_run::Frame;
use super::iteration::ScriptIterator;
use super::*;
use crate::bytecode::Reg;

impl ScriptContext {
    fn bytecode_iterator_slot<'s>(
        &'s mut self,
        frame: &Frame<'_>,
        iterator: u16,
    ) -> Result<&'s mut Option<ScriptIterator>, EvalAbort> {
        let index = frame.iterators.ok_or_else(Self::bytecode_error)?;
        self.bc_iterators
            .get_mut(index)
            .and_then(|slots| slots.get_mut(usize::from(iterator)))
            .ok_or_else(Self::bytecode_error)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_bytecode_iterator(
        &mut self,
        doc: &mut Document,
        frame: &Frame<'_>,
        iterator: u16,
        src: Reg,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<(), EvalAbort> {
        let value = self.bytecode_reg(frame, src);
        let opened = self.open_iterator(doc, &value, fuel, depth, event)?;
        *self.bytecode_iterator_slot(frame, iterator)? = Some(opened);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn next_bytecode_iterator(
        &mut self,
        doc: &mut Document,
        frame: &Frame<'_>,
        iterator: u16,
        dst: Reg,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<bool, EvalAbort> {
        let slot = self.bytecode_iterator_slot(frame, iterator)?;
        // Keep the stored iterator in place while stepping so the collector still sees it.
        let mut opened = match slot.as_ref() {
            Some(ScriptIterator::Array(array, position)) => {
                ScriptIterator::Array(array.clone(), *position)
            }
            Some(_) => slot.take().ok_or_else(Self::bytecode_error)?,
            None => return Err(Self::bytecode_error()),
        };
        let step = self.iterator_step(doc, &mut opened, fuel, depth, event);
        match step {
            Ok(Some(value)) => {
                self.bytecode_set_reg(frame, dst, value);
                *self.bytecode_iterator_slot(frame, iterator)? = Some(opened);
                Ok(true)
            }
            Ok(None) => {
                *self.bytecode_iterator_slot(frame, iterator)? = None;
                Ok(false)
            }
            Err(abort) => {
                *self.bytecode_iterator_slot(frame, iterator)? = None;
                Err(abort)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn close_bytecode_iterator(
        &mut self,
        doc: &mut Document,
        frame: &Frame<'_>,
        iterator: u16,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<(), EvalAbort> {
        let opened = self.bytecode_iterator_slot(frame, iterator)?.take();
        if let Some(opened) = opened {
            self.close_iterator(doc, &opened, fuel, depth, event)?;
        }
        Ok(())
    }

    /// Closes iterators that an exception leaves, innermost first. The original exception
    /// takes precedence over an error from closing.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn unwind_bytecode_iterators(
        &mut self,
        doc: &mut Document,
        frame: &Frame<'_>,
        pc: Option<u32>,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) {
        let Some(index) = frame.iterators else {
            return;
        };
        let code = frame.code;
        let handler = pc.and_then(|pc| code.handler_at(pc));
        for range in code.iterator_ranges.iter() {
            let leave = match pc {
                None => true,
                Some(pc) => {
                    pc >= range.start
                        && pc < range.end
                        && handler.is_none_or(|h| !(h.start >= range.start && h.end <= range.end))
                }
            };
            if leave {
                let opened = self
                    .bc_iterators
                    .get_mut(index)
                    .and_then(|slots| slots.get_mut(usize::from(range.iterator)))
                    .and_then(Option::take);
                if let Some(opened) = opened {
                    if !range.discard {
                        let _ =
                            self.close_iterator(doc, &opened, fuel, depth, event.as_deref_mut());
                    }
                }
            }
        }
    }
}
