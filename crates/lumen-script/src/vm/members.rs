//! Property reads: own properties, built-in members and indexes.

use super::*;

impl ScriptContext {
    pub(crate) fn get_member_value(
        &self,
        doc: &Document,
        obj: &ScriptValue,
        prop: &str,
    ) -> Result<ScriptValue, LumenError> {
        if prop == "__proto__"
            && matches!(
                obj,
                ScriptValue::Object(_)
                    | ScriptValue::ObjectRef(_)
                    | ScriptValue::Function(_)
                    | ScriptValue::Binary(_)
                    | ScriptValue::Array(_)
            )
        {
            return Ok(self.prototype_of(doc, obj));
        }
        // Canonical instances can skip dispatch through unrelated host types.
        // Keep the general route for patched host classes and unusual layouts.
        if let ScriptValue::Object(pairs) = obj {
            if let Some(id) = bytecode_run::instance_id(pairs) {
                if !self.tag_classes.contains_key("instance") {
                    return self.instance_member(doc, id, prop);
                }
            }
        }
        let value = self.own_or_builtin_member(doc, obj, prop)?;
        if matches!(value, ScriptValue::Undefined) && matches!(obj, ScriptValue::Function(_)) {
            // Functions inherit from `Function.prototype`, then from `Object.prototype`
            // (`Object.hasOwnProperty.call(o, k)`), including what scripts installed there.
            return Ok(self.inherited_function_member(prop));
        }
        Ok(value)
    }

    /// `array.name = value` for a name that is not an index (`array["7"]` is an element).
    pub(crate) fn set_array_named_property(
        &mut self,
        array: &JsArray,
        key: &str,
        value: ScriptValue,
    ) -> Result<(), LumenError> {
        if let Ok(index) = key.parse::<u32>() {
            if index.to_string() == key {
                let index = index as usize;
                let len = array.len();
                if index >= len {
                    self.charge_large_string(&value)?;
                    self.alloc_heap(
                        (index - len)
                            .saturating_mul(std::mem::size_of::<ScriptValue>())
                            .saturating_add(estimate_value_bytes(&value)),
                    )?;
                    let mut items = array.items();
                    items.resize(index, ScriptValue::ArrayHole);
                    items.push(value);
                } else {
                    array.items()[index] = value;
                }
                return Ok(());
            }
        }
        self.charge_large_string(&value)?;
        let bytes = key
            .len()
            .saturating_add(estimate_value_bytes(&value))
            .saturating_add(24);
        if array.set_named_property(key, value) {
            self.alloc_heap(bytes)?;
        }
        Ok(())
    }

