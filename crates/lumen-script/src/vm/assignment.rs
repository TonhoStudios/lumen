//! Assignment, `++`/`--` and `delete`.
//!
//! The target is resolved to a [`Place`] before the assigned value is computed, and only
//! once: `(e = {}).self = e` stores the new object, `a[i++] += 1` advances `i` once, and
//! `x ??= make()` calls `make` only when it is needed.

use super::*;

/// Where an assignment stores its value.
enum Place<'a> {
    Binding(&'a crate::ident::Ident),
    Property {
        object: ScriptValue,
        key: ReceiverKey<'a>,
        /// Where `object` came from, to store a new version of a host object held by value.
        location: Option<ReceiverLocation<'a>>,
    },
    SuperProperty {
        key: String,
    },
}

impl ScriptContext {
    fn syntax_error(message: &str) -> EvalAbort {
        EvalAbort::Lumen(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_SYNTAX_ERROR",
            message,
        ))
    }

    /// Evaluates the object and the key of `target`, in the order they are written.
    fn resolve_place<'a>(
        &mut self,
        doc: &mut Document,
        target: &'a AssignTarget,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<Place<'a>, EvalAbort> {
        let object = match target {
            AssignTarget::Ident(name) => {
                return Ok(
                    match self.resolve_ident(doc, name, fuel, depth, event.as_deref_mut())? {
                        // A name the object of `with` has is its property.
                        bindings::NameRef::WithObject(object) => Place::Property {
                            object,
                            key: ReceiverKey::Named(name),
                            location: None,
                        },
                        _ => Place::Binding(name),
                    },
                );
            }
            AssignTarget::SuperMember { property } => {
                return Ok(Place::SuperProperty {
                    key: property.clone(),
                });
            }
            AssignTarget::SuperIndex(index) => {
                let key = self
                    .eval_property_key(doc, index, fuel, depth, event)?
                    .to_js_string();
                return Ok(Place::SuperProperty { key });
            }
            AssignTarget::Member { object, .. } | AssignTarget::Index { object, .. } => object,
            AssignTarget::Pattern(_) => {
                return Err(Self::syntax_error("invalid destructuring target"))
            }
        };
        let (object, location) =
            self.eval_method_receiver(doc, object, fuel, depth, event.as_deref_mut())?;
        let key = match target {
            AssignTarget::Index { index, .. } => ReceiverKey::Indexed(
                match self.eval_property_key(doc, index, fuel, depth, event)? {
                    key @ (ScriptValue::Number(_) | ScriptValue::String(_)) => key,
                    other => ScriptValue::String(other.to_js_string().into()),
                },
            ),
            AssignTarget::Member { property, .. } => ReceiverKey::Named(property),
            _ => ReceiverKey::Named(""),
        };
        Ok(Place::Property {
            object,
            key,
            location,
        })
    }

    fn read_place(
        &mut self,
        doc: &mut Document,
        place: &Place<'_>,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        match place {
            Place::Binding(name) => {
                let held = self.lookup_ident(name).unwrap_or(ScriptValue::Undefined);
                if accessors::accessor_parts(&held).is_none() {
                    return Ok(held);
                }
                self.resolve_accessor_read(doc, &make_window_object(), held, fuel, depth, event)
            }
            Place::Property { object, key, .. } => {
                self.read_script_property(doc, object, key, fuel, depth, event)
            }
            Place::SuperProperty { key } => self.read_super_member(doc, key, fuel, depth, event),
        }
    }

    fn write_place(
        &mut self,
        doc: &mut Document,
        place: Place<'_>,
        value: ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<(), EvalAbort> {
        let (object, key, location) = match place {
            Place::Binding(name) => {
                let held = self
                    .accessors_defined
                    .then(|| self.lookup_ident(name))
                    .flatten();
                let Some((_, setter)) = held.as_ref().and_then(accessors::accessor_parts) else {
                    return Ok(self.assign_ident(name, value)?);
                };
                if let Some(setter) = setter {
                    let window = Some(make_window_object());
                    let args = vec![value];
                    self.call_user_fn_with_this(doc, setter, args, window, fuel, depth, event)?;
                }
                return Ok(());
            }
            Place::SuperProperty { key } => {
                return self.write_super_member(doc, &key, value, fuel, depth, event);
            }
            Place::Property {
                object,
                key,
                location,
            } => (object, key, location),
        };
        if let Some(updated) = self.write_member(doc, &object, &key, value, fuel, depth, event)? {
            self.store_method_receiver(doc, location, updated)?;
        }
        Ok(())
    }

    /// Writes a property of `object`. A host object held by value gives back its new
    /// version, for the caller to store where the object came from.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn write_member(
        &mut self,
        doc: &mut Document,
        object: &ScriptValue,
        key: &ReceiverKey<'_>,
        value: ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<Option<ScriptValue>, EvalAbort> {
        // The common case first: an existing element of an array.
        if let (ScriptValue::Array(array), ReceiverKey::Indexed(ScriptValue::Number(position))) =
            (object, key)
        {
            if *position >= 0.0 && position.fract() == 0.0 && array.restriction() == 0 {
                if let Some(slot) = array.items().get_mut(*position as usize) {
                    *slot = value;
                    return Ok(None);
                }
            }
        }
        if let (ScriptValue::Binary(target), ReceiverKey::Indexed(ScriptValue::Number(position))) =
            (object, key)
        {
            if *position >= 0.0
                && position.fract() == 0.0
                && matches!(value, ScriptValue::Number(_))
                && target.element_kind().is_some_and(|kind| !kind.is_bigint())
            {
                target.set(*position as usize, &value);
                return Ok(None);
            }
        }
        let name = match key {
            ReceiverKey::Named(name) => std::borrow::Cow::Borrowed(*name),
            ReceiverKey::Indexed(index) => index.key_text(),
        };
        let written = self.write_property(doc, object, &name, value, fuel, depth, event)?;
        Ok(match written {
            property_ops::Written::Replaced(updated) => Some(updated),
            _ => None,
        })
    }

    /// Assigns a variable or global by name, running its setter if it has one.
    pub(super) fn store_name(
        &mut self,
        doc: &mut Document,
        name: &crate::ident::Ident,
        value: ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<(), EvalAbort> {
        self.write_place(doc, Place::Binding(name), value, fuel, depth, event)
    }

    /// `target op value`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn eval_assignment(
        &mut self,
        doc: &mut Document,
        target: &AssignTarget,
        op: AssignOp,
        value: &Expr,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        if matches!(target, AssignTarget::Pattern(_)) {
            if op != AssignOp::Assign {
                return Err(Self::syntax_error("destructuring assignment must use '='"));
            }
            let value = self.eval_expr(doc, value, fuel, depth, event.as_deref_mut())?;
            self.store_value(doc, target, value.clone(), fuel, depth, event)?;
            return Ok(value);
        }
        let place = self.resolve_place(doc, target, fuel, depth, event.as_deref_mut())?;
        let result = if op == AssignOp::Assign {
            self.eval_expr(doc, value, fuel, depth, event.as_deref_mut())?
        } else {
            let current = self.read_place(doc, &place, fuel, depth, event.as_deref_mut())?;
            let settled = match op {
                AssignOp::AndAssign => !current.is_truthy(),
                AssignOp::OrAssign => current.is_truthy(),
                AssignOp::NullishAssign => {
                    !matches!(current, ScriptValue::Null | ScriptValue::Undefined)
                }
                _ => false,
            };
            if settled {
                return Ok(current);
            }
            let value = self.eval_expr(doc, value, fuel, depth, event.as_deref_mut())?;
            if matches!(
                op,
                AssignOp::AndAssign | AssignOp::OrAssign | AssignOp::NullishAssign
            ) {
                value
            } else {
                let op = assign_op_to_binary(op);
                let of_numbers = match (&current, &value) {
                    (ScriptValue::Number(left), ScriptValue::Number(right)) => {
                        operators::number_binary(op, *left, *right)
                    }
                    _ => None,
                };
                match of_numbers {
                    Some(result) => result,
                    None => {
                        let (left, right) =
                            self.primitive_operands(doc, op, current, value, fuel, depth)?;
                        self.eval_binary(op, left, right)?
                    }
                }
            }
        };
        self.write_place(doc, place, result.clone(), fuel, depth, event)?;
        Ok(result)
    }

    /// Stores a value that is already computed in `target` (destructuring, loops).
    pub(super) fn store_value(
        &mut self,
        doc: &mut Document,
        target: &AssignTarget,
        value: ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<(), EvalAbort> {
        if let AssignTarget::Pattern(pattern) = target {
            return self.bind_pattern_in_scope(doc, pattern, value, false, fuel, depth, event, 0);
        }
        let place = self.resolve_place(doc, target, fuel, depth, event.as_deref_mut())?;
        self.write_place(doc, place, value, fuel, depth, event)
    }

    /// `++target`, `target++` and the same with `--`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn eval_update(
        &mut self,
        doc: &mut Document,
        target: &AssignTarget,
        delta: f64,
        prefix: bool,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let place = self.resolve_place(doc, target, fuel, depth, event.as_deref_mut())?;
        let current = self.read_place(doc, &place, fuel, depth, event.as_deref_mut())?;
        let (old, new) =
            self.step_value(doc, current, delta < 0.0, fuel, depth, event.as_deref_mut())?;
        self.write_place(doc, place, new.clone(), fuel, depth, event)?;
        Ok(if prefix { new } else { old })
    }

    /// The numeric value of `current` and the one `++` or `--` gives it.
    pub(super) fn step_value(
        &mut self,
        doc: &mut Document,
        current: ScriptValue,
        decrement: bool,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<(ScriptValue, ScriptValue), EvalAbort> {
        let delta = if decrement { -1.0 } else { 1.0 };
        let old = match current {
            ScriptValue::Number(number) => number,
            ScriptValue::BigInt(old) => {
                let one = Arc::new(BigInt::one());
                let new = self.eval_binary(
                    if decrement {
                        BinaryOp::Sub
                    } else {
                        BinaryOp::Add
                    },
                    ScriptValue::BigInt(Arc::clone(&old)),
                    ScriptValue::BigInt(one),
                )?;
                return Ok((ScriptValue::BigInt(old), new));
            }
            other => self
                .to_primitive(doc, other, Hint::Number, fuel, depth, event)?
                .to_number(),
        };
        Ok((ScriptValue::Number(old), ScriptValue::Number(old + delta)))
    }

    /// `delete target`: removes a property; anything else is evaluated and kept.
    pub(super) fn eval_delete(
        &mut self,
        doc: &mut Document,
        target: &Expr,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let (Expr::Member { object, .. } | Expr::Index { object, .. }) = target else {
            self.eval_expr(doc, target, fuel, call_depth, event_state)?;
            return Ok(ScriptValue::Bool(true));
        };
        let receiver = self.eval_expr(doc, object, fuel, call_depth, event_state.as_deref_mut())?;
        let key = match target {
            Expr::Member { property, .. } => property.clone(),
            Expr::Index { index, .. } => self
                .eval_property_key(doc, index, fuel, call_depth, event_state.as_deref_mut())?
                .to_js_string(),
            _ => String::new(),
        };
        let (gone, updated) =
            self.delete_property(doc, &receiver, &key, fuel, call_depth, event_state)?;
        if let (Some(updated), Expr::Ident(name)) = (updated, &**object) {
            self.assign_existing_or_global(name, updated)?;
        }
        Ok(ScriptValue::Bool(gone))
    }
}
