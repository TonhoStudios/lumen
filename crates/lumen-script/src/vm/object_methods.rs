//! Methods called on elements, plain objects and host objects.

use super::*;

impl ScriptContext {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn element_receiver_method(
        &mut self,
        doc: &mut Document,
        node_id: NodeId,
        method: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        {
            if method == "dispatchEvent" {
                let res =
                    self.dispatch_script_event(doc, node_id, &args, fuel, call_depth, event_state)?;
                return Ok((res, None));
            }
            let receiver = ScriptValue::Element(node_id);
            let args =
                self.dom_method_text(doc, &receiver, method, args, fuel, call_depth, event_state)?;
            let res = call_element_method(self, doc, node_id, method, args)?;
            Ok((res, None))
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn object_ref_method(
        &mut self,
        doc: &mut Document,
        id: usize,
        receiver: ScriptValue,
        method: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        {
            let property = self
                .plain_objects
                .get(id)
                .and_then(|pairs| pairs.find_entry(method));
            if let Some((_, ScriptValue::Function(fn_id))) = property {
                let result = self.call_user_fn_with_this(
                    doc,
                    *fn_id,
                    args,
                    Some(receiver),
                    fuel,
                    call_depth,
                    event_state,
                )?;
                return Ok((result, None));
            }
            // A getter that returns the method (webpack's `__webpack_require__.d` exports).
            if let Some((_, stored)) = property {
                if accessors::accessor_parts(stored).is_some() {
                    let stored = stored.clone();
                    let value = self.resolve_accessor_read(
                        doc,
                        &receiver,
                        stored,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?;
                    if let ScriptValue::Function(fn_id) = value {
                        let result = self.call_user_fn_with_this(
                            doc,
                            fn_id,
                            args,
                            Some(receiver),
                            fuel,
                            call_depth,
                            event_state,
                        )?;
                        return Ok((result, None));
                    }
                    return Err(EvalAbort::Lumen(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_TYPE_ERROR",
                        format!(
                            "method '{method}' is not a function (its getter returned {}) {}",
                            value.type_of(),
                            self.describe_origin()
                        ),
                    )));
                }
            }
            if (method == "hasOwnProperty" || method == "propertyIsEnumerable")
                && property.is_none()
            {
                let found = self.own_property_test(
                    doc,
                    &ScriptValue::ObjectRef(id),
                    method,
                    &args,
                    fuel,
                    call_depth,
                    event_state,
                )?;
                return Ok((found, None));
            }
            // A data prototype (`Object.create(obj)`): an array prototype's methods act
            // on the array itself, which holds every element the object can see.
            if property.is_none() {
                if let Some((holder, ScriptValue::Function(fn_id))) =
                    self.linked_prototype_property(doc, id, method)?
                {
                    let this = if matches!(holder, ScriptValue::Array(_)) {
                        holder
                    } else {
                        receiver
                    };
                    let result = self.call_user_fn_with_this(
                        doc,
                        fn_id,
                        args,
                        Some(this),
                        fuel,
                        call_depth,
                        event_state,
                    )?;
                    return Ok((result, None));
                }
            }
            // A prototype given later (`o.__proto__ = P.prototype`, `setPrototypeOf`).
            if property.is_none() {
                if let Some(ScriptValue::Function(fn_id)) =
                    self.object_class(&receiver).and_then(|class| {
                        self.fn_prototype_raw_property(class, method)
                            .or_else(|| self.native_class_member(class, method))
                    })
                {
                    let result = self.call_user_fn_with_this(
                        doc,
                        fn_id,
                        args,
                        Some(receiver),
                        fuel,
                        call_depth,
                        event_state,
                    )?;
                    return Ok((result, None));
                }
            }
            if property.is_none() {
                let inherited = if method == "toString" {
                    ScriptValue::Function(self.host_fns.obj_to_string)
                } else {
                    self.object_prototype_member(method)
                };
                if let ScriptValue::Function(fn_id) = inherited {
                    let result = self.call_user_fn_with_this(
                        doc,
                        fn_id,
                        args,
                        Some(receiver),
                        fuel,
                        call_depth,
                        event_state,
                    )?;
                    return Ok((result, None));
                }
            }
            let own_type = property.map_or("missing", |(_, value)| value.type_of());
            let keys_preview = if property.is_none() {
                let keys: Vec<&str> = self
                    .plain_objects
                    .get(id)
                    .map(|props| {
                        props
                            .iter()
                            .filter(|(k, _)| !k.starts_with("__lumen_"))
                            .take(5)
                            .map(|(k, _)| k.as_str())
                            .collect()
                    })
                    .unwrap_or_default();
                format!("; own keys: [{}]", keys.join(", "))
            } else {
                String::new()
            };
            Err(self.method_type_error(format!(
                "method '{method}' not found on object (receiver plain object; host or prototype property missing; stored property {own_type}{keys_preview})"
            )))
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn host_object_method(
        &mut self,
        doc: &mut Document,
        pairs: crate::ObjectPairs,
        method: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        {
            // What a page stored on the class or the object replaces the native method. The
            // registry is looked up before this point: its wrappers call this method.
            let calling_native = std::mem::take(&mut self.calling_native);
            let replacement = (!calling_native
                && host_object_tag(&pairs) != Some("custom_elements"))
            .then(|| self.patched_class_member(doc, &pairs, method))
            .flatten();
            if let Some(ScriptValue::Function(fn_id)) = replacement {
                let res = self.call_user_fn_with_this(
                    doc,
                    fn_id,
                    args,
                    Some(ScriptValue::Object(pairs)),
                    fuel,
                    call_depth,
                    event_state,
                )?;
                return Ok((res, None));
            }
            if matches!(
                host_object_tag(&pairs),
                Some("generator" | "async_generator")
            ) {
                let generator = ScriptValue::Object(pairs.clone());
                if let Some(result) = self.generator_method(
                    doc,
                    &generator,
                    method,
                    args.clone(),
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                )? {
                    return Ok((result, None));
                }
            }
            if host_object_tag(&pairs) == Some("proxy") {
                let proxy_val = ScriptValue::Object(pairs);
                let prop_val = self.proxy_get(
                    doc,
                    &proxy_val,
                    method,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                )?;
                if let ScriptValue::Function(fn_id) = prop_val {
                    let result = self.call_fn_with_this(
                        doc,
                        fn_id,
                        args,
                        Some(proxy_val),
                        fuel,
                        call_depth,
                        event_state,
                    )?;
                    return Ok((result, None));
                }
                if let Some(callable_proxy_id) = self.proxy_id(&prop_val) {
                    let result = self.proxy_apply(
                        doc,
                        callable_proxy_id,
                        args,
                        Some(proxy_val),
                        fuel,
                        call_depth,
                        event_state,
                    )?;
                    return Ok((result, None));
                }
                return Err(self.method_type_error(format!(
                    "proxy method '{method}' is not a function {}",
                    self.describe_origin()
                )));
            }
            if host_object_tag(&pairs) == Some("arena_promise") {
                if let Some(pid) = arena_promise_id(&ScriptValue::Object(pairs.clone())) {
                    let fn_arg = |idx: usize| -> Option<usize> {
                        match args.get(idx) {
                            Some(ScriptValue::Function(id)) => Some(*id),
                            _ => None,
                        }
                    };
                    let receiver = ScriptValue::Object(pairs.clone());
                    match method {
                        "then" => {
                            let out = self.promise_reaction_with_species(
                                doc,
                                &receiver,
                                pid,
                                fn_arg(0),
                                fn_arg(1),
                                None,
                                fuel,
                                call_depth,
                                event_state,
                            )?;
                            return Ok((out, None));
                        }
                        "catch" => {
                            let out = self.promise_reaction_with_species(
                                doc,
                                &receiver,
                                pid,
                                None,
                                fn_arg(0),
                                None,
                                fuel,
                                call_depth,
                                event_state,
                            )?;
                            return Ok((out, None));
                        }
                        "finally" => {
                            let out = self.promise_reaction_with_species(
                                doc,
                                &receiver,
                                pid,
                                None,
                                None,
                                fn_arg(0),
                                fuel,
                                call_depth,
                                event_state,
                            )?;
                            return Ok((out, None));
                        }
                        _ => {}
                    }
                }
            }
            if host_object_tag(&pairs) == Some("promise") {
                if let Some(err_val) = pairs
                    .iter()
                    .find(|(k, _)| k == "__lumen_error")
                    .map(|(_, v)| v.clone())
                {
                    match method {
                        "catch" => {
                            if let Some(ScriptValue::Function(fn_id)) = args.first() {
                                return Ok((
                                    self.invoke_inline_promise_cb(
                                        doc,
                                        *fn_id,
                                        vec![err_val],
                                        fuel,
                                        call_depth,
                                        event_state,
                                    )?,
                                    None,
                                ));
                            }
                            return Ok((ScriptValue::Object(pairs), None));
                        }
                        "then" => {
                            if let Some(ScriptValue::Function(fn_id)) = args.get(1) {
                                return Ok((
                                    self.invoke_inline_promise_cb(
                                        doc,
                                        *fn_id,
                                        vec![err_val],
                                        fuel,
                                        call_depth,
                                        event_state,
                                    )?,
                                    None,
                                ));
                            }
                            return Ok((ScriptValue::Object(pairs), None));
                        }
                        "finally" => {
                            if let Some(ScriptValue::Function(fn_id)) = args.first() {
                                match self.call_user_fn(
                                    doc,
                                    *fn_id,
                                    Vec::new(),
                                    fuel,
                                    call_depth,
                                    event_state,
                                ) {
                                    Ok(_) => return Ok((ScriptValue::Object(pairs), None)),
                                    Err(EvalAbort::JsThrow(tv)) => {
                                        return Ok((make_rejected_promise(tv.to_js_string()), None))
                                    }
                                    Err(EvalAbort::Lumen(e)) => return Err(EvalAbort::Lumen(e)),
                                }
                            }
                            return Ok((ScriptValue::Object(pairs), None));
                        }
                        _ => return Ok((ScriptValue::Object(pairs), None)),
                    }
                }
                if let Some(resolved) = pairs
                    .iter()
                    .find(|(k, _)| k == "__lumen_value")
                    .map(|(_, v)| v.clone())
                {
                    match method {
                        "then" => {
                            if let Some(ScriptValue::Function(fn_id)) = args.first() {
                                return Ok((
                                    self.invoke_inline_promise_cb(
                                        doc,
                                        *fn_id,
                                        vec![resolved],
                                        fuel,
                                        call_depth,
                                        event_state,
                                    )?,
                                    None,
                                ));
                            }
                            return Ok((ScriptValue::Object(pairs), None));
                        }
                        "catch" => return Ok((ScriptValue::Object(pairs), None)),
                        "finally" => {
                            if let Some(ScriptValue::Function(fn_id)) = args.first() {
                                match self.call_user_fn(
                                    doc,
                                    *fn_id,
                                    Vec::new(),
                                    fuel,
                                    call_depth,
                                    event_state,
                                ) {
                                    Ok(_) => return Ok((ScriptValue::Object(pairs), None)),
                                    Err(EvalAbort::JsThrow(tv)) => {
                                        return Ok((make_rejected_promise(tv.to_js_string()), None))
                                    }
                                    Err(EvalAbort::Lumen(e)) => return Err(EvalAbort::Lumen(e)),
                                }
                            }
                            return Ok((ScriptValue::Object(pairs), None));
                        }
                        _ => {
                            return self.call_method(
                                doc,
                                resolved,
                                method,
                                args,
                                fuel,
                                call_depth,
                                event_state,
                            );
                        }
                    }
                }
            }
            if host_object_tag(&pairs) == Some("abort_controller") && method == "abort" {
                if let Some(sig_id) = host_usize_field(&pairs, "__lumen_signal_id") {
                    self.trigger_abort(
                        doc,
                        sig_id,
                        args.first().cloned(),
                        fuel,
                        call_depth,
                        event_state,
                    )?;
                }
                return Ok((ScriptValue::Undefined, None));
            }
            if host_object_tag(&pairs) == Some("map") && method == "forEach" {
                if let (Some(map_id), Some(ScriptValue::Function(fn_id))) =
                    (host_usize_field(&pairs, "__lumen_map_id"), args.first())
                {
                    // Live iteration, as the specification requires: entries added while
                    // forEach runs are visited, and deleted ones that were not visited yet
                    // are skipped.
                    let receiver_obj = ScriptValue::Object(pairs);
                    let mut next_serial = 0;
                    while let Some((serial, k, v)) = self.map_entry_from_serial(map_id, next_serial)
                    {
                        next_serial = serial.saturating_add(1);
                        self.step_fuel(fuel)?;
                        let _ = self.call_user_fn(
                            doc,
                            *fn_id,
                            vec![v, k, receiver_obj.clone()],
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
                    }
                }
                return Ok((ScriptValue::Undefined, None));
            }
            if host_object_tag(&pairs) == Some("set") && method == "forEach" {
                if let (Some(set_id), Some(ScriptValue::Function(fn_id))) =
                    (host_usize_field(&pairs, "__lumen_set_id"), args.first())
                {
                    // Live iteration, as the specification requires: values added while
                    // forEach runs are visited (Apollo Client adds fragment selections to a
                    // Set inside its forEach), and deleted ones not visited yet are skipped.
                    let receiver_obj = ScriptValue::Object(pairs);
                    let mut next_serial = 0;
                    while let Some((serial, v)) = self.set_value_from_serial(set_id, next_serial) {
                        next_serial = serial.saturating_add(1);
                        self.step_fuel(fuel)?;
                        let _ = self.call_user_fn(
                            doc,
                            *fn_id,
                            vec![v.clone(), v, receiver_obj.clone()],
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
                    }
                }
                return Ok((ScriptValue::Undefined, None));
            }
            if host_object_tag(&pairs) == Some("date") {
                let ms = ScriptValue::Object(pairs.clone()).to_number();
                return match method {
                    name if crate::date::GETTERS.contains(&name) => {
                        Ok((ScriptValue::Number(crate::date::read(ms, name)), None))
                    }
                    "toISOString" => match crate::date::iso_string(ms) {
                        Some(text) => Ok((ScriptValue::String(text.into()), None)),
                        None => Err(EvalAbort::Lumen(record(
                            ErrorTier::Low,
                            Subsystem::Script,
                            "SCRIPT_RANGE_ERROR",
                            format!("Invalid time value {}", self.describe_origin()),
                        ))),
                    },
                    "toJSON" => Ok((
                        crate::date::iso_string(ms)
                            .map_or(ScriptValue::Null, |s| ScriptValue::String(s.into())),
                        None,
                    )),
                    "toString" | "toUTCString" | "toGMTString" | "toDateString"
                    | "toTimeString" | "toLocaleString" | "toLocaleDateString"
                    | "toLocaleTimeString" => Ok((
                        ScriptValue::String(crate::date::format(ms, method).into()),
                        None,
                    )),
                    "getYear" => Ok((
                        ScriptValue::Number(crate::date::read(ms, "getFullYear") - 1900.0),
                        None,
                    )),
                    setter if setter.starts_with("set") => {
                        let field = setter.strip_prefix("setUTC").unwrap_or(&setter[3..]);
                        let values: Vec<f64> =
                            args.iter().take(4).map(ScriptValue::to_number).collect();
                        let updated = crate::date::apply_setter(ms, field, &values);
                        if let Some(cell) = date_epoch(&pairs) {
                            if let Some(slot) = cell.items().first_mut() {
                                *slot = ScriptValue::Number(updated);
                            }
                        }
                        Ok((ScriptValue::Number(updated), None))
                    }
                    _ => Ok((ScriptValue::Undefined, None)),
                };
            }
            if host_object_tag(&pairs) == Some("performance") {
                if matches!(
                    method,
                    "addEventListener" | "removeEventListener" | "dispatchEvent"
                ) {
                    let target = ScriptValue::Object(pairs);
                    let result =
                        self.object_event_method(doc, &target, method, &args, fuel, call_depth)?;
                    return Ok((result, None));
                }
                return match method {
                    "now" => {
                        let origin = pairs
                            .iter()
                            .find(|(k, _)| k == "timeOrigin")
                            .map_or(0.0, |(_, v)| v.to_number());
                        Ok((
                            ScriptValue::Number((current_epoch_ms() - origin).max(0.0)),
                            None,
                        ))
                    }
                    "toJSON" => Ok((ScriptValue::Object(Vec::new().into()), None)),
                    "getEntriesByType" => {
                        let kind = args
                            .first()
                            .map(ScriptValue::to_js_string)
                            .unwrap_or_default();
                        if kind == "navigation" {
                            let origin = pairs
                                .iter()
                                .find(|(k, _)| k == "timeOrigin")
                                .map_or(0.0, |(_, v)| v.to_number());
                            let now = (current_epoch_ms() - origin).max(0.0);
                            let nav = self.alloc_plain_object(vec![
                                (
                                    "name".to_string(),
                                    ScriptValue::String(self.location_href.clone().into()),
                                ),
                                (
                                    "entryType".to_string(),
                                    ScriptValue::String("navigation".into()),
                                ),
                                ("startTime".to_string(), ScriptValue::Number(0.0)),
                                ("duration".to_string(), ScriptValue::Number(now)),
                                (
                                    "initiatorType".to_string(),
                                    ScriptValue::String("navigation".into()),
                                ),
                                ("type".to_string(), ScriptValue::String("navigate".into())),
                                ("fetchStart".to_string(), ScriptValue::Number(0.0)),
                                ("domainLookupStart".to_string(), ScriptValue::Number(0.0)),
                                ("domainLookupEnd".to_string(), ScriptValue::Number(0.0)),
                                ("connectStart".to_string(), ScriptValue::Number(0.0)),
                                ("connectEnd".to_string(), ScriptValue::Number(0.0)),
                                ("requestStart".to_string(), ScriptValue::Number(0.0)),
                                ("responseStart".to_string(), ScriptValue::Number(0.0)),
                                ("responseEnd".to_string(), ScriptValue::Number(0.0)),
                                ("domInteractive".to_string(), ScriptValue::Number(now)),
                                (
                                    "domContentLoadedEventStart".to_string(),
                                    ScriptValue::Number(now),
                                ),
                                (
                                    "domContentLoadedEventEnd".to_string(),
                                    ScriptValue::Number(now),
                                ),
                                ("domComplete".to_string(), ScriptValue::Number(now)),
                                ("loadEventStart".to_string(), ScriptValue::Number(now)),
                                ("loadEventEnd".to_string(), ScriptValue::Number(now)),
                                ("transferSize".to_string(), ScriptValue::Number(0.0)),
                                ("encodedBodySize".to_string(), ScriptValue::Number(0.0)),
                                ("decodedBodySize".to_string(), ScriptValue::Number(0.0)),
                                ("redirectCount".to_string(), ScriptValue::Number(0.0)),
                                (
                                    "toJSON".to_string(),
                                    ScriptValue::Function(self.host_fns.perf_entry_to_json),
                                ),
                            ])?;
                            Ok((ScriptValue::Array(JsArray::from(vec![nav])), None))
                        } else {
                            Ok((ScriptValue::Array(JsArray::from(Vec::new())), None))
                        }
                    }
                    "getEntriesByName" | "getEntries" => {
                        Ok((ScriptValue::Array(JsArray::from(Vec::new())), None))
                    }
                    "mark" | "measure" => {
                        let origin = pairs
                            .iter()
                            .find(|(k, _)| k == "timeOrigin")
                            .map_or(0.0, |(_, v)| v.to_number());
                        let now = (current_epoch_ms() - origin).max(0.0);
                        let name = args
                            .first()
                            .map(ScriptValue::to_js_string)
                            .unwrap_or_default();
                        let entry = self.alloc_plain_object(vec![
                            ("name".to_string(), ScriptValue::String(name.into())),
                            ("entryType".to_string(), ScriptValue::String(method.into())),
                            ("startTime".to_string(), ScriptValue::Number(now)),
                            ("duration".to_string(), ScriptValue::Number(0.0)),
                            ("detail".to_string(), ScriptValue::Null),
                            (
                                "toJSON".to_string(),
                                ScriptValue::Function(self.host_fns.perf_entry_to_json),
                            ),
                        ])?;
                        Ok((entry, None))
                    }
                    "clearMarks" | "clearMeasures" => Ok((ScriptValue::Undefined, None)),
                    _ => Ok((ScriptValue::Undefined, None)),
                };
            }
            if host_object_tag(&pairs) == Some("text_encoder") && method == "encode" {
                let text = args
                    .first()
                    .map(ScriptValue::to_js_string)
                    .unwrap_or_default();
                return Ok((self.uint8_array(text.into_bytes())?, None));
            }
            if host_object_tag(&pairs) == Some("text_encoder") && method == "encodeInto" {
                return Ok((self.encode_into(&args)?, None));
            }
            if host_object_tag(&pairs) == Some("text_decoder") && method == "decode" {
                return Ok((self.decode_text(&pairs, &args)?, None));
            }
            if host_object_tag(&pairs) == Some("noop_observer") {
                return match method {
                    "takeRecords" => Ok((ScriptValue::Array(JsArray::from(Vec::new())), None)),
                    _ => Ok((ScriptValue::Undefined, None)),
                };
            }
            if host_object_tag(&pairs) == Some("custom_elements") {
                return match method {
                    "define" => {
                        let name = args
                            .first()
                            .map(ScriptValue::to_js_string)
                            .unwrap_or_default();
                        if let Some(ctor) = args.get(1).cloned() {
                            if !name.is_empty() {
                                if self.custom_elements.contains_key(&name) {
                                    return Err(not_supported_error(format!(
                                        "customElements.define: \"{name}\" has already been defined"
                                    )));
                                }
                                if self.custom_elements.len() >= MAX_CUSTOM_ELEMENT_DEFINITIONS {
                                    return Err(not_supported_error(format!(
                                        "customElements.define: \"{name}\" was refused because \
                                         the page already defined \
                                         {MAX_CUSTOM_ELEMENT_DEFINITIONS} custom elements"
                                    )));
                                }
                                if let ScriptValue::Function(class) = ctor {
                                    self.read_observed_attributes(doc, class, fuel, call_depth)?;
                                }
                                let pending = self.pending_definitions.remove(&name);
                                self.alloc_heap(name.len().saturating_add(32))?;
                                self.custom_elements.insert(name.clone(), ctor.clone());
                                if let ScriptValue::Function(class) = ctor {
                                    self.custom_element_names
                                        .entry(class)
                                        .or_insert_with(|| name.clone());
                                }
                                for id in doc.elements_by_tag_name(&name) {
                                    self.step_fuel(fuel)?;
                                    self.react_element(doc, id, false, fuel, call_depth)?;
                                }
                                if let Some(id) = pending {
                                    self.settle_promise(id, true, ctor)?;
                                }
                            }
                        }
                        Ok((ScriptValue::Undefined, None))
                    }
                    "get" => {
                        let name = args
                            .first()
                            .map(ScriptValue::to_js_string)
                            .unwrap_or_default();
                        Ok((
                            self.custom_elements
                                .get(&name)
                                .cloned()
                                .unwrap_or(ScriptValue::Undefined),
                            None,
                        ))
                    }
                    "whenDefined" => {
                        let name = args
                            .first()
                            .map(ScriptValue::to_js_string)
                            .unwrap_or_default();
                        let pid = if let Some(ctor) = self.custom_elements.get(&name).cloned() {
                            self.alloc_promise(PromiseStatus::Fulfilled(ctor))?
                        } else if let Some(id) = self.pending_definitions.get(&name) {
                            *id
                        } else {
                            self.alloc_heap(name.len())?;
                            let id = self.alloc_promise(PromiseStatus::Pending)?;
                            self.pending_definitions.insert(name, id);
                            id
                        };
                        Ok((make_arena_promise_object(pid), None))
                    }
                    "upgrade" => {
                        if let Some(ScriptValue::Element(root)) = args.first() {
                            self.pending_elements.push((*root, true));
                        }
                        Ok((ScriptValue::Undefined, None))
                    }
                    _ => Ok((ScriptValue::Undefined, None)),
                };
            }
            if method == "hasOwnProperty" || method == "propertyIsEnumerable" {
                let found = self.own_property_test(
                    doc,
                    &ScriptValue::Object(pairs),
                    method,
                    &args,
                    fuel,
                    call_depth,
                    event_state,
                )?;
                return Ok((found, None));
            }
            if let Some(value) = intl::call_method(&pairs, method, &args) {
                self.charge_large_string(&value)?;
                self.alloc_heap(estimate_value_bytes(&value))?;
                return Ok((value, None));
            }
            if method == "dispatchEvent" && dispatches_at_document_root(&pairs) {
                let res =
                    self.dispatch_at_root(doc, &pairs, &args, fuel, call_depth, event_state)?;
                return Ok((res, None));
            }
            if host_object_tag(&pairs) == Some("json") {
                let result = match method {
                    "stringify" => Some(self.json_stringify(doc, &args, fuel, call_depth)?),
                    "parse" => Some(self.json_parse(doc, &args, fuel, call_depth)?),
                    _ => None,
                };
                if let Some(result) = result {
                    return Ok((result, None));
                }
            }
            let receiver = ScriptValue::Object(pairs);
            let args = self.dom_method_text(
                doc,
                &receiver,
                method,
                args,
                fuel,
                call_depth,
                event_state.as_deref_mut(),
            )?;
            let ScriptValue::Object(pairs) = receiver else {
                return Ok((ScriptValue::Undefined, None));
            };
            if let Some(res) = call_host_object_method(
                self,
                doc,
                &pairs,
                method,
                args.clone(),
                event_state.as_deref_mut(),
            )? {
                return Ok((res, None));
            }
            let host_property = get_host_object_property(self, doc, &pairs, method)?;
            let own_property = pairs
                .iter()
                .find(|(key, _)| key == method)
                .map(|(_, value)| value);
            if let Some(ScriptValue::Function(fn_id)) = host_property
                .as_ref()
                .filter(|value| matches!(value, ScriptValue::Function(_)))
                .or(own_property)
            {
                let res = self.call_user_fn_with_this(
                    doc,
                    *fn_id,
                    args,
                    Some(ScriptValue::Object(pairs)),
                    fuel,
                    call_depth,
                    event_state,
                )?;
                return Ok((res, None));
            }
            // An accessor on the prototype or the object that returns the method (zod
            // installs lazily bound methods as getters on the class prototype).
            if let Some(stored) = host_property
                .as_ref()
                .or(own_property)
                .filter(|value| accessors::accessor_parts(value).is_some())
                .cloned()
            {
                let receiver = ScriptValue::Object(pairs);
                let value = self.resolve_accessor_read(
                    doc,
                    &receiver,
                    stored,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                )?;
                if let ScriptValue::Function(fn_id) = value {
                    let res = self.call_user_fn_with_this(
                        doc,
                        fn_id,
                        args,
                        Some(receiver),
                        fuel,
                        call_depth,
                        event_state,
                    )?;
                    return Ok((res, None));
                }
                return Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    format!(
                        "method '{method}' is not a function (its getter returned {}) {}",
                        value.type_of(),
                        self.describe_origin()
                    ),
                )));
            }
            if host_property.is_none() && own_property.is_none() {
                if let Some(ScriptValue::Function(fn_id)) = self
                    .fn_prototype_raw_property(self.host_fns.object, method)
                    .or_else(|| match self.object_prototype_member(method) {
                        ScriptValue::Undefined => None,
                        other => Some(other),
                    })
                {
                    let res = self.call_user_fn_with_this(
                        doc,
                        fn_id,
                        args,
                        Some(ScriptValue::Object(pairs)),
                        fuel,
                        call_depth,
                        event_state,
                    )?;
                    return Ok((res, None));
                }
            }
            if let Some(base) = self
                .native_base(&ScriptValue::Object(pairs.clone()))
                .filter(|base| !matches!(base, ScriptValue::Array(_)))
            {
                if matches!(method, "then" | "catch" | "finally") {
                    if let Some(pid) = arena_promise_id(&base) {
                        let fn_arg = |idx: usize| -> Option<usize> {
                            match args.get(idx) {
                                Some(ScriptValue::Function(id)) => Some(*id),
                                _ => None,
                            }
                        };
                        let receiver = ScriptValue::Object(pairs);
                        let (on_ful, on_rej, on_fin) = match method {
                            "then" => (fn_arg(0), fn_arg(1), None),
                            "catch" => (None, fn_arg(0), None),
                            _ => (None, None, fn_arg(0)),
                        };
                        let out = self.promise_reaction_with_species(
                            doc,
                            &receiver,
                            pid,
                            on_ful,
                            on_rej,
                            on_fin,
                            fuel,
                            call_depth,
                            event_state,
                        )?;
                        return Ok((out, None));
                    }
                }
                return self.call_builtin_method(
                    doc,
                    base,
                    method,
                    args,
                    fuel,
                    call_depth,
                    event_state,
                );
            }
            if let Some(ScriptValue::Function(fn_id)) = self.host_class_member(&pairs, method) {
                let res = self.call_user_fn_with_this(
                    doc,
                    fn_id,
                    args,
                    Some(ScriptValue::Object(pairs)),
                    fuel,
                    call_depth,
                    event_state,
                )?;
                return Ok((res, None));
            }
            if let ScriptValue::Function(fn_id) = self.object_prototype_member(method) {
                let res = self.call_user_fn_with_this(
                    doc,
                    fn_id,
                    args,
                    Some(ScriptValue::Object(pairs)),
                    fuel,
                    call_depth,
                    event_state,
                )?;
                return Ok((res, None));
            }
            let receiver_kind = match host_object_tag(&pairs) {
                Some("instance") => "instance".to_string(),
                Some("fn_prototype") => "function prototype".to_string(),
                Some(tag) => format!("host object '{tag}'"),
                None => "plain object".to_string(),
            };
            let host_type = host_property
                .as_ref()
                .map_or("missing", ScriptValue::type_of);
            let own_type = own_property.map_or("missing", ScriptValue::type_of);
            Err(self.method_type_error(format!(
                "method '{method}' not found on object (receiver {receiver_kind}; host or prototype property {host_type}; stored property {own_type})"
            )))
        }
    }
}
