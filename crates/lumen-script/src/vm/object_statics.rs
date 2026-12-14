//! `Object.*` static methods.

use super::*;

impl ScriptContext {
    pub(super) fn object_static_method(
        &mut self,
        doc: &mut Document,
        method: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        match method {
            "keys" | "getOwnPropertyNames" => {
                let keys: Vec<ScriptValue> = match args.first() {
                    Some(
                        object @ (ScriptValue::Object(_)
                        | ScriptValue::ObjectRef(_)
                        | ScriptValue::Function(_)
                        | ScriptValue::Element(_)),
                    ) => self
                        .own_property_entries(object)
                        .unwrap_or_default()
                        .into_iter()
                        // `constructor` of a prototype is not enumerable.
                        .filter(|(k, _)| method == "getOwnPropertyNames" || k != "constructor"
                            || !matches!(object, ScriptValue::Object(p) if host_object_tag(p) == Some("fn_prototype")))
                        .filter(|(k, _)| if method == "getOwnPropertyNames" {
                            !k.starts_with("@@")
                        } else {
                            self.is_enumerable_own(object, k)
                        })
                        .map(|(k, _)| ScriptValue::String(k))
                        .collect(),
                    Some(ScriptValue::Array(items)) => {
                        let mut keys: Vec<ScriptValue> = items
                            .items()
                            .iter()
                            .enumerate()
                            .filter(|(_, value)| !value.is_array_hole())
                            .map(|(i, _)| ScriptValue::String(i.to_string()))
                            .collect();
                        if method == "getOwnPropertyNames" {
                            keys.push(ScriptValue::String("length".to_string()));
                        }
                        keys.extend(items.named_keys().into_iter().map(ScriptValue::String));
                        keys
                    }
                    _ => Vec::new(),
                };
                self.charge_array_bytes(&keys)?;
                Ok((ScriptValue::Array(JsArray::from(keys)), None))
            }
            "values" => {
                let vals: Vec<ScriptValue> = match args.first() {
                    Some(object @ (ScriptValue::Object(_) | ScriptValue::ObjectRef(_))) => {
                        let object = object.clone();
                        let entries: Vec<ScriptValue> = self
                            .own_property_entries(&object)
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|(k, _)| self.is_enumerable_own(&object, k))
                            .map(|(_, v)| v)
                            .collect();
                        let mut out = Vec::with_capacity(entries.len());
                        for v in entries {
                            out.push(self.resolve_accessor_read(
                                doc,
                                &object,
                                v,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?);
                        }
                        out
                    }
                    Some(ScriptValue::Array(items)) => items
                        .items()
                        .iter()
                        .filter(|value| !value.is_array_hole())
                        .cloned()
                        .collect(),
                    _ => Vec::new(),
                };
                self.charge_array_bytes(&vals)?;
                Ok((ScriptValue::Array(JsArray::from(vals)), None))
            }
            "entries" => {
                let entries: Vec<ScriptValue> = match args.first() {
                    Some(object @ (ScriptValue::Object(_) | ScriptValue::ObjectRef(_))) => {
                        let object = object.clone();
                        let entries: Vec<(String, ScriptValue)> = self
                            .own_property_entries(&object)
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|(k, _)| self.is_enumerable_own(&object, k))
                            .collect();
                        let mut out = Vec::with_capacity(entries.len());
                        for (k, v) in entries {
                            let v = self.resolve_accessor_read(
                                doc,
                                &object,
                                v,
                                fuel,
                                call_depth,
                                event_state.as_deref_mut(),
                            )?;
                            out.push(ScriptValue::Array(JsArray::from(vec![
                                ScriptValue::String(k),
                                v,
                            ])));
                        }
                        out
                    }
                    Some(ScriptValue::Array(items)) => items
                        .items()
                        .iter()
                        .enumerate()
                        .filter(|(_, value)| !value.is_array_hole())
                        .map(|(i, v)| {
                            ScriptValue::Array(JsArray::from(vec![
                                ScriptValue::String(i.to_string()),
                                v.clone(),
                            ]))
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                self.charge_array_bytes(&entries)?;
                Ok((ScriptValue::Array(JsArray::from(entries)), None))
            }
            "fromEntries" => {
                let mut out: Vec<(String, ScriptValue)> = Vec::new();
                if let Some(first) = args.first() {
                    for entry in self.iterable_values(doc, first, fuel, call_depth, event_state)? {
                        if let ScriptValue::Array(pair) = entry {
                            let k = pair
                                .items()
                                .first()
                                .map(ScriptValue::to_js_string)
                                .unwrap_or_default();
                            let v = pair
                                .items()
                                .get(1)
                                .cloned()
                                .unwrap_or(ScriptValue::Undefined);
                            if let Some((_, slot)) = out.iter_mut().find(|(ek, _)| ek == &k) {
                                *slot = v;
                            } else {
                                out.push((k, v));
                            }
                        }
                    }
                }
                Ok((self.alloc_plain_object(out)?, None))
            }
            "assign" => {
                let target = args.first();
                if let Some(ScriptValue::Array(array)) = target {
                    for src in args.iter().skip(1) {
                        for (key, value) in self.extract_object_spread_pairs(src) {
                            self.set_array_named_property(array, &key, value)?;
                        }
                    }
                    return Ok((ScriptValue::Array(array.clone()), None));
                }
                if let Some(ScriptValue::ObjectRef(id)) = target {
                    for src in args.iter().skip(1) {
                        for (key, value) in self.extract_object_spread_pairs(src) {
                            self.set_plain_property(*id, &key, value)?;
                        }
                    }
                    return Ok((ScriptValue::ObjectRef(*id), None));
                }

                let mut out = match target {
                    Some(ScriptValue::Object(pairs)) => pairs.clone(),
                    _ => Vec::new(),
                };
                for src in args.iter().skip(1) {
                    for (key, value) in self.extract_object_spread_pairs(src) {
                        if let Some((_, slot)) = out.iter_mut().find(|(k, _)| k == &key) {
                            *slot = value;
                        } else {
                            out.push((key, value));
                        }
                    }
                }
                if matches!(target, Some(ScriptValue::Object(_))) {
                    self.alloc_heap(out.len().saturating_mul(24).saturating_add(16))?;
                    Ok((ScriptValue::Object(out), None))
                } else {
                    Ok((self.alloc_plain_object(out)?, None))
                }
            }
            "create" => {
                let out = match args.first() {
                    Some(ScriptValue::Object(pairs))
                        if host_object_tag(pairs) == Some("fn_prototype") =>
                    {
                        let mut props = host_usize_field(pairs, "__lumen_fn_id")
                            .and_then(|id| self.fn_prototypes.get(&id))
                            .cloned()
                            .unwrap_or_default();
                        if let Some(parent_id) = host_usize_field(pairs, "__lumen_fn_id") {
                            props.push((
                                "__lumen_proto_fn_id".to_string(),
                                ScriptValue::Number(parent_id as f64),
                            ));
                        }
                        props
                    }
                    // A function's live prototype object: the new object is its instance.
                    Some(proto @ ScriptValue::ObjectRef(obj_id))
                        if !self.is_data_prototype(proto) =>
                    {
                        let mut props = self.extract_object_spread_pairs(proto);
                        if let Some(parent_id) = self
                            .fn_prototype_objects
                            .iter()
                            .find(|&(_, &oid)| oid == *obj_id)
                            .map(|(&fid, _)| fid)
                        {
                            props.push((
                                "__lumen_proto_fn_id".to_string(),
                                ScriptValue::Number(parent_id as f64),
                            ));
                        }
                        props
                    }
                    // Data prototypes are linked below and read through, not copied.
                    _ => Vec::new(),
                };
                let created = self.alloc_plain_object(out)?;
                if let (ScriptValue::ObjectRef(id), Some(proto)) = (&created, args.first()) {
                    if self.is_data_prototype(proto) {
                        self.alloc_heap(16)?;
                        self.object_prototypes.insert(*id, proto.clone());
                    }
                }
                Ok((created, None))
            }
            "defineProperty" => {
                let mut target = args
                    .first()
                    .cloned()
                    .unwrap_or(ScriptValue::Object(Vec::new()));
                if let (Some(key), Some(descriptor)) = (args.get(1), args.get(2)) {
                    let key = key.to_js_string();
                    self.apply_property_descriptor(doc, &mut target, &key, descriptor)?;
                }
                Ok((target, None))
            }
            "defineProperties" => {
                let mut target = args
                    .first()
                    .cloned()
                    .unwrap_or(ScriptValue::Object(Vec::new()));
                if let Some(props_obj) = args.get(1) {
                    let prop_list: Vec<(String, ScriptValue)> = self
                        .object_properties(props_obj)
                        .unwrap_or_default()
                        .iter()
                        .filter(|(k, _)| !k.starts_with("__lumen_"))
                        .cloned()
                        .collect();
                    for (key, descriptor) in prop_list {
                        self.apply_property_descriptor(doc, &mut target, &key, &descriptor)?;
                    }
                }
                Ok((target, None))
            }
            "setPrototypeOf" => {
                if let (Some(target), Some(proto)) = (args.first(), args.get(1)) {
                    self.set_object_prototype(target, proto)?;
                }
                Ok((
                    args.first().cloned().unwrap_or(ScriptValue::Undefined),
                    None,
                ))
            }
            "freeze" | "seal" | "preventExtensions" => Ok((
                args.first().cloned().unwrap_or(ScriptValue::Undefined),
                None,
            )),
            "getOwnPropertyDescriptor" => {
                if let (Some(object), Some(key)) = (args.first(), args.get(1)) {
                    let key = key.to_js_string();
                    if let ScriptValue::Function(id) = object {
                        if let Some(&(getter, enumerable, configurable)) = self
                            .function_getters
                            .get(id)
                            .and_then(|props| props.get(&key))
                        {
                            let descriptor = self.alloc_plain_object(vec![
                                ("get".into(), ScriptValue::Function(getter)),
                                ("set".into(), ScriptValue::Undefined),
                                ("enumerable".into(), ScriptValue::Bool(enumerable)),
                                ("configurable".into(), ScriptValue::Bool(configurable)),
                            ])?;
                            return Ok((descriptor, None));
                        }
                    }
                    if let Some(descriptor) = self.own_property_descriptor(object, &key)? {
                        return Ok((descriptor, None));
                    }
                }
                Ok((ScriptValue::Undefined, None))
            }
            "getOwnPropertyDescriptors" => {
                let object = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                let keys: Vec<String> = self
                    .own_property_entries(&object)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(k, _)| k)
                    .collect();
                let mut out = Vec::with_capacity(keys.len());
                for key in keys {
                    self.step_fuel(fuel)?;
                    if let Some(descriptor) = self.own_property_descriptor(&object, &key)? {
                        out.push((key, descriptor));
                    }
                }
                Ok((self.alloc_plain_object(out)?, None))
            }
            "hasOwn" => {
                let found = match (args.first(), args.get(1)) {
                    (Some(object), Some(key)) => {
                        let key = key.to_js_string();
                        self.own_property_entries(object)
                            .is_some_and(|pairs| pairs.iter().any(|(name, _)| name == &key))
                    }
                    _ => false,
                };
                Ok((ScriptValue::Bool(found), None))
            }
            "is" => {
                let a = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                let b = args.get(1).cloned().unwrap_or(ScriptValue::Undefined);
                let same = match (&a, &b) {
                    (ScriptValue::Number(x), ScriptValue::Number(y)) => {
                        if x.is_nan() && y.is_nan() {
                            true
                        } else {
                            x.to_bits() == y.to_bits()
                        }
                    }
                    _ => strict_eq(&a, &b),
                };
                Ok((ScriptValue::Bool(same), None))
            }
            "getPrototypeOf" => Ok((
                args.first()
                    .map_or(ScriptValue::Null, |value| self.prototype_of(doc, value)),
                None,
            )),
            "isExtensible" => {
                let is_ext = args.first().is_some_and(|v| {
                    !matches!(
                        v,
                        ScriptValue::Undefined
                            | ScriptValue::Null
                            | ScriptValue::Bool(_)
                            | ScriptValue::Number(_)
                            | ScriptValue::String(_)
                    )
                });
                Ok((ScriptValue::Bool(is_ext), None))
            }
            "isFrozen" | "isSealed" => {
                let is_prim = args.first().is_none_or(|v| {
                    matches!(
                        v,
                        ScriptValue::Undefined
                            | ScriptValue::Null
                            | ScriptValue::Bool(_)
                            | ScriptValue::Number(_)
                            | ScriptValue::String(_)
                    )
                });
                Ok((ScriptValue::Bool(is_prim), None))
            }
            "getOwnPropertySymbols" => Ok((ScriptValue::Array(JsArray::from(Vec::new())), None)),
            _ => Ok((ScriptValue::Undefined, None)),
        }
    }
}
