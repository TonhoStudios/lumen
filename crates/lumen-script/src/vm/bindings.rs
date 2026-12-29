//! Variable lookup and binding patterns (destructuring).

use super::*;

/// What a name refers to.
pub(super) enum NameRef {
    /// A binding of an environment, holding this value.
    Binding(ScriptValue),
    /// A property of the object of a `with` statement around the code.
    WithObject(ScriptValue),
    /// Nothing declares it.
    Missing,
}

impl ScriptContext {
    pub(super) fn capture_scopes(&mut self) -> Result<Vec<Scope>, LumenError> {
        let local_scopes = self.scopes.len().saturating_sub(1);
        let bytes = local_scopes
            .saturating_mul(std::mem::size_of::<Scope>())
            .saturating_add(32);
        self.alloc_heap(bytes)?;
        Ok(self.scopes.iter().skip(1).cloned().collect())
    }

    pub(super) fn lookup_var(&self, name: &str) -> Option<ScriptValue> {
        self.scopes.iter().rev().find_map(|scope| scope.get(name))
    }

    /// [`lookup_var`](Self::lookup_var) for an identifier of the syntax tree: tries the
    /// position the innermost environment held it at last time, then looks it up and
    /// remembers where the innermost environment holds it.
    pub(super) fn lookup_ident(&self, ident: &crate::ident::Ident) -> Option<ScriptValue> {
        let name: &str = ident.name();
        let top = self.scopes.len().checked_sub(1)?;
        if let Some(slot) = ident.slot_hint() {
            if let Some(value) = self.scopes[top].get_at(slot, name) {
                return Some(value);
            }
        }
        if let Some(value) = self.outer_binding(ident, false) {
            return Some(value);
        }
        for (index, scope) in self.scopes.iter().enumerate().rev() {
            if let Some((slot, value)) = scope.get_slotted(name) {
                if let Some(slot) = slot {
                    if index == top {
                        ident.remember_slot(slot);
                    } else {
                        ident.remember_outer(top - index, slot);
                    }
                }
                return Some(value);
            }
        }
        None
    }

    /// The value in the enclosing environment where the last lookup found this name, when no
    /// environment between it and the innermost one can hold the name (or, for resolution,
    /// can be a with environment).
    #[inline]
    fn outer_binding(&self, ident: &crate::ident::Ident, check_with: bool) -> Option<ScriptValue> {
        let (depth, slot) = ident.outer_hint()?;
        let top = self.scopes.len().checked_sub(1)?;
        let target = top.checked_sub(depth)?;
        let name: &str = ident.name();
        for scope in self.scopes[target + 1..=top].iter().rev() {
            if !scope.lacks(name) || (check_with && scope.is_with()) {
                return None;
            }
        }
        if check_with && self.scopes[target].is_with() {
            return None;
        }
        self.scopes[target].get_at(slot, name)
    }

    /// The value of `ident` if the innermost environment holds it where it was last found.
    #[inline]
    pub(super) fn innermost_binding(&self, ident: &crate::ident::Ident) -> Option<ScriptValue> {
        self.scopes.last()?.get_at(ident.slot_hint()?, ident.name())
    }