    pub(super) fn own_or_builtin_member(
        &self,
        doc: &Document,
        obj: &ScriptValue,
        prop: &str,
    ) -> Result<ScriptValue, LumenError> {
        if let ScriptValue::Function(id) = obj {
            if let Some(value) = self.function_property(*id, prop) {
                return Ok(value.clone());
            }
            // Inherited static data members (getters need a call: see `read_script_property`).
            if !matches!(prop, "prototype" | "name" | "length") {
                if let Some(proto) = self.function_proto_objects.get(id) {
                    let inherited = self.get_member_value(doc, proto, prop)?;
                    if !matches!(inherited, ScriptValue::Undefined) {
                        return Ok(inherited);
                    }
                }
                if let Some(parent) = self.function_parent(*id) {
                    if let Some(StaticMember::Value(value)) = self.static_member(parent, prop) {
                        return Ok(value);
                    }
                }
            }
        }
        match obj {
            ScriptValue::Element(node_id) => {
                let value = get_element_property(self, doc, *node_id, prop)?;
                if matches!(value, ScriptValue::Undefined) {
                    let resolved = self
                        .node_script_property(doc, *node_id, prop)
                        .or_else(|| {
                            let class = self.node_class(doc, *node_id);
                            self.interface_native_method(class, prop)
                        })
                        .or_else(|| self.media_property(doc, *node_id, prop))
                        .or_else(|| self.unset_handler(doc, *node_id, prop))
                        .unwrap_or(ScriptValue::Undefined);
                    if matches!(resolved, ScriptValue::Undefined) {
                        self.note_unsupported_element_member(doc, *node_id, prop);
                    }
                    Ok(resolved)
                } else {
                    Ok(value)
                }
            }
            ScriptValue::Array(items)
                if prop != "length" && items.named_property(prop).is_some() =>
            {
                Ok(items.named_property(prop).unwrap_or(ScriptValue::Undefined))
            }
            ScriptValue::Array(items)
                if items.kind() != ArrayKind::Array && self.list_member(items, prop).is_some() =>
            {
                Ok(self
                    .list_member(items, prop)
                    .unwrap_or(ScriptValue::Undefined))
            }
            ScriptValue::Array(items)
                if matches!(
                    items.kind(),
                    ArrayKind::HtmlCollection | ArrayKind::NamedNodeMap
                ) && prop != "length"
                    && self.named_list_item(doc, items, prop).is_some() =>
            {
                Ok(self
                    .named_list_item(doc, items, prop)
                    .unwrap_or(ScriptValue::Undefined))
            }
            ScriptValue::Array(items) => match prop {
                "length" => Ok(ScriptValue::Number(items.len() as f64)),
                "@@iterator" => Ok(self
                    .native_array_method("values")
                    .unwrap_or(ScriptValue::Undefined)),
                "constructor" => Ok(ScriptValue::Function(self.array_class(items))),
                _ if prop.as_bytes().first().is_some_and(u8::is_ascii_digit) => Ok(prop
                    .parse::<usize>()
                    .map_or(ScriptValue::Undefined, |index| {
                        self.array_index_value(items, index)
                    })),
                _ => Ok((items.kind() == ArrayKind::Array)
                    .then(|| self.fn_prototype_raw_property(self.host_fns.array, prop))
                    .flatten()
                    .or_else(|| self.array_native_method(items, prop))
                    .unwrap_or(ScriptValue::Undefined)),
            },
            ScriptValue::Binary(value) => self.binary_member(doc, value, prop),
            ScriptValue::String(s) if crate::symbols::is_symbol(s) => Ok(match prop {
                "description" => crate::symbols::description(s)
                    .map_or(ScriptValue::Undefined, |s| ScriptValue::String(s.into())),
                "constructor" => ScriptValue::Function(self.host_fns.symbol),
                "toString" | "valueOf" => self
                    .this_methods
                    .get(prop)
                    .copied()
                    .map_or(ScriptValue::Undefined, ScriptValue::Function),
                _ => ScriptValue::Undefined,
            }),
            ScriptValue::String(s) => match prop {
                "length" => Ok(ScriptValue::Number(self.str_char_len_cached(s) as f64)),
                "@@iterator" => Ok(ScriptValue::Function(self.host_fns.make_iterator)),
                "constructor" => Ok(ScriptValue::Function(self.host_fns.string)),
                _ => Ok(self
                    .primitive_prototype_method(obj, prop)
                    .or_else(|| {
                        self.string_methods
                            .get(prop)
                            .copied()
                            .map(ScriptValue::Function)
                    })
                    .unwrap_or(ScriptValue::Undefined)),
            },
            ScriptValue::ObjectRef(id) => {
                if let Some((src_scope, src_name)) =
                    self.module_live_exports.get(id).and_then(|m| m.get(prop))
                {
                    return Ok(src_scope.get(src_name).unwrap_or(ScriptValue::Undefined));
                }
                if let Some((_, value)) = self
                    .plain_objects
                    .get(*id)
                    .and_then(|pairs| pairs.find_entry(prop))
                {
                    return Ok(value.clone());
                }
                if let Some(value) = self
                    .object_class(obj)
                    .and_then(|class| self.fn_prototype_raw_property(class, prop))
                {
                    return Ok(value);
                }
                if let Some((_, value)) = self.linked_prototype_property(doc, *id, prop)? {
                    return Ok(value);
                }
                if self.object_prototypes.get(id) == Some(&ScriptValue::Null) {
                    return Ok(ScriptValue::Undefined);
                }
                if let Some(value) = self
                    .object_class(obj)
                    .and_then(|class| self.native_class_member(class, prop))
                {
                    return Ok(value);
                }
                if let Some(value) = self.regexp_member(obj, prop) {
                    return Ok(value);
                }
                Ok(match prop {
                    "toString" => ScriptValue::Function(self.host_fns.obj_to_string),
                    "constructor" => ScriptValue::Function(self.host_fns.object),
                    _ => self.object_prototype_member(prop),
                })
            }
            ScriptValue::Object(pairs) if boxed::unboxed(pairs).is_some() => {
                let primitive = boxed::unboxed(pairs).unwrap_or(&ScriptValue::Undefined);
                if let Some(value) = self.own_value(obj, prop) {
                    return Ok(value);
                }
                let held = self.get_member_value(doc, primitive, prop)?;
                if matches!(held, ScriptValue::Undefined) {
                    return Ok(self.fn_prototype_property(self.boxed_class(primitive), prop));
                }
                Ok(held)
            }
            ScriptValue::Object(pairs) => {
                if let Some(value) = self.regexp_member(obj, prop) {
                    return Ok(value);
                }
                if host_object_tag(pairs) == Some("date") {
                    if let Some(id) = self.date_getters.get(prop) {
                        return Ok(ScriptValue::Function(*id));
                    }
                }
                if host_object_tag(pairs) == Some("performance") {
                    if let Some(&id) = self.this_methods.get(prop) {
                        return Ok(ScriptValue::Function(id));
                    }
                }
                if matches!(prop, "then" | "catch" | "finally")
                    && matches!(host_object_tag(pairs), Some("promise" | "arena_promise"))
                {
                    if let Some(&id) = self.this_methods.get(prop) {
                        return Ok(ScriptValue::Function(id));
                    }
                }
                if matches!(
                    prop,
                    "addListener"
                        | "removeListener"
                        | "addEventListener"
                        | "removeEventListener"
                        | "dispatchEvent"
                ) && host_object_tag(pairs) == Some("media_query_list")
                {
                    if let Some(&id) = self.this_methods.get(prop) {
                        return Ok(ScriptValue::Function(id));
                    }
                }
                if let Some(value) = self.patched_class_member(doc, pairs, prop) {
                    return Ok(value);
                }
                if let Some(host_val) = get_host_object_property(self, doc, pairs, prop)? {
                    return Ok(host_val);
                }
                if let Some((_, v)) = pairs.iter().find(|(k, _)| k == prop) {
                    return Ok(v.clone());
                }
                if let Some(value) = self.host_class_member(pairs, prop) {
                    return Ok(value);
                }
                if let Some(value) = self
                    .host_class(pairs)
                    .and_then(|class| self.host_class_method(class, prop))
                {
                    return Ok(value);
                }
                Ok(match prop {
                    "toString" => ScriptValue::Function(self.host_fns.obj_to_string),
                    "constructor" => ScriptValue::Function(self.host_fns.object),
                    _ => self.object_prototype_member(prop),
                })
            }
            ScriptValue::Function(fn_id) if *fn_id == self.host_fns.string => match prop {
                "prototype" => Ok(self.fn_prototype_value(*fn_id)),
                "length" => Ok(ScriptValue::Number(1.0)),
                "name" => Ok(ScriptValue::String("String".into())),
                "fromCharCode" => Ok(ScriptValue::Function(self.host_fns.string_from_char_code)),
                "fromCodePoint" => Ok(ScriptValue::Function(self.host_fns.string_from_code_point)),
                _ => Ok(ScriptValue::Undefined),
            },
            ScriptValue::Function(fn_id)
                if *fn_id == self.host_fns.promise && self.promise_statics.contains_key(prop) =>
            {
                Ok(ScriptValue::Function(self.promise_statics[prop]))
            }
            ScriptValue::Number(_) | ScriptValue::BigInt(_) | ScriptValue::Bool(_) => {
                Ok(match prop {
                    "toFixed" | "toPrecision" | "toExponential" | "toLocaleString"
                        if matches!(obj, ScriptValue::Number(_)) =>
                    {
                        self.this_methods
                            .get(prop)
                            .map_or(ScriptValue::Undefined, |&id| ScriptValue::Function(id))
                    }
                    "toString" | "valueOf" => self
                        .this_methods
                        .get(prop)
                        .map_or(ScriptValue::Undefined, |&id| ScriptValue::Function(id)),
                    "constructor" if matches!(obj, ScriptValue::Number(_)) => {
                        ScriptValue::Function(self.host_fns.number)
                    }
                    "constructor" if matches!(obj, ScriptValue::BigInt(_)) => {
                        self.lookup_var("BigInt").unwrap_or(ScriptValue::Undefined)
                    }
                    "constructor" if matches!(obj, ScriptValue::Bool(_)) => {
                        ScriptValue::Function(self.boolean_class)
                    }
                    _ => self
                        .primitive_prototype_method(obj, prop)
                        .unwrap_or(ScriptValue::Undefined),
                })
            }
            ScriptValue::Function(fn_id) if *fn_id == self.host_fns.object => match prop {
                "prototype" => Ok(make_fn_prototype_object(*fn_id)),
                "length" => Ok(ScriptValue::Number(1.0)),
                "name" => Ok(ScriptValue::String("Object".into())),
                _ => Ok(self
                    .object_methods
                    .get(prop)
                    .copied()
                    .map_or(ScriptValue::Undefined, ScriptValue::Function)),
            },
            ScriptValue::Function(fn_id) if *fn_id == self.host_fns.array => match prop {
                "prototype" => Ok(make_fn_prototype_object(*fn_id)),
                "length" => Ok(ScriptValue::Number(1.0)),
                "name" => Ok(ScriptValue::String("Array".into())),
                _ => Ok(self
                    .array_static_methods
                    .get(prop)
                    .copied()
                    .map_or(ScriptValue::Undefined, ScriptValue::Function)),
            },
            ScriptValue::Function(fn_id) if *fn_id == self.host_fns.number => match prop {
                "MAX_SAFE_INTEGER" => Ok(ScriptValue::Number(9_007_199_254_740_991.0)),
                "MIN_SAFE_INTEGER" => Ok(ScriptValue::Number(-9_007_199_254_740_991.0)),
                "MAX_VALUE" => Ok(ScriptValue::Number(f64::MAX)),
                "MIN_VALUE" => Ok(ScriptValue::Number(5e-324)),
                "EPSILON" => Ok(ScriptValue::Number(f64::EPSILON)),
                "POSITIVE_INFINITY" => Ok(ScriptValue::Number(f64::INFINITY)),
                "NEGATIVE_INFINITY" => Ok(ScriptValue::Number(f64::NEG_INFINITY)),
                "NaN" => Ok(ScriptValue::Number(f64::NAN)),
                "prototype" => Ok(make_fn_prototype_object(*fn_id)),
                "length" => Ok(ScriptValue::Number(1.0)),
                "name" => Ok(ScriptValue::String("Number".into())),
                _ => Ok(self
                    .number_methods
                    .get(prop)
                    .copied()
                    .map_or(ScriptValue::Undefined, ScriptValue::Function)),
            },
            ScriptValue::Function(fn_id)
                if *fn_id == self.host_fns.date && self.date_statics.contains_key(prop) =>
            {
                Ok(ScriptValue::Function(self.date_statics[prop]))
            }
            ScriptValue::Function(fn_id)
                if *fn_id == self.host_fns.symbol && self.symbol_statics.contains_key(prop) =>
            {
                Ok(ScriptValue::Function(self.symbol_statics[prop]))
            }
            ScriptValue::Function(fn_id) if *fn_id == self.host_fns.regexp => match prop {
                "$1" => Ok(ScriptValue::String(
                    self.last_regexp_match.captures[0].clone().into(),
                )),
                "$2" => Ok(ScriptValue::String(
                    self.last_regexp_match.captures[1].clone().into(),
                )),
                "$3" => Ok(ScriptValue::String(
                    self.last_regexp_match.captures[2].clone().into(),
                )),
                "$4" => Ok(ScriptValue::String(
                    self.last_regexp_match.captures[3].clone().into(),
                )),
                "$5" => Ok(ScriptValue::String(
                    self.last_regexp_match.captures[4].clone().into(),
                )),
                "$6" => Ok(ScriptValue::String(
                    self.last_regexp_match.captures[5].clone().into(),
                )),
                "$7" => Ok(ScriptValue::String(
                    self.last_regexp_match.captures[6].clone().into(),
                )),
                "$8" => Ok(ScriptValue::String(
                    self.last_regexp_match.captures[7].clone().into(),
                )),
                "$9" => Ok(ScriptValue::String(
                    self.last_regexp_match.captures[8].clone().into(),
                )),
                "input" | "$_" => Ok(ScriptValue::String(
                    self.last_regexp_match.input.clone().into(),
                )),
                "lastMatch" | "$&" => Ok(ScriptValue::String(
                    self.last_regexp_match.last_match.clone().into(),
                )),
                "lastParen" | "$+" => Ok(ScriptValue::String(
                    self.last_regexp_match.last_paren.clone().into(),
                )),
                "leftContext" | "$`" => Ok(ScriptValue::String(
                    self.last_regexp_match.left_context.clone().into(),
                )),
                "rightContext" | "$'" => Ok(ScriptValue::String(
                    self.last_regexp_match.right_context.clone().into(),
                )),
                "prototype" => Ok(self.fn_prototype_value(*fn_id)),
                "length" => Ok(ScriptValue::Number(self.function_length(*fn_id) as f64)),
                "name" => Ok(ScriptValue::String(self.function_name(*fn_id).into())),
                _ => Ok(self
                    .function_methods
                    .get(prop)
                    .copied()
                    .map(ScriptValue::Function)
                    .unwrap_or(ScriptValue::Undefined)),
            },
            ScriptValue::Function(fn_id) if *fn_id == self.host_fns.symbol => match prop {
                _ if crate::symbols::WELL_KNOWN.contains(&prop) => {
                    Ok(ScriptValue::String(format!("@@{prop}").into()))
                }
                "prototype" => Ok(make_fn_prototype_object(*fn_id)),
                "name" => Ok(ScriptValue::String("Symbol".into())),
                "length" => Ok(ScriptValue::Number(0.0)),
                _ => Ok(ScriptValue::Undefined),
            },
            ScriptValue::Function(fn_id) => match prop {
                "prototype" if self.has_prototype_property(*fn_id) => {
                    Ok(self.fn_prototype_value(*fn_id))
                }
                "length" => Ok(ScriptValue::Number(self.function_length(*fn_id) as f64)),
                "name" => Ok(ScriptValue::String(self.function_name(*fn_id).into())),
                _ => Ok(self
                    .binary_class_static(*fn_id, prop)
                    .or_else(|| {
                        self.function_methods
                            .get(prop)
                            .copied()
                            .map(ScriptValue::Function)
                    })
                    .unwrap_or(ScriptValue::Undefined)),
            },
            _ => Ok(ScriptValue::Undefined),
        }
    }

