//! Variable lookup and binding patterns (destructuring).

use super::*;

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

    /// Assigns to the nearest binding called `name`, or creates a global one. The new value is
    /// charged to the heap and owned by that binding's scope; the replaced value's charge is
    /// returned.
    pub(super) fn assign_existing_or_global(
        &mut self,
        name: &str,
        mut value: ScriptValue,
    ) -> Result<(), LumenError> {
        let charged = estimate_value_bytes(&value);
        self.alloc_heap(charged)?;
        for index in (0..self.scopes.len()).rev() {
            let scope = self.scopes[index].clone();
            match scope.assign(name, value) {
                Ok(old) => {
                    scope.charge(charged, &self.heap_released);
                    let released = scope.uncharge(estimate_value_bytes(&old));
                    self.release_heap(released);
                    return Ok(());
                }
                Err(unassigned) => value = unassigned,
            }
        }
        // No binding anywhere: sloppy-mode assignment creates a global.
        self.alloc_heap(name.len())?;
        if let Some(global_scope) = self.scopes.first() {
            global_scope.insert(name.to_owned(), value);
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

    pub(super) fn declare_undefined_for_kind(&self, name: &str, is_var: bool) {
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
        name: String,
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
                let charged = name.len().saturating_add(estimate_value_bytes(&val));
                self.alloc_heap(charged)?;
                self.insert_binding_for_kind(name.clone(), val, is_var, charged);
                Ok(())
            }
            BindingPattern::Target(target) => {
                self.eval_assign(
                    doc,
                    target,
                    AssignOp::Assign,
                    val,
                    fuel,
                    call_depth,
                    event_state,
                )?;
                Ok(())
            }
            BindingPattern::Array(elems) => {
                let items =
                    self.iterable_values(doc, &val, fuel, call_depth, event_state.as_deref_mut())?;
                let mut idx = 0usize;
                for elem in elems {
                    match elem {
                        ArrayPatternElem::Hole => {
                            idx = idx.saturating_add(1);
                        }
                        ArrayPatternElem::Rest(rest_pat) => {
                            let rest_items = if idx < items.len() {
                                items[idx..].to_vec()
                            } else {
                                Vec::new()
                            };
                            self.charge_array_bytes(&rest_items)?;
                            self.bind_pattern_in_scope(
                                doc,
                                rest_pat,
                                ScriptValue::Array(JsArray::from(rest_items)),
                                is_var,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                                next_depth,
                            )?;
                        }
                        ArrayPatternElem::Elem { pattern, default } => {
                            let raw = items.get(idx).cloned().unwrap_or(ScriptValue::Undefined);
                            idx = idx.saturating_add(1);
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
                    }
                }
                Ok(())
            }
            BindingPattern::Object(props) => {
                if matches!(val, ScriptValue::Undefined | ScriptValue::Null) {
                    return Err(EvalAbort::Lumen(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_TYPE_ERROR",
                        "cannot destructure property of undefined or null",
                    )));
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
                                    .eval_expr(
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
                            let raw = self.get_member_value(doc, &val, &key)?;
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
                            let mut rest_pairs = Vec::new();
                            for (k, v) in self.extract_object_spread_pairs(&val) {
                                if !consumed.iter().any(|ck| ck == &k) {
                                    rest_pairs.push((k, v));
                                }
                            }
                            let rest = self.alloc_plain_object(rest_pairs)?;
                            self.insert_binding_for_kind(rest_name.clone(), rest, is_var, 0);
                        }
                        ObjectPatternProp::RestTarget(target) => {
                            let mut rest_pairs = Vec::new();
                            for (k, v) in self.extract_object_spread_pairs(&val) {
                                if !consumed.iter().any(|ck| ck == &k) {
                                    rest_pairs.push((k, v));
                                }
                            }
                            let rest = self.alloc_plain_object(rest_pairs)?;
                            self.eval_assign(
                                doc,
                                target,
                                AssignOp::Assign,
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

    pub(super) fn extract_iterable_items(
        &mut self,
        val: &ScriptValue,
    ) -> Result<Vec<ScriptValue>, LumenError> {
        match val {
            ScriptValue::Array(items) => Ok(items
                .items()
                .iter()
                .map(|value| value.array_item_value().clone())
                .collect()),
            ScriptValue::String(s) => {
                let chars: Vec<ScriptValue> = s
                    .chars()
                    .map(|c| ScriptValue::String(c.to_string()))
                    .collect();
                self.charge_array_bytes(&chars)?;
                Ok(chars)
            }
            ScriptValue::Object(pairs) => match host_object_tag(pairs) {
                Some("map") => {
                    let Some(map_id) = host_usize_field(pairs, "__lumen_map_id") else {
                        return Ok(Vec::new());
                    };
                    let entries = self.map_entries(map_id);
                    self.charge_array_bytes(&entries)?;
                    Ok(entries)
                }
                Some("set") => {
                    let Some(set_id) = host_usize_field(pairs, "__lumen_set_id") else {
                        return Ok(Vec::new());
                    };
                    let vals = self.set_values(set_id);
                    self.charge_array_bytes(&vals)?;
                    Ok(vals)
                }
                // An iterator (from a generator or `[Symbol.iterator]()`): what it has left.
                Some("iterator") => {
                    let Some((items, pos)) = host_usize_field(pairs, "__lumen_iter_id")
                        .and_then(|id| self.iterators.get_mut(id))
                    else {
                        return Ok(Vec::new());
                    };
                    let rest = items.get(*pos..).map(<[_]>::to_vec).unwrap_or_default();
                    *pos = items.len();
                    Ok(rest)
                }
                other => Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    format!(
                        "value is not iterable (object tag: {}) {}",
                        other.unwrap_or("none"),
                        self.describe_origin()
                    ),
                )),
            },
            ScriptValue::Null => Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                format!(
                    "value is not iterable (type: null) {}",
                    self.describe_origin()
                ),
            )),
            other => Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                format!(
                    "value is not iterable (type: {}) {}",
                    other.type_of(),
                    self.describe_origin()
                ),
            )),
        }
    }
}