    /// Where `ident` refers to, `with` statements included: like
    /// [`lookup_ident`](Self::lookup_ident), except that the object of a `with` environment
    /// on the way answers for the names it has (including `Proxy` `has` traps and
    /// `Symbol.unscopables`), as [`NameRef::WithObject`].
    #[allow(clippy::too_many_arguments)]
    pub(super) fn resolve_ident(
        &mut self,
        doc: &mut Document,
        ident: &crate::ident::Ident,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<NameRef, EvalAbort> {
        let name: &str = ident.name();
        let Some(top) = self.scopes.len().checked_sub(1) else {
            return Ok(NameRef::Missing);
        };
        if let Some(slot) = ident.slot_hint() {
            if let Some(value) = self.scopes[top].get_at(slot, name) {
                return Ok(NameRef::Binding(value));
            }
        }
        if let Some(value) = self.outer_binding(ident, true) {
            return Ok(NameRef::Binding(value));
        }
        for index in (0..self.scopes.len()).rev() {
            if self.scopes[index].is_with() {
                if let Some(object) = self.scopes[index].with_target() {
                    if self.with_object_has(
                        doc,
                        &object,
                        name,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )? {
                        return Ok(NameRef::WithObject(object));
                    }
                }
            }
            if let Some((slot, value)) = self.scopes[index].get_slotted(name) {
                if let Some(slot) = slot {
                    if index == top {
                        ident.remember_slot(slot);
                    } else {
                        ident.remember_outer(top - index, slot);
                    }
                }
                return Ok(NameRef::Binding(value));
            }
        }
        Ok(NameRef::Missing)
    }

    /// Whether a `with` statement's target object binds `name` (ES `HasBinding` for an
    /// Object Environment Record: `HasProperty` including `Proxy` `has` trap, then
    /// `Symbol.unscopables` check).
    #[allow(clippy::too_many_arguments)]
    fn with_object_has(
        &mut self,
        doc: &mut Document,
        object: &ScriptValue,
        name: &str,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<bool, EvalAbort> {
        let has = if self.proxy_id(object).is_some() {
            self.contains_property(
                doc,
                object,
                name,
                fuel,
                call_depth,
                event_state.as_deref_mut(),
            )?
        } else {
            self.has_property(doc, object, name)
        };
        if !has {
            return Ok(false);
        }
        // Check `object[Symbol.unscopables][name]` when `Symbol.unscopables` is an object.
        let unscopables = self.read_script_property(
            doc,
            object,
            &ReceiverKey::Named("@@unscopables"),
            fuel,
            call_depth,
            event_state.as_deref_mut(),
        )?;
        if matches!(
            unscopables,
            ScriptValue::Object(_)
                | ScriptValue::ObjectRef(_)
                | ScriptValue::Array(_)
                | ScriptValue::Function(_)
        ) {
            let blocked = self.read_script_property(
                doc,
                &unscopables,
                &ReceiverKey::Named(name),
                fuel,
                call_depth,
                event_state,
            )?;
            if blocked.is_truthy() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// [`assign_existing_or_global`](Self::assign_existing_or_global) for an identifier of
    /// the syntax tree, trying its remembered position in the innermost environment first.
    pub(super) fn assign_ident(
        &mut self,
        ident: &crate::ident::Ident,
        value: ScriptValue,
    ) -> Result<(), LumenError> {
        let name: &str = ident.name();
        let (Some(slot), Some(top)) = (ident.slot_hint(), self.scopes.len().checked_sub(1)) else {
            return self.assign_existing_or_global(name, value);
        };
        self.charge_large_string(&value)?;
        let charged = estimate_value_bytes(&value);
        self.alloc_heap(charged)?;
        let top = &self.scopes[top];
        match top.assign_at(slot, name, value) {
            Ok(old) => {
                top.charge(charged, &self.heap_released);
                let released = top.uncharge(estimate_value_bytes(&old));
                self.release_heap(released);
                self.release_replaced_large_string(&old);
                Ok(())
            }
            Err(value) => {
                self.release_heap(charged);
                self.assign_existing_or_global(name, value)
            }
        }
    }

    /// The value of `name` when no scope declares it: a property of `window`, a method every
    /// object inherits (`hasOwnProperty`), or the element with that `id`. `None` when there is
    /// nothing with that name.
    pub(super) fn undeclared_name(
        &self,
        doc: &Document,
        name: &str,
    ) -> Result<Option<ScriptValue>, LumenError> {
        let window = make_window_object();
        let value = self.get_member_value(doc, &window, name)?;
        if !matches!(value, ScriptValue::Undefined) {
            return Ok(Some(value));
        }
        if name == "toString" {
            return Ok(Some(ScriptValue::Function(self.host_fns.obj_to_string)));
        }
        let inherited = self.object_prototype_member(name);
        if !matches!(inherited, ScriptValue::Undefined) {
            return Ok(Some(inherited));
        }
        if let Some(element) = doc.get_element_by_id(name) {
            return Ok(Some(ScriptValue::Element(element)));
        }
        // `event` exists on `window` and is undefined outside an event listener.
        Ok(matches!(name, "undefined" | "event").then_some(ScriptValue::Undefined))
    }

    /// The `ReferenceError` of using a name that does not exist.
    pub(super) fn not_defined_error(&self, name: &str) -> EvalAbort {
        let message = format!("{name} is not defined {}", self.describe_origin());
        self.guarded_error("SCRIPT_REFERENCE_ERROR", "SCRIPT_REFERENCE_IN_TRY", message)
    }

    /// Assigns to the nearest binding called `name`, or creates a global one. The new value is
    /// charged to the heap and owned by that binding's scope; the replaced value's charge is
    /// returned.
    pub(super) fn assign_existing_or_global(
        &mut self,
        name: &str,
        mut value: ScriptValue,
    ) -> Result<(), LumenError> {
        self.charge_large_string(&value)?;
        let charged = estimate_value_bytes(&value);
        self.alloc_heap(charged)?;
        for index in (0..self.scopes.len()).rev() {
            if self.scopes[index].lacks(name) {
                continue;
            }
            let scope = self.scopes[index].clone();
            match scope.assign(name, value) {
                Ok(old) => {
                    scope.charge(charged, &self.heap_released);
                    let released = scope.uncharge(estimate_value_bytes(&old));
                    self.release_heap(released);
                    self.release_replaced_large_string(&old);
                    return Ok(());
                }
                Err(unassigned) => value = unassigned,
            }
        }
        // No binding anywhere: sloppy-mode assignment creates a global.
        self.alloc_heap(name.len())?;
        if let Some(global_scope) = self.scopes.first() {
            global_scope.insert(name.to_owned().into(), value);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn bind_pattern_in_current_scope(
        &mut self,
        doc: &mut Document,
        pattern: &BindingPattern,
        val: ScriptValue,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
        depth: usize,
    ) -> Result<(), EvalAbort> {
        self.bind_pattern_in_scope(
            doc,
            pattern,
            val,
            false,
            fuel,
            call_depth,
            event_state,
            depth,
        )
    }

    pub(super) fn declare_undefined_for_kind(&self, name: &crate::JsStr, is_var: bool) {
        let target = if is_var {
            self.scopes
                .iter()
                .rev()
                .find(|s| !s.is_block())
                .or_else(|| self.scopes.first())
        } else {
            self.scopes.last()
        };
        if let Some(scope) = target {
            scope.declare_undefined(name);
        }
    }

    /// Binds `name` in the scope selected by `is_var`. `charged` is the heap already charged
    /// for the binding: the scope owns it from now on and returns it once no frame or closure
    /// can reach the scope. A replaced binding gives its own charge back immediately.
    pub(super) fn insert_binding_for_kind(
        &mut self,
        name: crate::JsStr,
        val: ScriptValue,
        is_var: bool,
        charged: usize,
    ) {
        let target = if is_var {
            self.scopes
                .iter()
                .rev()
                .find(|s| !s.is_block())
                .or_else(|| self.scopes.first())
        } else {
            self.scopes.last()
        };
        let Some(scope) = target else {
            self.release_heap(charged);
            return;
        };
        let replaced_bytes = name.len();
        scope.charge(charged, &self.heap_released);
        if let Some(old) = scope.insert(name, val) {
            let released =
                scope.uncharge(replaced_bytes.saturating_add(estimate_value_bytes(&old)));
            self.release_heap(released);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn bind_pattern_in_scope(
        &mut self,
        doc: &mut Document,
        pattern: &BindingPattern,
        val: ScriptValue,
        is_var: bool,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
        depth: usize,
    ) -> Result<(), EvalAbort> {
        let next_depth = depth.saturating_add(1);
        self.check_call_depth(next_depth)?;

        match pattern {
            BindingPattern::Ident(name) => {
                self.charge_large_string(&val)?;
                let charged = name.len().saturating_add(estimate_value_bytes(&val));
                self.alloc_heap(charged)?;
                self.insert_binding_for_kind(name.clone(), val, is_var, charged);
                Ok(())
            }
            BindingPattern::Target(target) => {
                self.store_value(doc, target, val, fuel, call_depth, event_state)?;
                Ok(())
            }
            BindingPattern::Array(elems) => {
                let mut iterator =
                    self.open_iterator(doc, &val, fuel, call_depth, event_state.as_deref_mut())?;
                let mut done = false;
                for elem in elems {
                    if let ArrayPatternElem::Rest(pattern) = elem {
                        let mut rest = Vec::new();
                        while let Some(value) = self.iterator_step(
                            doc,
                            &mut iterator,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )? {
                            self.step_fuel(fuel)?;
                            rest.push(value);
                        }
                        done = true;
                        self.charge_array_bytes(&rest)?;
                        self.bind_pattern_in_scope(
                            doc,
                            pattern,
                            ScriptValue::Array(JsArray::from(rest)),
                            is_var,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                            next_depth,
                        )?;
                        continue;
                    }
                    let step = if done {
                        None
                    } else {
                        self.iterator_step(
                            doc,
                            &mut iterator,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?
                    };
                    done = step.is_none();
                    let ArrayPatternElem::Elem { pattern, default } = elem else {
                        continue;
                    };
                    let value = match (step, default) {
                        (None | Some(ScriptValue::Undefined), Some(default)) => self.eval_expr(
                            doc,
                            default,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?,
                        (step, _) => step.unwrap_or(ScriptValue::Undefined),
                    };
                    self.bind_pattern_in_scope(
                        doc,
                        pattern,
                        value,
                        is_var,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                        next_depth,
                    )?;
                }
                if !done {
                    self.close_iterator(doc, &iterator, fuel, call_depth, event_state)?;
                }
                Ok(())
            }
            BindingPattern::Object(props) => {
                if matches!(val, ScriptValue::Undefined | ScriptValue::Null) {
                    let kind = if matches!(val, ScriptValue::Null) {
                        "null"
                    } else {
                        "undefined"
                    };
                    let first_key = props.iter().find_map(|p| match p {
                        ObjectPatternProp::Prop {
                            key,
                            computed: None,
                            ..
                        } => Some(key.as_str()),
                        _ => None,
                    });
                    let msg = match first_key {
                        Some(key) => format!("cannot destructure property '{key}' of {kind}"),
                        None => format!("cannot destructure properties of {kind}"),
                    };
                    return Err(self.method_type_error(msg));
                }
                let mut consumed = Vec::new();
                for prop in props {
                    match prop {
                        ObjectPatternProp::Prop {
                            key,
                            computed,
                            pattern,
                            default,
                        } => {
                            let key = match computed {
                                Some(expr) => self
                                    .eval_property_key(
                                        doc,
                                        expr,
                                        fuel,
                                        call_depth,
                                        event_state.as_deref_mut(),
                                    )?
                                    .to_js_string(),
                                None => key.clone(),
                            };
                            consumed.push(key.clone());
                            // Through getters and proxies: bundlers export modules as getters.
                            let raw = self.read_script_property(
                                doc,
                                &val,
                                &ReceiverKey::Named(&key),
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?;
                            let bound = if matches!(raw, ScriptValue::Undefined) {
                                match default {
                                    Some(def_expr) => self.eval_expr(
                                        doc,
                                        def_expr,
                                        fuel,
                                        call_depth,
                                        event_state.as_deref_mut(),
                                    )?,
                                    None => ScriptValue::Undefined,
                                }
                            } else {
                                raw
                            };
                            self.bind_pattern_in_scope(
                                doc,
                                pattern,
                                bound,
                                is_var,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                                next_depth,
                            )?;
                        }
                        ObjectPatternProp::Rest(rest_name) => {
                            let rest_pairs = self.copied_properties(
                                doc,
                                &val,
                                &consumed,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?;
                            let rest = self.alloc_plain_object(rest_pairs)?;
                            self.insert_binding_for_kind(rest_name.clone().into(), rest, is_var, 0);
                        }
                        ObjectPatternProp::RestTarget(target) => {
                            let rest_pairs = self.copied_properties(
                                doc,
                                &val,
                                &consumed,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?;
                            let rest = self.alloc_plain_object(rest_pairs)?;
                            self.store_value(
                                doc,
                                target,
                                rest,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?;
                        }
                    }
                }
                Ok(())
            }
        }
    }

    /// The values of a built-in iterable; `None` when `value` is not one. An iterator gives
    /// the values it has left.
    pub(super) fn builtin_iterable_items(
        &mut self,
        value: &ScriptValue,
    ) -> Result<Option<Vec<ScriptValue>>, LumenError> {
        let items = match value {
            ScriptValue::Array(items) => {
                return Ok(Some(
                    items
                        .items()
                        .iter()
                        .map(|value| value.array_item_value().clone())
                        .collect(),
                ))
            }
            ScriptValue::Binary(value) if value.element_kind().is_some() => value.values(),
            ScriptValue::String(text) => text
                .chars()
                .map(|c| ScriptValue::String(c.to_string().into()))
                .collect(),
            ScriptValue::Object(pairs) => match host_object_tag(pairs) {
                Some("map") => host_usize_field(pairs, "__lumen_map_id")
                    .map_or_else(Vec::new, |id| self.map_entries(id)),
                Some("set") => host_usize_field(pairs, "__lumen_set_id")
                    .map_or_else(Vec::new, |id| self.set_values(id)),
                _ => return Ok(None),
            },
            _ => return Ok(None),
        };
        self.charge_array_bytes(&items)?;
        Ok(Some(items))
    }
}