    /// `items[index]`: a missing item is looked up on the prototype of the list.
    fn array_index_value(&self, items: &JsArray, index: usize) -> ScriptValue {
        if let Some(value) = items.items().get(index) {
            if !value.is_array_hole() {
                return value.clone();
            }
        }
        let class = self.array_class(items);
        if class == self.host_fns.object {
            return ScriptValue::Undefined;
        }
        self.fn_prototype_raw_property(class, &index.to_string())
            .unwrap_or(ScriptValue::Undefined)
    }

    pub(super) fn get_index_value(
        &self,
        doc: &Document,
        obj: &ScriptValue,
        idx_val: &ScriptValue,
    ) -> Result<ScriptValue, LumenError> {
        match obj {
            ScriptValue::Array(_)
                if matches!(idx_val, ScriptValue::String(key)
                    if key.parse::<u32>().map_or(true, |index| index.to_string() != *key)) =>
            {
                self.get_member_value(doc, obj, &idx_val.key_text())
            }
            ScriptValue::Array(items) => {
                let n = idx_val.to_number();
                if n >= 0.0 && n.is_finite() {
                    Ok(self.array_index_value(items, n as usize))
                } else {
                    Ok(ScriptValue::Undefined)
                }
            }
            ScriptValue::Binary(value) => match idx_val {
                ScriptValue::Number(n) if *n >= 0.0 && n.fract() == 0.0 => {
                    Ok(value.get(*n as usize).unwrap_or(ScriptValue::Undefined))
                }
                _ => self.get_member_value(doc, obj, &idx_val.key_text()),
            },
            // `"text"["length"]`, `""[method]`: a key that is not an index names a property.
            ScriptValue::String(_) | ScriptValue::Number(_) | ScriptValue::Bool(_)
                if !matches!(idx_val, ScriptValue::Number(_))
                    && idx_val.key_text().parse::<u32>().is_err() =>
            {
                self.get_member_value(doc, obj, &idx_val.key_text())
            }
            ScriptValue::String(s) => {
                let n = idx_val.to_number();
                if n >= 0.0 && n.is_finite() {
                    Ok(self
                        .str_char_at_cached(s, n as usize)
                        .map_or(ScriptValue::Undefined, |c| {
                            ScriptValue::String(c.to_string().into())
                        }))
                } else {
                    Ok(ScriptValue::Undefined)
                }
            }
            ScriptValue::Object(_)
            | ScriptValue::ObjectRef(_)
            | ScriptValue::Element(_)
            | ScriptValue::Function(_) => self.get_member_value(doc, obj, &idx_val.key_text()),
            _ => Ok(ScriptValue::Undefined),
        }
    }

