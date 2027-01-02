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
            ScriptValue::ObjectRef(id) => self
                .plain_objects
                .get(*id)
                .map(|properties| properties.as_slice()),
            _ => None,
        }
    }

    /// The stored property `key` of an object value: like searching
    /// [`object_properties`](Self::object_properties), without scanning large objects.
    pub(crate) fn stored_property<'a>(
        &'a self,
        value: &'a ScriptValue,
        key: &str,
    ) -> Option<&'a ScriptValue> {
        match value {
            ScriptValue::Object(pairs) => pairs
                .iter()
                .find(|(name, _)| crate::text_eq::same_key(name, key)),
            ScriptValue::ObjectRef(id) => self.plain_objects.get(*id)?.find_entry(key),
            _ => None,
        }
        .map(|(_, value)| value)
    }

    pub(crate) fn alloc_plain_object(
        &mut self,
        properties: ObjectProperties,
    ) -> Result<ScriptValue, LumenError> {
        for (_, value) in &properties {
            self.charge_large_string(value)?;
        }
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
        self.plain_objects.push(properties.into());
        Ok(ScriptValue::ObjectRef(id))
    }

    pub(super) fn set_plain_property(
        &mut self,
        id: usize,
        key: &str,
        value: ScriptValue,
    ) -> Result<(), LumenError> {
        self.charge_large_string(&value)?;
        self.alloc_heap(
            key.len()
                .saturating_add(estimate_value_bytes(&value))
                .saturating_add(24),
        )?;
        let mut replaced = None;
        if let Some(properties) = self.plain_objects.get_mut(id) {
            if let Some((_, current)) = properties.entry_mut(key) {
                replaced = Some(std::mem::replace(current, value));
            } else {
                properties.push_entry((key.to_owned(), value));
            }
        }
        if let Some(old) = replaced {
            self.release_heap(
                key.len()
                    .saturating_add(estimate_value_bytes(&old))
                    .saturating_add(24),
            );
            self.release_replaced_large_string(&old);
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
            ScriptValue::Binary(value) => {
                let bytes = value.to_bytes();
                self.alloc_heap(bytes.len().saturating_add(64))?;
                let length = value.element_kind().map_or(bytes.len(), |_| value.len());
                let buffer = Binary::buffer(bytes);
                buffer.release_to(&self.heap_released);
                Ok(ScriptValue::Binary(match value.kind() {
                    BinaryKind::Buffer => buffer,
                    kind => Binary::view(&buffer, kind, 0, length),
                }))
            }
            ScriptValue::ObjectRef(_) if self.is_regexp(value) => {
                let (source, flags) = self.regexp_parts(value).unwrap_or_default();
                Ok(self.new_regexp(&source, &flags)?)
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
            ScriptValue::ObjectRef(id) => {
                !self.is_non_enumerable(*id, key) && !(key == "lastIndex" && self.is_regexp(object))
            }
            ScriptValue::Object(pairs) if boxed::fields(pairs).is_some() => {
                if self.wrapper_intrinsic(pairs, key).is_some() {
                    return key != "length";
                }
                boxed::fields(pairs).is_some_and(|fields| self.is_enumerable_own(fields, key))
            }
            // Methods written in a `class` body are not enumerable, nor is `constructor`.
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("fn_prototype") => {
                let Some(id) = host_usize_field(pairs, "__lumen_fn_id") else {
                    return key != "constructor";
                };
                if let Some(flag) = self
                    .prototype_enumerability
                    .get(&id)
                    .and_then(|p| p.get(key))
                {
                    return *flag;
                }
                key != "constructor"
                    && !matches!(
                        self.functions.get(id),
                        Some(CallableFn::Class(def))
                            if def.methods.iter().any(|(name, _)| name == key)
                                || def.non_enumerable_proto.iter().any(|name| name == key)
                    )
            }
            ScriptValue::Array(items) => key != "length" && items.is_named_enumerable(key),
            ScriptValue::Function(id) => !self
                .function_getters
                .get(id)
                .and_then(|getters| getters.get(key))
                .is_some_and(|&(_, enumerable, _)| !enumerable),
            // Own properties of class / constructor instances: `Error` fields and anything
            // defined with `enumerable: false` are hidden from `Object.keys`, `for...in`, etc.
            ScriptValue::Object(pairs)
                if matches!(
                    host_object_tag(pairs),
                    Some("instance" | "iterator" | "map" | "set" | "weak_map" | "weak_set")
                ) =>
            {
                if matches!(key, "message" | "stack" | "cause") && self.is_error(object) {
                    return false;
                }
                !host_usize_field(pairs, "__lumen_instance_id")
                    .and_then(|id| self.instances.get(id))
                    .is_some_and(|instance| instance.non_enumerable.iter().any(|name| name == key))
            }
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
            let prop_val = ScriptValue::String(prop.to_string().into());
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
    ) -> Result<bool, EvalAbort> {
        let Some((target, handler)) = self.proxy_target_handler(proxy_val) else {
            return Ok(true);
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
            let prop_val = ScriptValue::String(prop.to_string().into());
            let trap_args = vec![target, prop_val, value, proxy_val.clone()];
            return self
                .call_fn_with_this(
                    doc,
                    fn_id,
                    trap_args,
                    Some(handler),
                    fuel,
                    call_depth,
                    event_state,
                )
                .map(|accepted| accepted.is_truthy());
        }
        Ok(
            match self.write_property(doc, &target, prop, value, fuel, call_depth, event_state)? {
                property_ops::Written::Done => true,
                property_ops::Written::Refused => false,
                property_ops::Written::Replaced(updated) => {
                    self.replace_proxy_target(proxy_val, Some(updated));
                    true
                }
            },
        )
    }

    fn define_prototype_enumerability(
        &mut self,
        target: &ScriptValue,
        id: usize,
        key: &str,
        flag: Option<bool>,
    ) -> Result<(), LumenError> {
        // Missing flags preserve existing descriptors but default to false for new keys.
        let Some(flag) = flag.or_else(|| (!self.prototype_has_own(id, key)).then_some(false))
        else {
            return Ok(());
        };
        if key.starts_with("@@") || self.is_enumerable_own(target, key) == flag {
            return Ok(());
        }
        if let Some(old) = self
            .prototype_enumerability
            .get_mut(&id)
            .and_then(|p| p.get_mut(key))
        {
            *old = flag;
        } else {
            self.alloc_heap(key.len().saturating_add(48))?;
            self.prototype_enumerability
                .entry(id)
                .or_default()
                .insert(key.to_owned(), flag);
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
        if let ScriptValue::Object(pairs) = target {
            if let Some(fields) = boxed::fields(pairs) {
                if self.wrapper_intrinsic(pairs, key).is_some() {
                    return Ok(());
                }
                return self.apply_property_descriptor(doc, &mut fields.clone(), key, descriptor);
            }
        }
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
            let given = |name: &str| {
                self.object_properties(descriptor)
                    .and_then(|pairs| pairs.iter().find(|(k, _)| k == name))
                    .map(|(_, v)| v.is_truthy())
            };
            // Accessors have no `writable`: whether a write works depends on the setter.
            let accessor = given("get").is_some() || given("set").is_some();
            let writable = accessor || given("writable").unwrap_or(existed);
            let configurable = given("configurable").unwrap_or(existed);
            let kept = existed && given("writable").is_none() && given("configurable").is_none();
            let unrestricted = writable && configurable && !self.restrictions.contains_key(&id);
            if !kept && !unrestricted {
                self.alloc_heap(key.len().saturating_add(32))?;
                let limits = self.restrictions.entry(id).or_default();
                for (allowed, names) in [
                    (writable, &mut limits.read_only),
                    (configurable, &mut limits.permanent),
                ] {
                    if allowed {
                        names.remove(key);
                    } else {
                        names.insert(key.to_owned());
                    }
                }
            }
        }
        if let ScriptValue::Array(array) = target {
            if key == "length" {
                let (maybe_val, make_readonly) = self
                    .object_properties(descriptor)
                    .map(|pairs| {
                        let val = pairs
                            .iter()
                            .find(|(name, _)| name == "value")
                            .map(|(_, v)| v.clone());
                        let readonly = pairs
                            .iter()
                            .find(|(name, _)| name == "writable")
                            .is_some_and(|(_, v)| !v.is_truthy());
                        (val, readonly)
                    })
                    .unwrap_or((None, false));
                if let Some(val) = maybe_val {
                    self.set_array_length(array, &val)?;
                }
                if make_readonly {
                    array.set_length_readonly();
                }
                return Ok(());
            }
        }
        let enumerable_flag = self
            .object_properties(descriptor)
            .and_then(|pairs| pairs.iter().find(|(name, _)| name == "enumerable"))
            .map(|(_, value)| value.is_truthy());
        if let ScriptValue::Object(pairs) = &*target {
            if host_object_tag(pairs) == Some("fn_prototype") {
                if let Some(id) = host_usize_field(pairs, "__lumen_fn_id") {
                    self.define_prototype_enumerability(target, id, key, enumerable_flag)?;
                }
            }
            if host_object_tag(pairs) == Some("instance") {
                if let Some(inst_id) = host_usize_field(pairs, "__lumen_instance_id") {
                    let needs_mark = self.instances.get(inst_id).is_some_and(|instance| {
                        let existed = instance.fields.iter().any(|(k, _)| k == key);
                        let already = instance.non_enumerable.iter().any(|name| name == key);
                        !already
                            && (enumerable_flag == Some(false)
                                || (enumerable_flag.is_none() && !existed))
                    });
                    if needs_mark {
                        self.alloc_heap(key.len().saturating_add(24))?;
                    }
                    if let Some(instance) = self.instances.get_mut(inst_id) {
                        let existed = instance.fields.iter().any(|(k, _)| k == key);
                        match enumerable_flag {
                            Some(true) => instance.non_enumerable.retain(|name| name != key),
                            Some(false) | None
                                if (enumerable_flag == Some(false) || !existed)
                                    && !instance.non_enumerable.iter().any(|name| name == key) =>
                            {
                                instance.non_enumerable.push(key.to_owned());
                            }
                            _ => {}
                        }
                    }
                }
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
        } else if self.own_value(target, key).is_none() && !self.is_global_of(target, key) {
            // A descriptor without a value still creates the property.
            Some(ScriptValue::Undefined)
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
            ScriptValue::Object(pairs)
                if matches!(
                    host_object_tag(pairs),
                    Some("instance" | "iterator" | "map" | "set" | "weak_map" | "weak_set")
                ) =>
            {
                set_host_object_property(self, doc, pairs, key, value)?;
            }
            ScriptValue::Object(pairs)
                if host_object_tag(pairs) == Some("document")
                    && !crate::dom_api::is_inert_document(pairs) =>
            {
                self.set_document_own_property(doc, key, value)?;
            }
            ScriptValue::Object(pairs) if self.single_object_class(pairs).is_some() => {
                if let Some(class) = self.single_object_class(pairs) {
                    self.set_fn_prototype_property(class, key.to_owned(), value)?;
                }
            }
            // Properties of `window` are the global variables.
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("window") => {
                if !crate::dom_api::is_protected_window_prop(key) {
                    self.set_global_var(key, value)?;
                }
            }
            ScriptValue::Object(pairs) => {
                if let Some((_, slot)) = pairs.iter_mut().find(|(name, _)| name == key) {
                    *slot = value;
                } else {
                    self.charge_large_string(&value)?;
                    self.alloc_heap(key.len().saturating_add(estimate_value_bytes(&value)))?;
                    pairs.push((key.to_owned(), value));
                }
            }
            ScriptValue::Element(node) => self.define_node_property(doc, *node, key, value)?,
            ScriptValue::Array(array) if key == "length" => {
                self.set_array_length(array, &value)?;
            }
            ScriptValue::Array(array) => {
                let enumerable = enumerable_flag.unwrap_or_else(|| {
                    array.named_property(key).is_some() && array.is_named_enumerable(key)
                });
                self.set_array_named_property(array, key, value)?;
                if property_ops::array_index(key).is_none() {
                    array.set_named_enumerable(key, enumerable);
                }
            }
            ScriptValue::Binary(view) => self.set_binary_member(view, key, value)?,
            _ => {}
        }
        Ok(())
    }

    /// Whether `target` is the window and `key` one of the global variables.
    fn is_global_of(&self, target: &ScriptValue, key: &str) -> bool {
        matches!(target, ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("window"))
            && self
                .scopes
                .first()
                .is_some_and(|globals| globals.get(key).is_some())
    }

    /// The own enumerable properties that `{...value}`, `{a, ...rest} = value` and
    /// `Object.assign` copy, without those named in `skip`. Getters run, as a copy holds
    /// what a read gives.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn copied_properties(
        &mut self,
        doc: &mut Document,
        value: &ScriptValue,
        skip: &[String],
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<Vec<(String, ScriptValue)>, EvalAbort> {
        if self.proxy_id(value).is_some() {
            let mut out = Vec::new();
            for key in self.proxy_own_keys(doc, value, fuel, depth, event.as_deref_mut())? {
                if skip.contains(&key) {
                    continue;
                }
                self.step_fuel(fuel)?;
                let read = self.proxy_get(doc, value, &key, fuel, depth, event.as_deref_mut())?;
                out.push((key, read));
            }
            return Ok(out);
        }
        let mut pairs = match value {
            ScriptValue::Function(_) => self
                .own_property_entries(value)
                .unwrap_or_default()
                .into_iter()
                .filter(|(key, _)| self.is_enumerable_own(value, key))
                .collect(),
            _ => self.extract_object_spread_pairs(value),
        };
        pairs.retain(|(key, _)| !skip.contains(key));
        if self.accessors_defined {
            for (_, slot) in &mut pairs {
                if accessors::accessor_parts(slot).is_some() {
                    self.step_fuel(fuel)?;
                    let held = std::mem::replace(slot, ScriptValue::Undefined);
                    *slot = self.resolve_accessor_read(
                        doc,
                        value,
                        held,
                        fuel,
                        depth,
                        event.as_deref_mut(),
                    )?;
                }
            }
        }
        Ok(pairs)
    }

    /// The own enumerable string keys of any value (`Object.keys`), in order.
    pub(super) fn own_enumerable_keys(&self, value: &ScriptValue) -> Vec<String> {
        match value {
            ScriptValue::Array(items) => {
                let mut keys: Vec<String> = items
                    .items()
                    .iter()
                    .enumerate()
                    .filter(|(_, value)| !value.is_array_hole())
                    .map(|(i, _)| i.to_string())
                    .collect();
                keys.extend(
                    items
                        .named_keys()
                        .into_iter()
                        .filter(|key| !key.starts_with("@@") && items.is_named_enumerable(key)),
                );
                keys
            }
            ScriptValue::Binary(value) => Self::binary_keys(value),
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("window") => self
                .native_own_names(value)
                .into_iter()
                .filter(|key| self.is_enumerable_global(key))
                .collect(),
            ScriptValue::Object(pairs) if boxed::holds_text(pairs) => {
                let mut keys = boxed::unboxed(pairs)
                    .map(|text| self.own_enumerable_keys(text))
                    .unwrap_or_default();
                if let Some(fields) = boxed::fields(pairs) {
                    keys.extend(self.own_enumerable_keys(fields));
                }
                keys
            }
            ScriptValue::String(s) => (0..s.chars().count()).map(|i| i.to_string()).collect(),
            ScriptValue::Object(_)
            | ScriptValue::ObjectRef(_)
            | ScriptValue::Function(_)
            | ScriptValue::Element(_) => {
                let mut keys = self
                    .instance_text(value)
                    .map(|text| self.own_enumerable_keys(&text))
                    .unwrap_or_default();
                let own = self.own_property_entries(value).unwrap_or_default();
                keys.extend(
                    own.into_iter()
                        .map(|(k, _)| k)
                        .filter(|k| self.is_enumerable_own(value, k)),
                );
                keys
            }
            _ => Vec::new(),
        }
    }

    pub(super) fn extract_object_spread_pairs(
        &self,
        val: &ScriptValue,
    ) -> Vec<(String, ScriptValue)> {
        match val {
            ScriptValue::ObjectRef(id) => self
                .own_property_entries(val)
                .unwrap_or_default()
                .into_iter()
                .filter(|(key, _)| !self.is_non_enumerable(*id, key))
                .collect(),
            ScriptValue::String(text) => text
                .chars()
                .enumerate()
                .map(|(i, c)| (i.to_string(), ScriptValue::String(c.to_string().into())))
                .collect(),
            ScriptValue::Object(pairs) if boxed::fields(pairs).is_some() => self
                .own_enumerable_keys(val)
                .into_iter()
                .filter_map(|key| self.own_value(val, &key).map(|v| (key, v)))
                .collect(),
            // The properties of a function's `prototype` live in `fn_prototypes`.
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("fn_prototype") => {
                let class = host_usize_field(pairs, "__lumen_fn_id")
                    .and_then(|id| self.functions.get(id))
                    .and_then(|function| match function {
                        CallableFn::Class(def) => Some(def),
                        _ => None,
                    });
                self.own_property_entries(val)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|(key, _)| {
                        if key.starts_with("@@") {
                            class.is_none_or(|def| {
                                !def.methods.iter().any(|(name, _)| name == key)
                                    && !def.non_enumerable_proto.iter().any(|name| name == key)
                            })
                        } else {
                            self.is_enumerable_own(val, key)
                        }
                    })
                    .collect()
            }
            ScriptValue::Object(pairs) => {
                if host_object_tag(pairs) == Some("instance") {
                    let mut out = self
                        .instance_text(val)
                        .map(|text| self.extract_object_spread_pairs(&text))
                        .unwrap_or_default();
                    out.extend(
                        host_usize_field(pairs, "__lumen_instance_id")
                            .and_then(|id| self.instance_fields(id))
                            .into_iter()
                            .flatten()
                            .filter(|(key, _)| self.is_enumerable_own(val, key))
                            .cloned(),
                    );
                    out
                } else {
                    pairs
                        .iter()
                        .filter(|(k, _)| !crate::object::is_hidden_key(k))
                        .cloned()
                        .collect()
                }
            }
            ScriptValue::Binary(value) => value
                .values()
                .into_iter()
                .enumerate()
                .map(|(index, element)| (index.to_string(), element))
                .collect(),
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
