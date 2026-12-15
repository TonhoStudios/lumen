//! Plain objects: storage, enumerability, descriptors, spreading, cloning and proxies.

use super::*;

impl ScriptContext {
    /// Returns the stored properties of an object value from this context.
    #[must_use]
    pub fn object_properties<'a>(
        &'a self,
        value: &'a ScriptValue,
    ) -> Option<&'a [(String, ScriptValue)]> {
        match value {
            ScriptValue::Object(pairs) => Some(pairs),
            ScriptValue::ObjectRef(id) => self.plain_objects.get(*id).map(Vec::as_slice),
            _ => None,
        }
    }

    pub(crate) fn alloc_plain_object(
        &mut self,
        properties: ObjectProperties,
    ) -> Result<ScriptValue, LumenError> {
        let bytes = properties
            .iter()
            .map(|(key, value)| {
                key.len()
                    .saturating_add(estimate_value_bytes(value))
                    .saturating_add(24)
            })
            .fold(24usize, usize::saturating_add);
        self.alloc_heap(bytes.saturating_sub(24))?;
        self.store_charged_object(properties)
    }

    pub(crate) fn store_charged_object(
        &mut self,
        properties: ObjectProperties,
    ) -> Result<ScriptValue, LumenError> {
        self.alloc_heap(24)?;
        let id = self.plain_objects.len();
        self.plain_objects.push(properties);
        Ok(ScriptValue::ObjectRef(id))
    }

    pub(super) fn set_plain_property(
        &mut self,
        id: usize,
        key: &str,
        value: ScriptValue,
    ) -> Result<(), LumenError> {
        self.alloc_heap(
            key.len()
                .saturating_add(estimate_value_bytes(&value))
                .saturating_add(24),
        )?;
        let mut replaced = None;
        if let Some(properties) = self.plain_objects.get_mut(id) {
            if let Some((_, current)) = properties.iter_mut().find(|(name, _)| name == key) {
                replaced = Some(std::mem::replace(current, value));
            } else {
                properties.push((key.to_owned(), value));
            }
        }
        if let Some(old) = replaced {
            self.release_heap(
                key.len()
                    .saturating_add(estimate_value_bytes(&old))
                    .saturating_add(24),
            );
        }
        Ok(())
    }

    /// `structuredClone(value)`: a deep copy of plain data (objects, arrays, primitives,
    /// dates, maps and sets keep their identity semantics); functions and DOM nodes cannot be
    /// cloned, as in browsers.
    pub(super) fn structured_clone(
        &mut self,
        value: &ScriptValue,
        depth: usize,
    ) -> Result<ScriptValue, EvalAbort> {
        if depth > 256 {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_DATA_CLONE_ERROR",
                format!(
                    "structuredClone: value nested too deeply {}",
                    self.describe_origin()
                ),
            )));
        }
        let uncloneable = |ctx: &Self, what: &str| {
            EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_DATA_CLONE_ERROR",
                format!(
                    "DataCloneError: {what} could not be cloned {}",
                    ctx.describe_origin()
                ),
            ))
        };
        match value {
            ScriptValue::Function(_) => Err(uncloneable(self, "a function")),
            ScriptValue::Element(_) => Err(uncloneable(self, "a DOM node")),
            ScriptValue::Array(items) => {
                let snapshot = items.snapshot();
                let mut out = Vec::with_capacity(snapshot.len());
                for item in &snapshot {
                    out.push(if item.is_array_hole() {
                        item.clone()
                    } else {
                        self.structured_clone(item, depth + 1)?
                    });
                }
                self.charge_array_bytes(&out)?;
                Ok(ScriptValue::Array(JsArray::from(out)))
            }
            ScriptValue::ObjectRef(id) => {
                let entries: Vec<(String, ScriptValue)> = self
                    .plain_objects
                    .get(*id)
                    .map(|pairs| {
                        pairs
                            .iter()
                            .filter(|(k, _)| !crate::object::is_hidden_key(k))
                            .filter(|(k, _)| self.is_enumerable_own(value, k))
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default();
                let mut out = Vec::with_capacity(entries.len());
                for (k, v) in entries {
                    if accessors::accessor_parts(&v).is_some() {
                        continue;
                    }
                    out.push((k, self.structured_clone(&v, depth + 1)?));
                }
                Ok(self.alloc_plain_object(out)?)
            }
            ScriptValue::Object(pairs) => match host_object_tag(pairs) {
                None | Some("date") => Ok(value.clone()),
                Some(tag) => Err(uncloneable(self, &format!("a host object ({tag})"))),
            },
            _ => Ok(value.clone()),
        }
    }

    pub(super) fn mark_non_enumerable(&mut self, id: usize, key: &str) {
        self.non_enumerable
            .entry(id)
            .or_default()
            .insert(key.to_string());
    }

    pub(super) fn forget_non_enumerable(&mut self, id: usize, key: &str) {
        if let Some(keys) = self.non_enumerable.get_mut(&id) {
            keys.remove(key);
            if keys.is_empty() {
                self.non_enumerable.remove(&id);
            }
        }
    }

    pub(super) fn is_non_enumerable(&self, id: usize, key: &str) -> bool {
        self.non_enumerable
            .get(&id)
            .is_some_and(|keys| keys.contains(key))
    }

    /// Whether own property `key` of `object` is listed by `Object.keys`, `for...in` and
    /// `JSON.stringify`: not a symbol, and not defined non-enumerable.
    pub(crate) fn is_enumerable_own(&self, object: &ScriptValue, key: &str) -> bool {
        if key.starts_with("@@") {
            return false;
        }
        match object {
            ScriptValue::ObjectRef(id) => !self.is_non_enumerable(*id, key),
            _ => true,
        }
    }

    pub(crate) fn proxy_target_handler(
        &self,
        proxy_val: &ScriptValue,
    ) -> Option<(ScriptValue, ScriptValue)> {
        let id = self.proxy_id(proxy_val)?;
        self.proxies.get(id).cloned()
    }

    /// The index into `proxies` of a proxy value, whether an object proxy or a
    /// callable proxy of a function.
    pub(crate) fn proxy_id(&self, value: &ScriptValue) -> Option<usize> {
        match value {
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("proxy") => {
                host_usize_field(pairs, "__lumen_proxy_id")
            }
            ScriptValue::Function(fid) => match self.functions.get(*fid) {
                Some(CallableFn::Host(HostBuiltin::ProxyCall(id))) => Some(*id),
                _ => None,
            },
            _ => None,
        }
    }

    /// Calls a callable proxy: its handler's `apply` trap when it has one, otherwise
    /// the target with the same `this` and arguments.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn proxy_apply(
        &mut self,
        doc: &mut Document,
        proxy_id: usize,
        args: Vec<ScriptValue>,
        this_val: Option<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let Some((target, handler)) = self.proxies.get(proxy_id).cloned() else {
            return Ok(ScriptValue::Undefined);
        };
        let trap = self.read_script_property(
            doc,
            &handler,
            &ReceiverKey::Named("apply"),
            fuel,
            call_depth,
            event_state.as_deref_mut(),
        )?;
        if let ScriptValue::Function(trap_id) = trap {
            self.alloc_heap(args.len().saturating_mul(16).saturating_add(32))?;
            let call_args = vec![
                target,
                this_val.unwrap_or(ScriptValue::Undefined),
                ScriptValue::Array(JsArray::from(args)),
            ];
            return self.call_fn_with_this(
                doc,
                trap_id,
                call_args,
                Some(handler),
                fuel,
                call_depth,
                event_state,
            );
        }
        let ScriptValue::Function(target_id) = target else {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                format!("proxy target is not a function {}", self.describe_origin()),
            )));
        };
        self.call_fn_with_this(
            doc,
            target_id,
            args,
            this_val,
            fuel,
            call_depth,
            event_state,
        )
    }

    /// Runs `new` on a callable proxy: its handler's `construct` trap when it has
    /// one, otherwise `new` on the target.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn proxy_construct(
        &mut self,
        doc: &mut Document,
        proxy_fn: usize,
        proxy_id: usize,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let Some((target, handler)) = self.proxies.get(proxy_id).cloned() else {
            return Ok(ScriptValue::Undefined);
        };
        let trap = self.read_script_property(
            doc,
            &handler,
            &ReceiverKey::Named("construct"),
            fuel,
            call_depth,
            event_state.as_deref_mut(),
        )?;
        if let ScriptValue::Function(trap_id) = trap {
            self.alloc_heap(args.len().saturating_mul(16).saturating_add(32))?;
            let call_args = vec![
                target,
                ScriptValue::Array(JsArray::from(args)),
                ScriptValue::Function(proxy_fn),
            ];
            return self.call_fn_with_this(
                doc,
                trap_id,
                call_args,
                Some(handler),
                fuel,
                call_depth,
                event_state,
            );
        }
        let ScriptValue::Function(target_id) = target else {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                format!(
                    "proxy target is not a constructor {}",
                    self.describe_origin()
                ),
            )));
        };
        self.construct_function(doc, target_id, args, fuel, call_depth, event_state)
    }

    pub(super) fn proxy_get(
        &mut self,
        doc: &mut Document,
        proxy_val: &ScriptValue,
        prop: &str,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let Some((target, handler)) = self.proxy_target_handler(proxy_val) else {
            return Ok(ScriptValue::Undefined);
        };
        let trap = self.read_script_property(
            doc,
            &handler,
            &ReceiverKey::Named("get"),
            fuel,
            call_depth,
            event_state.as_deref_mut(),
        )?;
        if let ScriptValue::Function(fn_id) = trap {
            let prop_val = ScriptValue::String(prop.to_string());
            return self.call_fn_with_this(
                doc,
                fn_id,
                vec![target, prop_val, proxy_val.clone()],
                Some(handler),
                fuel,
                call_depth,
                event_state,
            );
        }
        self.read_script_property(
            doc,
            &target,
            &ReceiverKey::Named(prop),
            fuel,
            call_depth,
            event_state,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn proxy_set(
        &mut self,
        doc: &mut Document,
        proxy_val: &ScriptValue,
        prop: &str,
        value: ScriptValue,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(), EvalAbort> {
        let Some((target, handler)) = self.proxy_target_handler(proxy_val) else {
            return Ok(());
        };
        let trap = self.read_script_property(
            doc,
            &handler,
            &ReceiverKey::Named("set"),
            fuel,
            call_depth,
            event_state.as_deref_mut(),
        )?;
        if let ScriptValue::Function(fn_id) = trap {
            let prop_val = ScriptValue::String(prop.to_string());
            self.call_fn_with_this(
                doc,
                fn_id,
                vec![target, prop_val, value, proxy_val.clone()],
                Some(handler),
                fuel,
                call_depth,
                event_state,
            )?;
            return Ok(());
        }
        if let ScriptValue::ObjectRef(id) = target {
            self.set_plain_property(id, prop, value)?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_property_descriptor(
        &mut self,
        doc: &mut Document,
        target: &mut ScriptValue,
        key: &str,
        descriptor: &ScriptValue,
    ) -> Result<(), EvalAbort> {
        if let ScriptValue::ObjectRef(id) = *target {
            // `enumerable` defaults to false for a new property and is kept for an old one.
            let flag = self
                .object_properties(descriptor)
                .and_then(|pairs| pairs.iter().find(|(k, _)| k == "enumerable"))
                .map(|(_, v)| v.is_truthy());
            let existed = self
                .plain_objects
                .get(id)
                .is_some_and(|pairs| pairs.iter().any(|(k, _)| k == key));
            match flag {
                Some(true) => self.forget_non_enumerable(id, key),
                Some(false) => self.mark_non_enumerable(id, key),
                None if !existed => self.mark_non_enumerable(id, key),
                None => {}
            }
        }
        let maybe_value = self
            .object_properties(descriptor)
            .and_then(|pairs| pairs.iter().find(|(name, _)| name == "value"))
            .map(|(_, value)| value.clone());
        let accessor_slot = |name: &str| {
            self.object_properties(descriptor)
                .and_then(|pairs| pairs.iter().find(|(k, _)| k == name))
                .and_then(|(_, v)| match v {
                    ScriptValue::Function(fid) => Some(*fid),
                    _ => None,
                })
        };
        let (getter, setter) = (accessor_slot("get"), accessor_slot("set"));
        // A `get` or `set` field makes an accessor descriptor even when it is `undefined`
        // (`{ get: undefined }` removes the getter); a field left out keeps the current one.
        let has_field = |name: &str| {
            self.object_properties(descriptor)
                .is_some_and(|pairs| pairs.iter().any(|(k, _)| k == name))
        };
        let (has_get, has_set) = (has_field("get"), has_field("set"));
        let value = if let Some(v) = maybe_value {
            Some(v)
        } else if !matches!(target, ScriptValue::Function(_)) && (has_get || has_set) {
            let (old_getter, old_setter) = self
                .own_property_entries(target)
                .and_then(|entries| entries.into_iter().find(|(k, _)| k == key))
                .and_then(|(_, current)| accessors::accessor_parts(&current))
                .unwrap_or((None, None));
            let getter = if has_get { getter } else { old_getter };
            let setter = if has_set { setter } else { old_setter };
            self.note_accessor_defined();
            Some(accessors::make_accessor(getter, setter))
        } else if matches!(target, ScriptValue::Function(_)) {
            let maybe_getter = self
                .object_properties(descriptor)
                .and_then(|pairs| pairs.iter().find(|(name, _)| name == "get"))
                .and_then(|(_, v)| match v {
                    ScriptValue::Function(fid) => Some(*fid),
                    _ => None,
                });
            let maybe_setter = self
                .object_properties(descriptor)
                .and_then(|pairs| pairs.iter().find(|(name, _)| name == "set"))
                .and_then(|(_, v)| match v {
                    ScriptValue::Function(fid) => Some(*fid),
                    _ => None,
                });
            if let (ScriptValue::Function(id), Some(setter)) = (&*target, maybe_setter) {
                self.alloc_heap(key.len().saturating_add(32))?;
                self.function_setters
                    .entry(*id)
                    .or_default()
                    .insert(key.to_owned(), setter);
                if let Some(data) = self.function_properties.get_mut(id) {
                    data.retain(|(name, _)| name != key);
                }
            }
            if let (ScriptValue::Function(id), Some(getter)) = (&*target, maybe_getter) {
                let flags = |name: &str| {
                    self.object_properties(descriptor)
                        .is_some_and(|pairs| pairs.iter().any(|(k, v)| k == name && v.is_truthy()))
                };
                let attrs = (getter, flags("enumerable"), flags("configurable"));
                self.alloc_heap(key.len().saturating_add(48))?;
                self.function_getters
                    .entry(*id)
                    .or_default()
                    .insert(key.to_owned(), attrs);
                if let Some(data) = self.function_properties.get_mut(id) {
                    data.retain(|(name, _)| name != key);
                }
            }
            None
        } else {
            None
        };
        let Some(value) = value else {
            return Ok(());
        };
        match target {
            ScriptValue::Function(id) => {
                if let Some(props) = self.function_getters.get_mut(id) {
                    props.remove(key);
                }
                self.set_function_property(*id, key, value)?;
            }
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("fn_prototype") => {
                set_host_object_property(self, doc, pairs, key, value)?;
            }
            ScriptValue::ObjectRef(id) => self.set_plain_property(*id, key, value)?,
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("instance") => {
                set_host_object_property(self, doc, pairs, key, value)?;
            }
            ScriptValue::Object(pairs)
                if host_object_tag(pairs) == Some("document")
                    && !crate::dom_api::is_inert_document(pairs) =>
            {
                self.set_document_own_property(doc, key, value)?;
            }
            ScriptValue::Object(pairs) => {
                if let Some((_, slot)) = pairs.iter_mut().find(|(name, _)| name == key) {
                    *slot = value;
                } else {
                    self.alloc_heap(key.len().saturating_add(estimate_value_bytes(&value)))?;
                    pairs.push((key.to_owned(), value));
                }
            }
            ScriptValue::Element(node) => self.define_node_property(doc, *node, key, value)?,
            _ => {}
        }
        Ok(())
    }

    pub(super) fn extract_object_spread_pairs(
        &self,
        val: &ScriptValue,
    ) -> Vec<(String, ScriptValue)> {
        match val {
            ScriptValue::ObjectRef(id) => self
                .plain_objects
                .get(*id)
                .into_iter()
                .flatten()
                .filter(|(key, _)| !crate::object::is_hidden_key(key))
                .filter(|(key, _)| !self.is_non_enumerable(*id, key))
                .cloned()
                .collect(),
            ScriptValue::Object(pairs) => {
                if host_object_tag(pairs) == Some("instance") {
                    host_usize_field(pairs, "__lumen_instance_id")
                        .and_then(|id| self.instance_fields(id))
                        .map(<[(String, ScriptValue)]>::to_vec)
                        .unwrap_or_default()
                } else {
                    pairs
                        .iter()
                        .filter(|(k, _)| !crate::object::is_hidden_key(k))
                        .cloned()
                        .collect()
                }
            }
            ScriptValue::Array(items) => items
                .items()
                .iter()
                .enumerate()
                .filter(|(_, value)| !value.is_array_hole())
                .map(|(i, v)| (i.to_string(), v.clone()))
                .collect(),
            _ => Vec::new(),
        }
    }
}
