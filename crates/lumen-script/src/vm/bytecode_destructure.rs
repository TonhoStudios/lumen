//! Destructuring instructions of compiled functions.

use super::bytecode_run::Frame;
use super::*;
use crate::bytecode::{Key, Op, Site};

impl ScriptContext {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_destructure_op(
        &mut self,
        doc: &mut Document,
        frame: &mut Frame<'_>,
        op: Op,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<(), EvalAbort> {
        let code = frame.code;
        match op {
            Op::CheckObject { src, site } => {
                let Site::CheckObject { first_key } = code
                    .sites
                    .get(usize::from(site))
                    .ok_or_else(Self::bytecode_error)?
                else {
                    return Err(Self::bytecode_error());
                };
                let value = self.bytecode_reg(frame, src);
                if matches!(value, ScriptValue::Undefined | ScriptValue::Null) {
                    let kind = if matches!(value, ScriptValue::Null) {
                        "null"
                    } else {
                        "undefined"
                    };
                    let msg = match first_key {
                        Some(key) => format!("cannot destructure property '{key}' of {kind}"),
                        None => format!("cannot destructure properties of {kind}"),
                    };
                    return Err(self.method_type_error(msg));
                }
                Ok(())
            }
            Op::DestructGet { dst, object, key } => {
                let object = self.bytecode_reg(frame, object);
                let key = self.bytecode_reg(frame, key).to_js_string();
                let value = self.read_script_property(
                    doc,
                    &object,
                    &ReceiverKey::Named(&key),
                    fuel,
                    depth,
                    event,
                )?;
                self.bytecode_set_reg(frame, dst, value);
                Ok(())
            }
            Op::ObjectRest { dst, object, site } => {
                let Site::ObjectRest { excluded } = code
                    .sites
                    .get(usize::from(site))
                    .ok_or_else(Self::bytecode_error)?
                else {
                    return Err(Self::bytecode_error());
                };
                let excluded: Vec<String> = excluded
                    .iter()
                    .map(|key| match key {
                        Key::Named(name) => name.to_string(),
                        Key::Register(reg) => self.bytecode_reg(frame, *reg).to_js_string(),
                    })
                    .collect();
                let object = self.bytecode_reg(frame, object);
                let pairs = self.copied_properties(doc, &object, &excluded, fuel, depth, event)?;
                let rest = self.alloc_plain_object(pairs)?;
                self.bytecode_set_reg(frame, dst, rest);
                Ok(())
            }
            Op::DestructNext { iterator, dst } => {
                let index = frame.iterators.ok_or_else(Self::bytecode_error)?;
                let empty = self
                    .bc_iterators
                    .get(index)
                    .and_then(|slots| slots.get(usize::from(iterator)))
                    .ok_or_else(Self::bytecode_error)?
                    .is_none();
                if empty
                    || !self
                        .next_bytecode_iterator(doc, frame, iterator, dst, fuel, depth, event)?
                {
                    self.bytecode_set_reg(frame, dst, ScriptValue::Undefined);
                }
                Ok(())
            }
            Op::DestructRest { iterator, dst } => {
                let index = frame.iterators.ok_or_else(Self::bytecode_error)?;
                let mut rest = Vec::new();
                loop {
                    let slot = self
                        .bc_iterators
                        .get_mut(index)
                        .and_then(|slots| slots.get_mut(usize::from(iterator)))
                        .ok_or_else(Self::bytecode_error)?;
                    let Some(mut opened) = slot.take() else {
                        break;
                    };
                    let step =
                        self.iterator_step(doc, &mut opened, fuel, depth, event.as_deref_mut())?;
                    let Some(value) = step else {
                        break;
                    };
                    *self
                        .bc_iterators
                        .get_mut(index)
                        .and_then(|slots| slots.get_mut(usize::from(iterator)))
                        .ok_or_else(Self::bytecode_error)? = Some(opened);
                    self.step_fuel(fuel)?;
                    rest.push(value);
                }
                self.charge_array_bytes(&rest)?;
                self.bytecode_set_reg(frame, dst, ScriptValue::Array(JsArray::from(rest)));
                Ok(())
            }
            _ => Err(Self::bytecode_error()),
        }
    }
}