    pub(super) fn read_script_property(
        &mut self,
        doc: &mut Document,
        obj: &ScriptValue,
        key: &ReceiverKey<'_>,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        if let ScriptValue::Element(node) = obj {
            let measures = match key {
                ReceiverKey::Named(name) => crate::dom_api::is_geometry_property(name),
                ReceiverKey::Indexed(ScriptValue::String(name)) => {
                    crate::dom_api::is_geometry_property(name)
                }
                ReceiverKey::Indexed(_) => false,
            };
            if measures {
                self.settle_layout(doc, *node);
            }
            match key {
                ReceiverKey::Named(name) => {
                    self.prepare_handler_read(doc, *node, name, fuel, depth);
                }
                ReceiverKey::Indexed(ScriptValue::String(name)) => {
                    self.prepare_handler_read(doc, *node, name, fuel, depth);
                }
                ReceiverKey::Indexed(_) => {}
            }
        }
        if !self.proxies.is_empty()
            && matches!(obj, ScriptValue::ObjectRef(_))
            && !self.object_prototypes.is_empty()
        {
            let computed;
            let name = match key {
                ReceiverKey::Named(n) => *n,
                ReceiverKey::Indexed(v) => {
                    computed = v.to_js_string();
                    &computed
                }
            };
            if let Some((target, handler)) = self
                .inherited_proxy(obj, name)
                .and_then(|p| self.proxy_target_handler(&p))
            {
                let next = depth.saturating_add(1);
                self.check_call_depth(next)?;
                let mut event = event;
                if let Some(value) = self.proxy_trap(
                    doc,
                    &handler,
                    "get",
                    vec![
                        target.clone(),
                        ScriptValue::String(name.to_owned().into()),
                        obj.clone(),
                    ],
                    fuel,
                    next,
                    event.as_deref_mut(),
                )? {
                    return Ok(value);
                }
                return self.read_script_property(doc, &target, key, fuel, next, event);
            }
        }
        if self.proxy_id(obj).is_some() {
            {
                let computed;
                let name = match key {
                    ReceiverKey::Named(n) => *n,
                    ReceiverKey::Indexed(v) => {
                        computed = v.to_js_string();
                        &computed
                    }
                };
                return self.proxy_get(doc, obj, name, fuel, depth, event);
            }
        }
        if let ScriptValue::Function(id) = obj {
            if self.function_getters.contains_key(id) || self.function_parents.contains_key(id) {
                let computed;
                let name = match key {
                    ReceiverKey::Named(n) => *n,
                    ReceiverKey::Indexed(v) => {
                        computed = v.to_js_string();
                        &computed
                    }
                };
                if let Some(StaticMember::Getter(getter)) = self.static_member(*id, name) {
                    return self.call_user_fn_with_this(
                        doc,
                        getter,
                        Vec::new(),
                        Some(obj.clone()),
                        fuel,
                        depth,
                        event,
                    );
                }
            }
        }
        let value = match key {
            ReceiverKey::Named(name) => self.get_member_value(doc, obj, name)?,
            ReceiverKey::Indexed(index) => self.get_index_value(doc, obj, index)?,
        };
        if self.accessors_defined {
            return self.resolve_accessor_read(doc, obj, value, fuel, depth, event);
        }
        Ok(value)
    }
}
