//! Runs the bytecode of a function (`crate::bytecode`).
//!
//! Registers of all running frames share one stack, `bc_stack`, which the collector traces.
//! A frame's variables are charged to the script heap as the bindings of an environment are.

use super::*;
use crate::ast::FnNode;
#[cfg(not(test))]
use crate::bytecode::CALLS_BEFORE_COMPILING;
use crate::bytecode::{Code, Key, Location, Op, Reg, Site, MAX_STACK_REGISTERS, THIS};
use crate::ident::Ident;

/// A running frame: where its registers start and what its variables are charged.
pub(super) struct Frame<'c> {
    pub(super) code: &'c Code,
    pub(super) base: usize,
    charged: usize,
    pub(super) closures: Option<usize>,
    pub(super) new_target: Option<usize>,
    pub(super) iterators: Option<usize>,
}

impl ScriptContext {
    /// The bytecode to call `node` with, when it has one and this call can use it.
    pub(super) fn compiled_code<'n>(
        &self,
        node: &'n FnNode,
        captured: &[Scope],
    ) -> Option<&'n Code> {
        #[cfg(test)]
        if self.tree_walking_only {
            return None;
        }
        // Inside `with`, a free name may be a property of its object: the tree walker asks.
        if captured.iter().any(Scope::is_with) {
            return None;
        }
        #[cfg(not(test))]
        let after = CALLS_BEFORE_COMPILING;
        #[cfg(test)]
        let after = self.compile_after;
        crate::bytecode::code_of(node, after)
            .filter(|code| self.bc_stack.len() + usize::from(code.registers) <= MAX_STACK_REGISTERS)
    }

    /// Calls a compiled function and gives what it returned or threw.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_compiled(
        &mut self,
        doc: &mut Document,
        code: &Code,
        captured: Arc<[Scope]>,
        args: Vec<ScriptValue>,
        this: ScriptValue,
        super_class: Option<usize>,
        fn_id: usize,
        fuel: &mut BudgetCounter,
        depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        #[cfg(test)]
        {
            self.compiled_calls += 1;
        }
        let base = self.bc_stack.len();
        self.bc_stack
            .resize(base + usize::from(code.registers), ScriptValue::Undefined);
        let mut frame = Frame {
            code,
            base,
            charged: 0,
            closures: None,
            new_target: None,
            iterators: None,
        };
        if code.iterator_count > 0 {
            frame.iterators = Some(self.bc_iterators.len());
            let mut slots = Vec::with_capacity(usize::from(code.iterator_count));
            slots.resize_with(usize::from(code.iterator_count), || None);
            self.bc_iterators.push(slots);
        }
        if code.closure_info.is_some() {
            frame.closures = Some(self.bc_closures.len());
            frame.new_target = self.pending_new_target.take();
            self.bc_closures.push(Vec::new());
        }
        self.set_reg(&frame, THIS, this);
        if let Some(binding) = code.arguments {
            let object = JsArray::of_kind(args.clone(), ArrayKind::Arguments);
            if binding.callee {
                object.set_named_property("callee", ScriptValue::Function(fn_id));
                object.set_named_enumerable("callee", false);
            }
            self.set_reg(&frame, binding.reg, ScriptValue::Array(object));
        }
        let mut args = args;
        let mut given = args.drain(..);
        for &(reg, rest) in &code.params {
            if rest {
                let remaining: Vec<ScriptValue> = given.by_ref().collect();
                self.set_reg(&frame, reg, ScriptValue::Array(JsArray::from(remaining)));
                break;
            }
            let value = given.next().unwrap_or(ScriptValue::Undefined);
            self.set_reg(&frame, reg, value);
        }
        drop(given);
        self.recycle_args(args);

        // Free names are looked up in the globals and what the function captured.
        let mut callee_scopes = self.spare_scope_stacks.pop().unwrap_or_default();
        callee_scopes.reserve(captured.len() + 1);
        callee_scopes.push(self.scopes[0].clone());
        callee_scopes.extend(captured.iter().cloned());
        drop(captured);
        let caller_scopes = std::mem::replace(&mut self.scopes, callee_scopes);
        self.parked_scopes.push(caller_scopes);
        let previous_super = std::mem::replace(&mut self.active_super_class, super_class);

        self.relieve_heap_pressure(doc);
        let result = self.run_ops(doc, &mut frame, fuel, depth, event_state);
        if doc.has_changes() {
            self.sync_live_lists(doc);
        }

        self.active_super_class = previous_super;
        if let Some(index) = frame.closures {
            self.bc_closures.truncate(index);
        }
        if let Some(index) = frame.iterators {
            self.bc_iterators.truncate(index);
        }
        let caller_scopes = self.parked_scopes.pop().unwrap_or_default();
        let mut used = std::mem::replace(&mut self.scopes, caller_scopes);
        used.clear();
        if self.spare_scope_stacks.len() < 64 {
            self.spare_scope_stacks.push(used);
        }
        while self.bc_stack.len() > base {
            if let Some(val) = self.bc_stack.pop() {
                self.release_replaced_large_string(&val);
            }
        }
        self.release_heap(frame.charged);
        result
    }

    pub(super) fn bytecode_set_reg(&mut self, frame: &Frame<'_>, reg: Reg, value: ScriptValue) {
        self.set_reg(frame, reg, value);
    }

    pub(super) fn bytecode_reg(&self, frame: &Frame<'_>, reg: Reg) -> ScriptValue {
        self.reg(frame, reg)
    }

    pub(super) fn bytecode_reg_ref(&self, frame: &Frame<'_>, reg: Reg) -> &ScriptValue {
        self.reg_ref(frame, reg)
    }

    fn reg_ref(&self, frame: &Frame<'_>, reg: Reg) -> &ScriptValue {
        self.bc_stack
            .get(frame.base + usize::from(reg))
            .unwrap_or(&ScriptValue::Undefined)
    }

    fn reg(&self, frame: &Frame<'_>, reg: Reg) -> ScriptValue {
        self.reg_ref(frame, reg).clone()
    }

    fn set_reg(&mut self, frame: &Frame<'_>, reg: Reg, value: ScriptValue) {
        if let Some(slot) = self.bc_stack.get_mut(frame.base + usize::from(reg)) {
            *slot = value;
        }
    }

    /// Stores into a variable: charges the new value and returns the charge of the old one,
    /// as far as this frame was charged for it.
    fn set_local(
        &mut self,
        frame: &mut Frame<'_>,
        reg: Reg,
        value: ScriptValue,
    ) -> Result<(), LumenError> {
        self.charge_large_string(&value)?;
        if frame.closures.is_some() {
            self.store_shared_local(frame, reg, &value)?;
        }
        let new = estimate_value_bytes(&value);
        let old = estimate_value_bytes(self.reg_ref(frame, reg));
        // A number replacing a number, the common case in a loop, changes no charge.
        if new != old || frame.charged < old {
            self.alloc_heap(new)?;
            let released = old.min(frame.charged);
            frame.charged = frame.charged - released + new;
            self.release_heap(released);
        }
        if let Some(slot) = self.bc_stack.get_mut(frame.base + usize::from(reg)) {
            let prev = std::mem::replace(slot, value);
            self.release_replaced_large_string(&prev);
        }
        Ok(())
    }

    fn run_ops(
        &mut self,
        doc: &mut Document,
        frame: &mut Frame<'_>,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let prev_in_try = self.inside_try_catch;
        let result = self.run_ops_loop(
            doc,
            frame,
            fuel,
            depth,
            event_state.as_deref_mut(),
            prev_in_try,
        );
        if result.is_err() && frame.iterators.is_some() {
            self.unwind_bytecode_iterators(doc, frame, None, fuel, depth, event_state);
        }
        self.inside_try_catch = prev_in_try;
        result
    }

    fn catch_bytecode_abort(
        &mut self,
        code: &Code,
        frame: &mut Frame<'_>,
        pc: u32,
        abort: EvalAbort,
    ) -> Result<usize, EvalAbort> {
        let Some(handler) = code.handler_at(pc) else {
            return Err(abort);
        };
        let caught = match &abort {
            EvalAbort::JsThrow(val) => val.clone(),
            EvalAbort::Lumen(err) => match self.caught_error(err) {
                Some(val) => val,
                None => return Err(abort),
            },
        };
        if let Some(reg) = handler.catch_reg {
            self.set_local(frame, reg, caught)?;
        }
        Ok(handler.catch_pc as usize)
    }

    fn run_ops_loop(
        &mut self,
        doc: &mut Document,
        frame: &mut Frame<'_>,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
        prev_in_try: bool,
    ) -> Result<ScriptValue, EvalAbort> {
        let code = frame.code;
        let has_handlers = !code.handlers.is_empty();
        let mut at = 0usize;
        loop {
            self.step_fuel(fuel)?;
            let op_pc = at as u32;
            if has_handlers {
                self.inside_try_catch = prev_in_try
                    || code
                        .handlers
                        .iter()
                        .any(|h| h.catches && op_pc >= h.start && op_pc < h.end);
            }
            let Some(&op) = code.ops.get(at) else {
                return Ok(ScriptValue::Undefined);
            };
            at += 1;
            match op {
                Op::Number { dst, value } => {
                    self.set_reg(frame, dst, ScriptValue::Number(value));
                }
                Op::Bool { dst, value } => self.set_reg(frame, dst, ScriptValue::Bool(value)),
                Op::Null { dst } => self.set_reg(frame, dst, ScriptValue::Null),
                Op::Undefined { dst } => self.set_reg(frame, dst, ScriptValue::Undefined),
                Op::Move { dst, src } => {
                    let value = self.reg(frame, src);
                    self.set_reg(frame, dst, value);
                }
                Op::LoadLocal { dst, src } => {
                    let value = self.load_shared_local(frame, src);
                    self.set_reg(frame, dst, value);
                }
                Op::SetLocal { dst, src } => {
                    let value = self.reg(frame, src);
                    self.set_local(frame, dst, value)?;
                }
                Op::Binary {
                    op,
                    dst,
                    left,
                    right,
                } => {
                    let numbers = match (self.reg_ref(frame, left), self.reg_ref(frame, right)) {
                        (ScriptValue::Number(left), ScriptValue::Number(right)) => {
                            operators::number_binary(op, *left, *right)
                        }
                        _ => None,
                    };
                    let value = match numbers {
                        Some(value) => value,
                        None => {
                            let left = self.reg(frame, left);
                            let right = self.reg(frame, right);
                            match self.binary_values(
                                doc,
                                op,
                                left,
                                right,
                                fuel,
                                depth,
                                event_state.as_deref_mut(),
                            ) {
                                Ok(v) => v,
                                Err(abort) if has_handlers => {
                                    if frame.iterators.is_some() {
                                        self.unwind_bytecode_iterators(
                                            doc,
                                            frame,
                                            Some(op_pc),
                                            fuel,
                                            depth,
                                            event_state.as_deref_mut(),
                                        );
                                    }
                                    at = self.catch_bytecode_abort(code, frame, op_pc, abort)?;
                                    continue;
                                }
                                Err(abort) => return Err(abort),
                            }
                        }
                    };
                    self.set_reg(frame, dst, value);
                }
                Op::Jump { to } => at = to as usize,
                Op::IterNext {
                    iterator,
                    dst,
                    done,
                } => {
                    match self.next_bytecode_iterator(
                        doc,
                        frame,
                        iterator,
                        dst,
                        fuel,
                        depth,
                        event_state.as_deref_mut(),
                    ) {
                        Ok(true) => {}
                        Ok(false) => at = done as usize,
                        Err(abort) if has_handlers => {
                            self.unwind_bytecode_iterators(
                                doc,
                                frame,
                                Some(op_pc),
                                fuel,
                                depth,
                                event_state.as_deref_mut(),
                            );
                            at = self.catch_bytecode_abort(code, frame, op_pc, abort)?;
                        }
                        Err(abort) => return Err(abort),
                    }
                }
                Op::Loop { to } => {
                    at = to as usize;
                    self.relieve_heap_pressure(doc);
                }
                Op::JumpIfFalse { cond, to } => {
                    if !self.reg_ref(frame, cond).is_truthy() {
                        at = to as usize;
                    }
                }
                Op::JumpIfTrue { cond, to } => {
                    if self.reg_ref(frame, cond).is_truthy() {
                        at = to as usize;
                    }
                }
                Op::JumpIfNullish { cond, to } => {
                    if nullish_kind(self.reg_ref(frame, cond)).is_some() {
                        at = to as usize;
                    }
                }
                Op::JumpIfNotNullish { cond, to } => {
                    if nullish_kind(self.reg_ref(frame, cond)).is_none() {
                        at = to as usize;
                    }
                }
                Op::JumpIfStrictEq { left, right, to } => {
                    if strict_eq(self.reg_ref(frame, left), self.reg_ref(frame, right)) {
                        at = to as usize;
                    }
                }
                Op::EndFinally { resume } => {
                    let ScriptValue::Number(back) = *self.reg_ref(frame, resume) else {
                        return Err(Self::bad_code());
                    };
                    if !(back >= 0.0 && back < code.ops.len() as f64 && back.fract() == 0.0) {
                        return Err(Self::bad_code());
                    }
                    at = back as usize;
                }
                Op::Return { src } => return Ok(self.reg(frame, src)),
                Op::ReturnUndefined => return Ok(ScriptValue::Undefined),
                Op::Throw { src } => {
                    let abort = EvalAbort::JsThrow(self.reg(frame, src));
                    if has_handlers {
                        if frame.iterators.is_some() {
                            self.unwind_bytecode_iterators(
                                doc,
                                frame,
                                Some(op_pc),
                                fuel,
                                depth,
                                event_state.as_deref_mut(),
                            );
                        }
                        at = self.catch_bytecode_abort(code, frame, op_pc, abort)?;
                        continue;
                    }
                    return Err(abort);
                }
                Op::Step {
                    dst,
                    value,
                    decrement,
                } => {
                    if let ScriptValue::Number(n) = *self.reg_ref(frame, value) {
                        let next = if decrement { n - 1.0 } else { n + 1.0 };
                        self.set_reg(frame, dst, ScriptValue::Number(next));
                    } else if let Err(abort) =
                        self.run_op(doc, frame, op, fuel, depth, event_state.as_deref_mut())
                    {
                        if has_handlers {
                            if frame.iterators.is_some() {
                                self.unwind_bytecode_iterators(
                                    doc,
                                    frame,
                                    Some(op_pc),
                                    fuel,
                                    depth,
                                    event_state.as_deref_mut(),
                                );
                            }
                            at = self.catch_bytecode_abort(code, frame, op_pc, abort)?;
                            continue;
                        }
                        return Err(abort);
                    }
                }
                Op::Unary {
                    op: unary_op,
                    dst,
                    src,
                } => {
                    let fast = match (unary_op, self.reg_ref(frame, src)) {
                        (UnaryOp::Not, v) => Some(ScriptValue::Bool(!v.is_truthy())),
                        (UnaryOp::Void, _) => Some(ScriptValue::Undefined),
                        (UnaryOp::Typeof, v) => {
                            Some(ScriptValue::String(crate::JsStr::constant(v.type_of())))
                        }
                        (UnaryOp::Neg, ScriptValue::Number(n)) => Some(ScriptValue::Number(-*n)),
                        (UnaryOp::Pos, ScriptValue::Number(n)) => Some(ScriptValue::Number(*n)),
                        (UnaryOp::BitNot, ScriptValue::Number(n)) => {
                            Some(ScriptValue::Number(f64::from(!operators::f64_to_i32(*n))))
                        }
                        _ => None,
                    };
                    if let Some(value) = fast {
                        self.set_reg(frame, dst, value);
                    } else if let Err(abort) =
                        self.run_op(doc, frame, op, fuel, depth, event_state.as_deref_mut())
                    {
                        if has_handlers {
                            if frame.iterators.is_some() {
                                self.unwind_bytecode_iterators(
                                    doc,
                                    frame,
                                    Some(op_pc),
                                    fuel,
                                    depth,
                                    event_state.as_deref_mut(),
                                );
                            }
                            at = self.catch_bytecode_abort(code, frame, op_pc, abort)?;
                            continue;
                        }
                        return Err(abort);
                    }
                }
                Op::Member { dst, object, site } => {
                    if let Some(value) = self.fast_member(frame, object, site) {
                        self.set_reg(frame, dst, value);
                    } else if let Err(abort) =
                        self.run_op(doc, frame, op, fuel, depth, event_state.as_deref_mut())
                    {
                        if has_handlers {
                            if frame.iterators.is_some() {
                                self.unwind_bytecode_iterators(
                                    doc,
                                    frame,
                                    Some(op_pc),
                                    fuel,
                                    depth,
                                    event_state.as_deref_mut(),
                                );
                            }
                            at = self.catch_bytecode_abort(code, frame, op_pc, abort)?;
                            continue;
                        }
                        return Err(abort);
                    }
                }
                other => {
                    if let Err(abort) =
                        self.run_op(doc, frame, other, fuel, depth, event_state.as_deref_mut())
                    {
                        if has_handlers {
                            if frame.iterators.is_some() {
                                self.unwind_bytecode_iterators(
                                    doc,
                                    frame,
                                    Some(op_pc),
                                    fuel,
                                    depth,
                                    event_state.as_deref_mut(),
                                );
                            }
                            at = self.catch_bytecode_abort(code, frame, op_pc, abort)?;
                            continue;
                        }
                        return Err(abort);
                    }
                }
            }
        }
    }

    /// Own data properties of plain objects, and the length and numbered items of arrays, read
    /// without the general member lookup. Everything else (getters, inherited properties,
    /// module exports) returns None and takes the general path.
    #[inline]
    fn fast_member(&self, frame: &Frame<'_>, object: Reg, site: u16) -> Option<ScriptValue> {
        let receiver = self.reg_ref(frame, object);
        if !matches!(
            receiver,
            ScriptValue::ObjectRef(_)
                | ScriptValue::Array(_)
                | ScriptValue::Object(_)
                | ScriptValue::String(_)
        ) {
            return None;
        }
        let Site::Read { key, .. } = frame.code.sites.get(usize::from(site))? else {
            return None;
        };
        match (receiver, key) {
            (ScriptValue::Object(pairs), Key::Named(name)) => {
                let name: &str = name;
                let id = instance_id(pairs)?;
                if name == "__proto__" || self.tag_classes.contains_key("instance") {
                    return None;
                }
                let fields = &self.instances.get(id)?.fields;
                let hint = frame.code.read_hints.get(usize::from(site))?;
                let hinted = hint.load(std::sync::atomic::Ordering::Relaxed) as usize;
                let at = match fields.get(hinted) {
                    Some((stored, _)) if crate::text_eq::same_key(stored, name) => hinted,
                    _ => {
                        let found = fields
                            .iter()
                            .position(|(stored, _)| crate::text_eq::same_key(stored, name))?;
                        if let Ok(found) = u32::try_from(found) {
                            hint.store(found, std::sync::atomic::Ordering::Relaxed);
                        }
                        found
                    }
                };
                let value = &fields[at].1;
                if self.accessors_defined && accessors::accessor_parts(value).is_some() {
                    return None;
                }
                if matches!(value, ScriptValue::Undefined) && self.instances.get(id)?.base.is_some()
                {
                    return None;
                }
                Some(value.clone())
            }
            (ScriptValue::ObjectRef(id), Key::Register(index)) => {
                let ScriptValue::String(name) = self.reg_ref(frame, *index) else {
                    return None;
                };
                let name = name.as_str();
                if name == "__proto__"
                    || (!self.module_live_exports.is_empty()
                        && self
                            .module_live_exports
                            .get(id)
                            .is_some_and(|exports| exports.contains_key(name)))
                {
                    return None;
                }
                let (_, value) = self.plain_objects.get(*id)?.find_entry(name)?;
                if self.accessors_defined && accessors::accessor_parts(value).is_some() {
                    return None;
                }
                Some(value.clone())
            }
            (ScriptValue::ObjectRef(id), Key::Named(name)) => {
                let name: &str = name;
                if name == "__proto__"
                    || (!self.module_live_exports.is_empty()
                        && self
                            .module_live_exports
                            .get(id)
                            .is_some_and(|exports| exports.contains_key(name)))
                {
                    return None;
                }
                let properties = self.plain_objects.get(*id)?;
                let hint = frame.code.read_hints.get(usize::from(site))?;
                let at = hint.load(std::sync::atomic::Ordering::Relaxed) as usize;
                let value = match properties.get(at) {
                    Some((stored, value)) if crate::text_eq::same_key(stored, name) => value,
                    _ => {
                        let Some(found) = properties.position_of(name) else {
                            // A data property on the immediate plain prototype, when the
                            // object has no class that would take precedence over it.
                            let ScriptValue::ObjectRef(proto) = self.object_prototypes.get(id)?
                            else {
                                return None;
                            };
                            if self.object_class(receiver).is_some() {
                                return None;
                            }
                            let (_, inherited) =
                                self.plain_objects.get(*proto)?.find_entry(name)?;
                            if self.accessors_defined
                                && accessors::accessor_parts(inherited).is_some()
                            {
                                return None;
                            }
                            return Some(inherited.clone());
                        };
                        if let Ok(found) = u32::try_from(found) {
                            hint.store(found, std::sync::atomic::Ordering::Relaxed);
                        }
                        &properties[found].1
                    }
                };
                if self.accessors_defined && accessors::accessor_parts(value).is_some() {
                    return None;
                }
                Some(value.clone())
            }
            (ScriptValue::String(s), Key::Named(name)) if name.as_ref() == "length" => {
                Some(ScriptValue::Number(self.str_char_len_cached(s) as f64))
            }
            (ScriptValue::Array(items), Key::Named(name)) if name.as_ref() == "length" => {
                Some(ScriptValue::Number(items.len() as f64))
            }
            (ScriptValue::Array(items), Key::Register(index)) => {
                let ScriptValue::Number(n) = self.reg_ref(frame, *index) else {
                    return None;
                };
                if *n >= 0.0 && n.is_finite() && n.fract() == 0.0 {
                    items
                        .items()
                        .get(*n as usize)
                        .filter(|value| !value.is_array_hole())
                        .cloned()
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Writes a data field of a class instance, using the position last seen
    /// at this instruction. Accessors and native bases take the general path.
    fn fast_instance_write(
        &mut self,
        frame: &Frame<'_>,
        object: Reg,
        value: Reg,
        site: u16,
    ) -> Result<bool, EvalAbort> {
        let ScriptValue::Object(pairs) = self.reg_ref(frame, object) else {
            return Ok(false);
        };
        let Some(id) = instance_id(pairs) else {
            return Ok(false);
        };
        let Some(Site::Write {
            key: Key::Named(name),
            ..
        }) = frame.code.sites.get(usize::from(site))
        else {
            return Ok(false);
        };
        let name: &str = name;
        if name == "__proto__" || name.starts_with("__lumen_") {
            return Ok(false);
        }
        let Some(inst) = self.instances.get(id) else {
            return Ok(false);
        };
        if inst.base.is_some() {
            return Ok(false);
        }
        let Some(hint) = frame.code.read_hints.get(usize::from(site)) else {
            return Ok(false);
        };
        let hinted = hint.load(std::sync::atomic::Ordering::Relaxed) as usize;
        let at = match inst.fields.get(hinted) {
            Some((stored, _)) if crate::text_eq::same_key(stored, name) => hinted,
            _ => {
                let found = inst
                    .fields
                    .iter()
                    .position(|(stored, _)| crate::text_eq::same_key(stored, name))
                    .unwrap_or(inst.fields.len());
                if let Ok(found) = u32::try_from(found) {
                    hint.store(found, std::sync::atomic::Ordering::Relaxed);
                }
                found
            }
        };
        // A hint identifies a position, never permission to write. An
        // inherited setter can appear between two calls to the constructor.
        if self.accessors_defined {
            let descriptor = match inst.fields.get(at) {
                Some((_, value)) => accessors::accessor_parts(value),
                None => accessors::accessor_parts(&self.inherited_instance_property(inst, name)),
            };
            if descriptor.is_some() {
                return Ok(false);
            }
        }
        let new = self.reg(frame, value);
        self.charge_large_string(&new)?;
        self.alloc_heap(name.len().saturating_add(estimate_value_bytes(&new)))?;
        let fields = &mut self.instances[id].fields;
        let Some((_, slot)) = fields.get_mut(at) else {
            fields.push((name.to_owned(), new));
            return Ok(true);
        };
        let old = std::mem::replace(slot, new);
        self.release_heap(name.len().saturating_add(estimate_value_bytes(&old)));
        self.release_replaced_large_string(&old);
        Ok(true)
    }

    /// The instructions that do more than move values. Kept out of the loop so that the loop's
    /// stack frame stays small: every script call has one.
    #[allow(clippy::too_many_lines)]
    #[inline(never)]
    fn run_op(
        &mut self,
        doc: &mut Document,
        frame: &mut Frame<'_>,
        op: Op,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(), EvalAbort> {
        let code = frame.code;
        match op {
            Op::Str { dst, text } => {
                if let Some(text) = code.strings.get(usize::from(text)) {
                    self.ensure_heap_room(text.len())?;
                    self.set_reg(frame, dst, ScriptValue::String(text.clone()));
                }
            }
            Op::RegExp {
                dst,
                pattern,
                flags,
            } => {
                let Some(pattern) = code.strings.get(usize::from(pattern)) else {
                    return Err(Self::bad_code());
                };
                let Some(flags) = code.strings.get(usize::from(flags)) else {
                    return Err(Self::bad_code());
                };
                let re = self.new_regexp(pattern, flags)?;
                self.set_reg(frame, dst, re);
            }
            Op::ForInKeys { dst, object } => {
                let object = self.reg(frame, object);
                let keys: Vec<ScriptValue> = self
                    .enumerable_keys(&object)
                    .into_iter()
                    .map(|s| ScriptValue::String(s.into()))
                    .collect();
                self.set_reg(frame, dst, ScriptValue::Array(JsArray::from(keys)));
            }
            Op::BigInt { dst, value } => {
                if let Some(value) = code.bigints.get(usize::from(value)) {
                    self.set_reg(frame, dst, ScriptValue::BigInt(Arc::clone(value)));
                }
            }
            Op::LoadName { dst, name } => {
                let name = self.code_name(code, name)?;
                let value = match self.innermost_binding(name) {
                    Some(value) if !matches!(value, ScriptValue::Object(_)) => value,
                    _ => self.read_name(doc, name, fuel, depth, event_state)?,
                };
                self.set_reg(frame, dst, value);
            }
            Op::StoreName { name, src } => {
                let name = self.code_name(code, name)?;
                let value = self.reg(frame, src);
                self.store_name(doc, name, value, fuel, depth, event_state)?;
            }
            Op::TypeofName { dst, name } => {
                let name = self.code_name(code, name)?;
                let value = self.typeof_name(doc, name, fuel, depth, event_state)?;
                self.set_reg(frame, dst, value);
            }
            Op::LoadCallee { dst, name } => {
                let name = self.code_name(code, name)?;
                let mut value = self.lookup_ident(name);
                if let Some(stored) =
                    value.take_if(|held| accessors::accessor_parts(held).is_some())
                {
                    value = Some(self.resolve_accessor_read(
                        doc,
                        &make_window_object(),
                        stored,
                        fuel,
                        depth,
                        event_state,
                    )?);
                }
                // An array hole is never the value of a binding: it stands for no binding.
                self.set_reg(frame, dst, value.unwrap_or(ScriptValue::ArrayHole));
            }
            Op::Unary { op, dst, src } => {
                let value = self.reg(frame, src);
                let value = self.unary_value(doc, op, value, fuel, depth)?;
                self.set_reg(frame, dst, value);
            }
            Op::Step {
                dst,
                value,
                decrement,
            } => {
                let current = self.reg(frame, value);
                let (old, new) =
                    self.step_value(doc, current, decrement, fuel, depth, event_state)?;
                self.set_reg(frame, value, old);
                self.set_reg(frame, dst, new);
            }
            Op::Key { reg } => {
                let value = self.reg(frame, reg);
                if !matches!(value, ScriptValue::Number(_) | ScriptValue::String(_)) {
                    let key = self.property_key(doc, value, fuel, depth, event_state)?;
                    self.set_reg(frame, reg, key);
                }
            }
            Op::Member { dst, object, site } => {
                let Site::Read {
                    key,
                    object: source,
                } = self.code_site(code, site)?
                else {
                    return Err(Self::bad_code());
                };
                let receiver = self.reg(frame, object);
                let key = match key {
                    Key::Named(name) => ReceiverKey::Named(name),
                    Key::Register(reg) => ReceiverKey::Indexed(self.reg(frame, *reg)),
                };
                if let Some(source) = source {
                    if nullish_kind(&receiver).is_some() {
                        let name = match &key {
                            ReceiverKey::Named(name) => (*name).to_string(),
                            ReceiverKey::Indexed(index) => index.to_js_string(),
                        };
                        self.reject_nullish_source(&receiver, source, &name)?;
                    }
                }
                let value =
                    self.read_script_property(doc, &receiver, &key, fuel, depth, event_state)?;
                self.set_reg(frame, dst, value);
            }
            Op::SetMember {
                object,
                value,
                site,
            } => {
                if self.fast_instance_write(frame, object, value, site)?
                    || self.fast_plain_write(frame, object, value, site)?
                {
                    if doc.has_changes() {
                        self.sync_live_lists(doc);
                    }
                    return Ok(());
                }
                let Site::Write { key, location } = self.code_site(code, site)? else {
                    return Err(Self::bad_code());
                };
                let receiver = self.reg(frame, object);
                let value = self.reg(frame, value);
                let key = match key {
                    Key::Named(name) => ReceiverKey::Named(name),
                    Key::Register(reg) => ReceiverKey::Indexed(match self.reg(frame, *reg) {
                        key @ (ScriptValue::Number(_) | ScriptValue::String(_)) => key,
                        other => ScriptValue::String(other.to_js_string().into()),
                    }),
                };
                if let Some(updated) =
                    self.write_member(doc, &receiver, &key, value, fuel, depth, event_state)?
                {
                    self.set_reg(frame, object, updated.clone());
                    self.store_at(doc, frame, location, updated)?;
                }
                if doc.has_changes() {
                    self.sync_live_lists(doc);
                }
            }
            Op::DeleteMember { dst, object, site } => {
                let Site::Write { key, location } = self.code_site(code, site)? else {
                    return Err(Self::bad_code());
                };
                let receiver = self.reg(frame, object);
                let key_text = match key {
                    Key::Named(name) => name.to_string(),
                    Key::Register(reg) => self.reg(frame, *reg).to_js_string(),
                };
                let (deleted, updated) =
                    self.delete_property(doc, &receiver, &key_text, fuel, depth, event_state)?;
                if let Some(updated) = updated {
                    self.set_reg(frame, object, updated.clone());
                    self.store_at(doc, frame, location, updated)?;
                }
                self.set_reg(frame, dst, ScriptValue::Bool(deleted));
            }
            Op::Spread { reg } => {
                let value = self.reg(frame, reg);
                let values = self.iterable_values(doc, &value, fuel, depth, event_state)?;
                self.set_reg(frame, reg, ScriptValue::Array(JsArray::from(values)));
            }
            Op::CallNamed { dst, callee, site } => {
                let Site::Call { args, label, .. } = self.code_site(code, site)? else {
                    return Err(Self::bad_code());
                };
                let binding = match self.reg(frame, callee) {
                    ScriptValue::ArrayHole => None,
                    value => Some(value),
                };
                let args = self.collect_args(frame, args);
                let value = self.call_named(doc, label, binding, args, fuel, depth, event_state)?;
                if doc.has_changes() {
                    self.sync_live_lists(doc);
                }
                self.set_reg(frame, dst, value);
            }
            Op::CallValue { dst, callee, site } => {
                let Site::Call { args, label, .. } = self.code_site(code, site)? else {
                    return Err(Self::bad_code());
                };
                let callee = self.reg(frame, callee);
                let args = self.collect_args(frame, args);
                let ScriptValue::Function(id) = callee else {
                    return Err(self.not_a_function_source(label, &callee));
                };
                let value = self.call_user_fn(doc, id, args, fuel, depth, event_state)?;
                if doc.has_changes() {
                    self.sync_live_lists(doc);
                }
                self.set_reg(frame, dst, value);
            }
            Op::CallMethod {
                dst,
                receiver,
                site,
            } => {
                let value = self.run_method_call(
                    doc,
                    frame,
                    receiver,
                    site,
                    fuel,
                    depth,
                    event_state.as_deref_mut(),
                )?;
                if doc.has_changes() {
                    self.sync_live_lists(doc);
                }
                self.set_reg(frame, dst, value);
            }
            Op::Construct { dst, callee, site } => {
                let Site::Call { args, label, .. } = self.code_site(code, site)? else {
                    return Err(Self::bad_code());
                };
                let callee = self.reg(frame, callee);
                let args = self.collect_args(frame, args);
                let ScriptValue::Function(id) = callee else {
                    return Err(self.not_a_constructor(label, &callee));
                };
                let value = self.construct_function(doc, id, args, fuel, depth, event_state)?;
                if doc.has_changes() {
                    self.sync_live_lists(doc);
                }
                self.set_reg(frame, dst, value);
            }
            Op::Array { dst, site } => {
                let Site::Array { items } = self.code_site(code, site)? else {
                    return Err(Self::bad_code());
                };
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    match *item {
                        None => out.push(ScriptValue::ArrayHole),
                        Some((reg, false)) => out.push(self.reg(frame, reg)),
                        Some((reg, true)) => {
                            if let ScriptValue::Array(values) = self.reg_ref(frame, reg) {
                                out.extend(values.items().iter().cloned());
                            }
                        }
                    }
                }
                self.charge_array_bytes(&out)?;
                self.set_reg(frame, dst, ScriptValue::Array(JsArray::from(out)));
            }
            Op::Object { dst, site } => {
                let Site::Object { entries } = self.code_site(code, site)? else {
                    return Err(Self::bad_code());
                };
                let mut out: Vec<(String, ScriptValue)> = Vec::with_capacity(entries.len());
                for entry in entries {
                    match entry {
                        crate::bytecode::ObjectEntry::Named(key, reg) => {
                            let value = self.reg(frame, *reg);
                            match out.iter_mut().find(|(known, _)| known.as_str() == &**key) {
                                Some((_, slot)) => *slot = value,
                                None => out.push((key.to_string(), value)),
                            }
                        }
                        crate::bytecode::ObjectEntry::Computed(key_reg, val_reg) => {
                            let key = self.reg(frame, *key_reg).to_js_string();
                            let value = self.reg(frame, *val_reg);
                            match out.iter_mut().find(|(known, _)| known == &key) {
                                Some((_, slot)) => *slot = value,
                                None => out.push((key, value)),
                            }
                        }
                        crate::bytecode::ObjectEntry::Spread(src_reg) => {
                            let src = self.reg(frame, *src_reg);
                            if !matches!(src, ScriptValue::Null | ScriptValue::Undefined) {
                                let pairs = self.copied_properties(
                                    doc,
                                    &src,
                                    &[],
                                    fuel,
                                    depth,
                                    event_state.as_deref_mut(),
                                )?;
                                for (key, value) in pairs {
                                    match out.iter_mut().find(|(known, _)| known == &key) {
                                        Some((_, slot)) => *slot = value,
                                        None => out.push((key, value)),
                                    }
                                }
                            }
                        }
                    }
                }
                let value = self.alloc_plain_object(out)?;
                self.set_reg(frame, dst, value);
            }
            Op::ToText { reg } => {
                let value = self.reg(frame, reg);
                let text = self.to_text(doc, value, fuel, depth, event_state)?;
                self.set_reg(frame, reg, ScriptValue::String(text.into()));
            }
            Op::Template { dst, site } => {
                let Site::Template { strings, parts } = self.code_site(code, site)? else {
                    return Err(Self::bad_code());
                };
                let mut text = strings.first().cloned().unwrap_or_default();
                for (index, &part) in parts.iter().enumerate() {
                    if let ScriptValue::String(part) = self.reg_ref(frame, part) {
                        text.push_str(part);
                    }
                    text.push_str(strings.get(index + 1).map_or("", String::as_str));
                    self.ensure_heap_room(text.len())?;
                }
                self.ensure_heap_room(text.len())?;
                self.set_reg(frame, dst, ScriptValue::String(text.into()));
            }
            Op::Closure { dst, site } => {
                let value = self.make_bytecode_closure(frame, site)?;
                self.set_reg(frame, dst, value);
            }
            Op::IterOpen { iterator, src } => {
                self.open_bytecode_iterator(doc, frame, iterator, src, fuel, depth, event_state)?;
            }
            Op::IterClose { iterator } => {
                self.close_bytecode_iterator(doc, frame, iterator, fuel, depth, event_state)?;
            }
            Op::ResetClosureScope { scope } => self.reset_closure_scope(frame, scope, false)?,
            Op::RefreshClosureScope { scope } => self.reset_closure_scope(frame, scope, true)?,
            Op::CheckObject { .. }
            | Op::DestructGet { .. }
            | Op::ObjectRest { .. }
            | Op::DestructNext { .. }
            | Op::DestructRest { .. } => {
                self.run_destructure_op(doc, frame, op, fuel, depth, event_state)?;
            }
            // The loop runs the others itself.
            _ => return Err(Self::bad_code()),
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn run_method_call(
        &mut self,
        doc: &mut Document,
        frame: &mut Frame<'_>,
        object: Reg,
        site: u16,
        fuel: &mut BudgetCounter,
        depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let mut event_state = event_state;
        if let Some(value) = self.fast_method_call(
            doc,
            frame,
            object,
            site,
            fuel,
            depth,
            event_state.as_deref_mut(),
        )? {
            return Ok(value);
        }
        let Site::Call {
            args,
            method: Some(method),
            location,
            first_location,
            label,
        } = self.code_site(frame.code, site)?
        else {
            return Err(Self::bad_code());
        };
        let receiver = self.reg(frame, object);
        let computed;
        let property: &str = match method {
            Key::Named(name) => name,
            Key::Register(reg) => {
                computed = self.reg(frame, *reg).to_js_string();
                &computed
            }
        };
        let args = self.collect_args(frame, args);
        let indexed = matches!(method, Key::Register(_));
        let (result, updated, location) = self.invoke_member_values(
            doc,
            receiver,
            property,
            indexed,
            args,
            (location, first_location),
            label,
            fuel,
            depth,
            event_state,
        )?;
        if let Some(updated) = updated {
            self.store_at(doc, frame, location, updated)?;
        }
        Ok(result)
    }

    pub(super) fn bytecode_collect_args(
        &mut self,
        frame: &Frame<'_>,
        args: &[(Reg, bool)],
    ) -> Vec<ScriptValue> {
        self.collect_args(frame, args)
    }

    fn collect_args(&mut self, frame: &Frame<'_>, args: &[(Reg, bool)]) -> Vec<ScriptValue> {
        if args.is_empty() {
            return Vec::new();
        }
        let mut out = self.spare_arg_lists.pop().unwrap_or_default();
        out.reserve(args.len());
        for &(reg, spread) in args {
            if !spread {
                out.push(self.reg(frame, reg));
            } else if let ScriptValue::Array(values) = self.reg_ref(frame, reg) {
                out.extend(values.items().iter().cloned());
            }
        }
        out
    }

    /// Stores a new version of a receiver where it came from.
    fn store_at(
        &mut self,
        doc: &mut Document,
        frame: &mut Frame<'_>,
        mut location: &Location,
        mut updated: ScriptValue,
    ) -> Result<(), LumenError> {
        loop {
            match location {
                Location::Nowhere => return Ok(()),
                Location::Local(reg) => return self.set_local(frame, *reg, updated),
                Location::Name(name) => {
                    let Some(name) = frame.code.names.get(usize::from(*name)) else {
                        return Ok(());
                    };
                    return self.assign_existing_or_global(name.name(), updated);
                }
                Location::Property { owner, key, outer } => {
                    let key = match key {
                        Key::Named(name) => ReceiverKey::Named(name),
                        Key::Register(reg) => ReceiverKey::Indexed(self.reg(frame, *reg)),
                    };
                    let holder = self.reg(frame, *owner);
                    match self.store_into_owner(doc, holder, key, updated)? {
                        Some(holder) => {
                            self.set_reg(frame, *owner, holder.clone());
                            updated = holder;
                            location = outer;
                        }
                        None => return Ok(()),
                    }
                }
            }
        }
    }

    fn code_name<'c>(&self, code: &'c Code, name: u16) -> Result<&'c Ident, EvalAbort> {
        code.names.get(usize::from(name)).ok_or_else(Self::bad_code)
    }

    fn code_site<'c>(&self, code: &'c Code, site: u16) -> Result<&'c Site, EvalAbort> {
        code.sites.get(usize::from(site)).ok_or_else(Self::bad_code)
    }

    /// An instruction that does not fit its tables: a compiler bug, reported instead of a
    /// panic.
    pub(super) fn bytecode_error() -> EvalAbort {
        Self::bad_code()
    }

    fn bad_code() -> EvalAbort {
        EvalAbort::Lumen(record(
            ErrorTier::High,
            Subsystem::Script,
            "SCRIPT_BYTECODE_ERROR",
            "compiled function is inconsistent",
        ))
    }
}

/// The table index of a class instance.
#[inline]
pub(super) fn instance_id(pairs: &[(String, ScriptValue)]) -> Option<usize> {
    // Canonical instances keep their tag and index first; other layouts use the general
    // lookup so that every representation keeps its meaning.
    if let [(tag_key, ScriptValue::String(tag)), (id_key, ScriptValue::Number(id)), ..] = pairs {
        if tag_key == crate::dom_api::TAG_KEY
            && tag.as_str() == "instance"
            && id_key == "__lumen_instance_id"
            && *id >= 0.0
            && id.is_finite()
        {
            return Some(*id as usize);
        }
    }
    None
}
