//! Environments that compiled functions share with the closures they create.

use super::bytecode_run::Frame;
use super::*;
use crate::bytecode::{Reg, Site};

impl ScriptContext {
    pub(super) fn shared_binding(&self, frame: &Frame<'_>, reg: Reg) -> Option<&Scope> {
        let index = frame.closures?;
        let binding = frame
            .code
            .closure_info
            .as_ref()?
            .bindings
            .get(usize::from(reg))?
            .as_ref()?;
        self.bc_closures
            .get(index)?
            .get(usize::from(binding.scope))?
            .as_ref()
    }

    pub(super) fn load_shared_local(&self, frame: &Frame<'_>, reg: Reg) -> ScriptValue {
        if let Some(env) = self.shared_binding(frame, reg) {
            if let Some(binding) = frame
                .code
                .closure_info
                .as_ref()
                .and_then(|info| info.bindings.get(usize::from(reg)))
                .and_then(Option::as_ref)
            {
                if let Some(value) = env.get(&binding.name) {
                    return value;
                }
            }
        }
        self.bytecode_reg(frame, reg)
    }

    pub(super) fn store_shared_local(
        &mut self,
        frame: &Frame<'_>,
        reg: Reg,
        value: &ScriptValue,
    ) -> Result<(), LumenError> {
        let Some(env) = self.shared_binding(frame, reg).cloned() else {
            return Ok(());
        };
        let Some(binding) = frame
            .code
            .closure_info
            .as_ref()
            .and_then(|info| info.bindings.get(usize::from(reg)))
            .and_then(Option::as_ref)
        else {
            return Ok(());
        };
        let charged = estimate_value_bytes(value);
        if let Some(old) = env.get(&binding.name) {
            if estimate_value_bytes(&old) != charged {
                self.alloc_heap(charged)?;
                env.charge(charged, &self.heap_released);
                let released = env.uncharge(estimate_value_bytes(&old));
                self.release_heap(released);
            }
        } else {
            self.alloc_heap(charged)?;
            env.charge(charged, &self.heap_released);
        }
        env.insert(binding.name.clone(), value.clone());
        Ok(())
    }

    pub(super) fn reset_closure_scope(
        &mut self,
        frame: &mut Frame<'_>,
        scope: u16,
        refresh: bool,
    ) -> Result<(), EvalAbort> {
        let Some(index) = frame.closures else {
            return Err(Self::bytecode_error());
        };
        let Some(info) = frame.code.closure_info.as_deref() else {
            return Err(Self::bytecode_error());
        };
        let envs = self
            .bc_closures
            .get_mut(index)
            .ok_or_else(Self::bytecode_error)?;
        if envs.is_empty() {
            return Ok(());
        }
        let slot = envs
            .get_mut(usize::from(scope))
            .ok_or_else(Self::bytecode_error)?;
        let Some(env) = slot.take() else {
            return Ok(());
        };
        if refresh {
            for (reg, binding) in info.bindings.iter().enumerate() {
                if let Some(binding) = binding {
                    if binding.scope == scope {
                        if let Some(value) = env.get(&binding.name) {
                            if let Some(register) = self.bc_stack.get_mut(frame.base + reg) {
                                *register = value;
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn make_bytecode_closure(
        &mut self,
        frame: &mut Frame<'_>,
        site: u16,
    ) -> Result<ScriptValue, EvalAbort> {
        let code = frame.code;
        let Site::Closure { function, scopes } = code
            .sites
            .get(usize::from(site))
            .ok_or_else(Self::bytecode_error)?
        else {
            return Err(Self::bytecode_error());
        };
        let (Some(index), Some(info)) = (frame.closures, code.closure_info.as_deref()) else {
            return Err(Self::bytecode_error());
        };
        let envs = self
            .bc_closures
            .get_mut(index)
            .ok_or_else(Self::bytecode_error)?;
        if envs.is_empty() {
            envs.resize(usize::from(info.scopes), None);
        }
        let depth = self.scopes.len();
        let result = (|| {
            for &id in scopes.iter() {
                let existing = self
                    .bc_closures
                    .get(index)
                    .and_then(|envs| envs.get(usize::from(id)))
                    .ok_or_else(Self::bytecode_error)?
                    .clone();
                if let Some(env) = existing {
                    self.scopes.push(env);
                    continue;
                }
                let env = Scope::default();
                let mut charged = std::mem::size_of::<Scope>().saturating_add(32);
                for (reg, binding) in info.bindings.iter().enumerate() {
                    if let Some(binding) = binding {
                        if binding.scope == id {
                            let value = self
                                .bc_stack
                                .get(frame.base + reg)
                                .cloned()
                                .unwrap_or(ScriptValue::Undefined);
                            charged = charged
                                .saturating_add(binding.name.len())
                                .saturating_add(estimate_value_bytes(&value));
                            self.charge_large_string(&value)?;
                            env.insert(binding.name.clone(), value);
                        }
                    }
                }
                if id == 0 && info.own_this {
                    charged = charged.saturating_add(32);
                    env.insert(
                        crate::JsStr::constant(NEW_TARGET_BINDING),
                        frame
                            .new_target
                            .map_or(ScriptValue::Undefined, ScriptValue::Function),
                    );
                }
                self.alloc_heap(charged)?;
                env.charge(charged, &self.heap_released);
                let slot = self
                    .bc_closures
                    .get_mut(index)
                    .and_then(|envs| envs.get_mut(usize::from(id)))
                    .ok_or_else(Self::bytecode_error)?;
                *slot = Some(env.clone());
                self.scopes.push(env);
            }
            self.make_closure(function)
                .map(ScriptValue::Function)
                .map_err(EvalAbort::from)
        })();
        self.scopes.truncate(depth);
        result
    }
}
