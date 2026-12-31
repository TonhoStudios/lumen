//! `Object.*` static methods.

use super::*;

/// `Object.keys` and the methods built on the same list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Listing {
    Keys,
    Values,
    Entries,
}

const fn is_primitive(value: &ScriptValue) -> bool {
    matches!(
        value,
        ScriptValue::Undefined
            | ScriptValue::Null
            | ScriptValue::Bool(_)
            | ScriptValue::Number(_)
            | ScriptValue::String(_)
    )
}

impl ScriptContext {
    fn object_type_error(&self, message: &str) -> EvalAbort {
        self.method_type_error(message.to_owned())
    }

    /// The own enumerable properties of any value, with getters run.
    #[allow(clippy::too_many_arguments)]
    fn listed_properties(
        &mut self,
        doc: &mut Document,
        value: &ScriptValue,
        what: Listing,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<Vec<ScriptValue>, EvalAbort> {
        if what == Listing::Keys {
            let keys = if self.proxy_id(value).is_some() {
                self.proxy_own_keys(doc, value, fuel, depth, event)?
            } else {
                self.own_enumerable_keys(value)
            };
            return Ok(keys
                .into_iter()
                .map(|s| ScriptValue::String(s.into()))
                .collect());
        }
        let pairs: Vec<(String, ScriptValue)> = match value {
            ScriptValue::Array(_) | ScriptValue::String(_) => self
                .own_enumerable_keys(value)
                .into_iter()
                .filter_map(|key| self.own_value(value, &key).map(|held| (key, held)))
                .collect(),
            _ => self
                .copied_properties(doc, value, &[], fuel, depth, event)?
                .into_iter()
                .filter(|(key, _)| !key.starts_with("@@"))
                .collect(),
        };
        Ok(pairs
            .into_iter()
            .map(|(key, held)| match what {
                Listing::Values => held,
                _ => ScriptValue::Array(JsArray::from(vec![ScriptValue::String(key.into()), held])),
            })
            .collect())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn object_static_method(
        &mut self,
        doc: &mut Document,
        method: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        let first = args.first().cloned().unwrap_or(ScriptValue::Undefined);
        let key = match args.get(1) {
            Some(key)
                if matches!(
                    method,
                    "defineProperty" | "getOwnPropertyDescriptor" | "hasOwn"
                ) =>
            {
                let key = key.clone();
                self.property_key(doc, key, fuel, call_depth, event_state.as_deref_mut())?
                    .to_js_string()
            }
            Some(key) => key.to_js_string(),
            None => String::new(),
        };
        let value = match method {
            "keys" | "values" | "entries" => {
                if matches!(first, ScriptValue::Undefined | ScriptValue::Null) {
                    return Err(
                        self.object_type_error("cannot convert undefined or null to object")
                    );
                }
                let what = match method {
                    "keys" => Listing::Keys,
                    "values" => Listing::Values,
                    _ => Listing::Entries,
                };
                let items =
                    self.listed_properties(doc, &first, what, fuel, call_depth, event_state)?;
                self.charge_array_bytes(&items)?;
                ScriptValue::Array(JsArray::from(items))
            }
            "getOwnPropertyNames" | "getOwnPropertySymbols" => {
                let symbols = method == "getOwnPropertySymbols";
                let names: Vec<ScriptValue> = self
                    .all_own_names(doc, &first, fuel, call_depth, event_state)?
                    .into_iter()
                    .filter(|name| name.starts_with("@@") == symbols)
                    .map(|s| ScriptValue::String(s.into()))
                    .collect();
                self.charge_array_bytes(&names)?;
                ScriptValue::Array(JsArray::from(names))
            }
            "fromEntries" => {
                let mut out: Vec<(String, ScriptValue)> = Vec::new();
                for entry in self.iterable_values(doc, &first, fuel, call_depth, event_state)? {
                    let (key, held) = match &entry {
                        ScriptValue::Array(pair) => {
                            let items = pair.items();
                            (
                                items.first().map(ScriptValue::to_js_string),
                                items.get(1).cloned(),
                            )
                        }
                        _ => continue,
                    };
                    let key = key.unwrap_or_default();
                    let held = held.unwrap_or(ScriptValue::Undefined);
                    if let Some((_, slot)) = out.iter_mut().find(|(name, _)| name == &key) {
                        *slot = held;
                    } else {
                        out.push((key, held));
                    }
                }
                self.alloc_plain_object(out)?
            }
            "assign" => {
                let mut target = first;
                if matches!(target, ScriptValue::Undefined | ScriptValue::Null) {
                    return Err(
                        self.object_type_error("cannot convert undefined or null to object")
                    );
                }
                for source in args.iter().skip(1) {
                    for (key, held) in self.copied_properties(
                        doc,
                        source,
                        &[],
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )? {
                        self.step_fuel(fuel)?;
                        let written = self.write_property(
                            doc,
                            &target,
                            &key,
                            held,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
                        if let property_ops::Written::Replaced(updated) = written {
                            target = updated;
                        }
                    }
                }
                target
            }
            "create" => {
                let created = self.create_with_prototype(&first)?;
                match args.get(1) {
                    Some(properties @ ScriptValue::ObjectRef(_)) => {
                        self.define_all(doc, created, properties, fuel, call_depth, event_state)?
                    }
                    _ => created,
                }
            }
            "defineProperty" => {
                if is_primitive(&first) {
                    return Err(
                        self.object_type_error("Object.defineProperty called on non-object")
                    );
                }
                let descriptor = args.get(2).cloned().unwrap_or(ScriptValue::Undefined);
                if is_primitive(&descriptor) {
                    return Err(self.object_type_error("property description must be an object"));
                }
                self.define_property(doc, first, &key, &descriptor, fuel, call_depth, event_state)?
            }
            "defineProperties" => match args.get(1) {
                Some(properties) => {
                    self.define_all(doc, first, properties, fuel, call_depth, event_state)?
                }
                None => first,
            },
            "setPrototypeOf" => {
                if let Some(proto) = args.get(1) {
                    self.set_object_prototype(&first, proto)?;
                }
                first
            }
            "preventExtensions" | "seal" | "freeze" => {
                let level = match method {
                    "preventExtensions" => 1,
                    "seal" => 2,
                    _ => 3,
                };
                self.restrict_object(&first, level)?;
                first
            }
            "isFrozen" => ScriptValue::Bool(self.is_restricted(&first, 3)),
            "isSealed" => ScriptValue::Bool(self.is_restricted(&first, 2)),
            "isExtensible" => {
                ScriptValue::Bool(!is_primitive(&first) && !self.is_restricted(&first, 1))
            }
            "getOwnPropertyDescriptor" => {
                self.describe_property(doc, &first, &key, fuel, call_depth, event_state)?
            }
            "getOwnPropertyDescriptors" => {
                let names =
                    self.all_own_names(doc, &first, fuel, call_depth, event_state.as_deref_mut())?;
                let mut out = Vec::with_capacity(names.len());
                for name in names {
                    self.step_fuel(fuel)?;
                    let descriptor = self.describe_property(
                        doc,
                        &first,
                        &name,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?;
                    if !matches!(descriptor, ScriptValue::Undefined) {
                        out.push((name, descriptor));
                    }
                }
                self.alloc_plain_object(out)?
            }
            "hasOwn" => ScriptValue::Bool(self.owns_property(
                doc,
                &first,
                &key,
                fuel,
                call_depth,
                event_state,
            )?),
            "is" => {
                let second = args.get(1).cloned().unwrap_or(ScriptValue::Undefined);
                ScriptValue::Bool(match (&first, &second) {
                    (ScriptValue::Number(x), ScriptValue::Number(y)) => {
                        (x.is_nan() && y.is_nan()) || x.to_bits() == y.to_bits()
                    }
                    _ => strict_eq(&first, &second),
                })
            }
            "getPrototypeOf" => match self.proxy_target_handler(&first) {
                Some((target, _)) => self.prototype_of(doc, &target),
                None => match &first {
                    ScriptValue::String(_) | ScriptValue::Number(_) | ScriptValue::Bool(_) => {
                        self.fn_prototype_value(self.boxed_class(&first))
                    }
                    _ => self.prototype_of(doc, &first),
                },
            },
            _ => ScriptValue::Undefined,
        };
        Ok((value, None))
    }

    /// Whether `object` has an own property `key` (`hasOwnProperty`, `Object.hasOwn`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn owns_property(
        &mut self,
        doc: &mut Document,
        object: &ScriptValue,
        key: &str,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<bool, EvalAbort> {
        if self.proxy_id(object).is_some() {
            let descriptor = self.describe_property(doc, object, key, fuel, depth, event)?;
            return Ok(!matches!(descriptor, ScriptValue::Undefined));
        }
        if crate::object::is_hidden_key(key) {
            return Ok(false);
        }
        if self.own_value(object, key).is_some() || self.has_native_own(object, key) {
            return Ok(true);
        }
        Ok(match object {
            ScriptValue::Function(id) => self
                .function_getters
                .get(id)
                .is_some_and(|getters| getters.contains_key(key)),
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("fn_prototype") => {
                host_usize_field(pairs, "__lumen_fn_id")
                    .is_some_and(|id| self.prototype_has_own(id, key))
            }
            ScriptValue::Object(pairs)
                if matches!(
                    host_object_tag(pairs),
                    Some("window" | "storage" | "dataset" | "document")
                ) =>
            {
                matches!(
                    get_host_object_property(self, doc, pairs, key)?,
                    Some(value) if !matches!(value, ScriptValue::Undefined)
                )
            }
            _ => false,
        })
    }

    /// `hasOwnProperty`, or `propertyIsEnumerable` when `method` says so, on any receiver.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn own_property_test(
        &mut self,
        doc: &mut Document,
        object: &ScriptValue,
        method: &str,
        args: &[ScriptValue],
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let key = match args.first() {
            Some(ScriptValue::String(key)) => key.clone(),
            Some(value) => {
                (self.to_text(doc, value.clone(), fuel, depth, event.as_deref_mut())?).into()
            }
            None => "undefined".into(),
        };
        if !self.owns_property(doc, object, &key, fuel, depth, event.as_deref_mut())? {
            return Ok(ScriptValue::Bool(false));
        }
        if method != "propertyIsEnumerable" {
            return Ok(ScriptValue::Bool(true));
        }
        if let ScriptValue::ObjectRef(id) = object {
            if self.own_value(object, &key).is_some() && !self.is_regexp(object) {
                return Ok(ScriptValue::Bool(!self.is_non_enumerable(*id, &key)));
            }
        }
        let descriptor = self.describe_property(doc, object, &key, fuel, depth, event)?;
        let enumerable = match &descriptor {
            ScriptValue::Undefined => self.is_enumerable_own(object, &key),
            _ => self
                .get_member_value(doc, &descriptor, "enumerable")?
                .is_truthy(),
        };
        Ok(ScriptValue::Bool(enumerable))
    }

    /// `Object.create(proto)`.
    pub(super) fn create_with_prototype(
        &mut self,
        proto: &ScriptValue,
    ) -> Result<ScriptValue, EvalAbort> {
        // Instances of functions name the function; other prototypes are linked below and
        // read through, not copied.
        let class = match proto {
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("fn_prototype") => {
                host_usize_field(pairs, "__lumen_fn_id")
            }
            ScriptValue::ObjectRef(object) if !self.is_data_prototype(proto) => self
                .fn_prototype_objects
                .iter()
                .find(|&(_, id)| id == object)
                .map(|(&function, _)| function),
            _ => None,
        };
        let properties = class
            .map(|id| {
                (
                    "__lumen_proto_fn_id".to_string(),
                    ScriptValue::Number(id as f64),
                )
            })
            .into_iter()
            .collect();
        let created = self.alloc_plain_object(properties)?;
        if let (ScriptValue::ObjectRef(id), None) = (&created, class) {
            if matches!(
                proto,
                ScriptValue::Null
                    | ScriptValue::Object(_)
                    | ScriptValue::ObjectRef(_)
                    | ScriptValue::Array(_)
                    | ScriptValue::Binary(_)
            ) {
                self.alloc_heap(16)?;
                self.object_prototypes.insert(*id, proto.clone());
            }
        }
        Ok(created)
    }

    /// `Object.defineProperties(target, properties)`.
    #[allow(clippy::too_many_arguments)]
    fn define_all(
        &mut self,
        doc: &mut Document,
        mut target: ScriptValue,
        properties: &ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        for (key, descriptor) in
            self.copied_properties(doc, properties, &[], fuel, depth, event.as_deref_mut())?
        {
            self.step_fuel(fuel)?;
            target = self.define_property(
                doc,
                target,
                &key,
                &descriptor,
                fuel,
                depth,
                event.as_deref_mut(),
            )?;
        }
        Ok(target)
    }

    /// `Object.defineProperty(target, key, descriptor)`, through the proxy trap. Returns the
    /// target, which is a new version of it when it is a host object held by value.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn define_property(
        &mut self,
        doc: &mut Document,
        mut target: ScriptValue,
        key: &str,
        descriptor: &ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        if let Some((inner, handler)) = self.proxy_target_handler(&target) {
            self.check_call_depth(depth)?;
            let trap_args = vec![
                inner.clone(),
                ScriptValue::String(key.to_owned().into()),
                descriptor.clone(),
            ];
            let trapped = self.proxy_trap(
                doc,
                &handler,
                "defineProperty",
                trap_args,
                fuel,
                depth,
                event.as_deref_mut(),
            )?;
            if trapped.is_none() {
                let next = depth.saturating_add(1);
                let updated =
                    self.define_property(doc, inner, key, descriptor, fuel, next, event)?;
                self.replace_proxy_target(&target, Some(updated));
            }
            return Ok(target);
        }
        if !self.accepts_definition(&target, key, descriptor) {
            return Err(self.object_type_error(&format!(
                "cannot define property '{}': the object does not accept it",
                truncate_chars(key, 64)
            )));
        }
        self.apply_property_descriptor(doc, &mut target, key, descriptor)?;
        Ok(target)
    }

    /// Whether the restrictions of a plain object allow this definition. Defining what is
    /// already there is always allowed.
    fn accepts_definition(
        &self,
        target: &ScriptValue,
        key: &str,
        descriptor: &ScriptValue,
    ) -> bool {
        if let ScriptValue::Array(array) = target {
            if key == "length" && (array.is_length_readonly() || array.restriction() >= 3) {
                let changes = self
                    .object_properties(descriptor)
                    .unwrap_or_default()
                    .iter()
                    .any(|(name, wanted)| match name.as_str() {
                        "writable" => wanted.is_truthy(),
                        "value" => {
                            let n = wanted.to_number();
                            !(n.is_finite() && n == array.len() as f64)
                        }
                        "get" | "set" => true,
                        _ => false,
                    });
                return !changes;
            }
            return true;
        }
        let ScriptValue::ObjectRef(id) = target else {
            return true;
        };
        let Some(limits) = self.restrictions.get(id) else {
            return true;
        };
        let Some(known) = self.own_value(target, key) else {
            return !limits.closed;
        };
        let changes = self
            .object_properties(descriptor)
            .unwrap_or_default()
            .iter()
            .any(|(name, wanted)| match name.as_str() {
                "value" => !strict_eq(wanted, &known),
                "get" | "set" => true,
                _ => false,
            });
        !changes
            || !(limits.frozen || limits.permanent.contains(key) && limits.read_only.contains(key))
    }
}
