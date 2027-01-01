//! `receiver.method(...)` calls and writing receivers back after a call.

use super::*;
use crate::bytecode::Location;

impl ScriptContext {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn call_method(
        &mut self,
        doc: &mut Document,
        receiver: ScriptValue,
        method: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        // A saved native method (`Function.prototype.call.bind(original)`) acts natively even
        // after the page replaced the prototype member it came from.
        let native_only = std::mem::take(&mut self.native_receiver_call);
        // `static get method()`, or a getter defined on a function.
        let getter = match &receiver {
            ScriptValue::Function(id)
                if !self.function_getters.is_empty() && self.proxy_id(&receiver).is_none() =>
            {
                match self.static_member(*id, method) {
                    Some(StaticMember::Getter(getter)) => Some(getter),
                    _ => None,
                }
            }
            _ => None,
        };
        let from_getter = match getter {
            Some(getter) => Some(self.call_user_fn_with_this(
                doc,
                getter,
                Vec::new(),
                Some(receiver.clone()),
                fuel,
                call_depth,
                event_state.as_deref_mut(),
            )?),
            None => None,
        };
        let own_method = match &receiver {
            _ if from_getter.is_some() => from_getter,
            ScriptValue::ObjectRef(_)
                if !self.proxies.is_empty()
                    && self.inherited_proxy(&receiver, method).is_some() =>
            {
                Some(self.read_script_property(
                    doc,
                    &receiver,
                    &ReceiverKey::Named(method),
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                )?)
            }
            // A method of a callable proxy comes from its `get` trap or its target. The
            // methods every function has act on the proxy itself, below.
            ScriptValue::Function(_) if self.proxy_id(&receiver).is_some() => {
                let found = self.proxy_get(
                    doc,
                    &receiver,
                    method,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                )?;
                match found {
                    ScriptValue::Function(id)
                        if matches!(
                            self.functions.get(id),
                            Some(CallableFn::Host(HostBuiltin::FunctionMethod(_)))
                        ) =>
                    {
                        None
                    }
                    ScriptValue::Undefined => None,
                    found => Some(found),
                }
            }
            ScriptValue::Function(id) => {
                self.function_property(*id, method)
                    .cloned()
                    .or_else(|| {
                        self.function_parents.get(id).and_then(|parent| {
                            match self.static_member(*parent, method) {
                                Some(StaticMember::Value(value)) => Some(value),
                                _ => None,
                            }
                        })
                    })
                    .or_else(|| {
                        // `Array.hasOwnProperty("from")`: the statics below do not know these.
                        let inherited = matches!(
                            method,
                            "hasOwnProperty" | "propertyIsEnumerable" | "isPrototypeOf"
                        );
                        (inherited && matches!(self.functions.get(*id), Some(CallableFn::Host(_))))
                            .then(|| self.inherited_function_member(method))
                    })
                    .or_else(|| {
                        // `Function.prototype.toString = wrapper` reaches every function.
                        (!native_only)
                            .then(|| self.replaced_native_method(self.host_fns.function, method))
                            .flatten()
                    })
            }
            ScriptValue::Element(node_id) => match self.node_script_property(doc, *node_id, method)
            {
                Some(value) if self.accessors_defined => Some(self.resolve_accessor_read(
                    doc,
                    &receiver,
                    value,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                )?),
                property => property,
            },
            ScriptValue::String(_) | ScriptValue::Number(_) => {
                self.primitive_prototype_method(&receiver, method)
            }
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("document") => {
                self.document_script_property(method)
            }
            // A page may wrap `customElements.define` (and the other registry methods);
            // the wrapper must run instead of the native method it replaced.
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("custom_elements") => self
                .patched_class_member(doc, pairs, method)
                .and_then(|value| match value {
                    ScriptValue::Function(id)
                        if !matches!(
                            self.functions.get(id),
                            Some(CallableFn::Host(HostBuiltin::RegistryMethod(_)))
                        ) =>
                    {
                        Some(value)
                    }
                    _ => None,
                }),
            // `Object.prototype.hasOwnProperty = wrapper` reaches plain objects that have no
            // prototype of their own and no member of that name.
            ScriptValue::Object(_) | ScriptValue::ObjectRef(_)
                if !native_only
                    && is_object_prototype_method(method)
                    && self.plain_object_without_prototype(&receiver, method) =>
            {
                self.replaced_native_method(self.host_fns.object, method)
            }
            _ => None,
        };
        if let Some(property) = own_method {
            let ScriptValue::Function(fn_id) = property else {
                return Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    format!(
                        "property '{method}' is not a function {}",
                        self.describe_origin()
                    ),
                )));
            };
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

        // `(5).constructor(x)`, `"".constructor(x)`: the constructor of a primitive's class.
        if method == "constructor"
            && matches!(
                receiver,
                ScriptValue::String(_)
                    | ScriptValue::Number(_)
                    | ScriptValue::Bool(_)
                    | ScriptValue::BigInt(_)
            )
        {
            if let ScriptValue::Function(fn_id) =
                self.get_member_value(doc, &receiver, "constructor")?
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

        // ShadyDOM aliases the browser's original method as `__shady_native_<name>` before it
        // patches the DOM; without that patching the alias is the unmodified native method.
        if let Some(native_name) = method.strip_prefix("__shady_native_") {
            if !native_name.is_empty() {
                return self.call_method(
                    doc,
                    receiver,
                    native_name,
                    args,
                    fuel,
                    call_depth,
                    event_state,
                );
            }
        }

        let result =
            self.call_builtin_method(doc, receiver, method, args, fuel, call_depth, event_state)?;
        if self.has_pending_reactions() {
            self.flush_elements(doc, fuel, call_depth)?;
        }
        Ok(result)
    }

    /// A script function stored in place of the native member `method` of `owner.prototype`.
    fn replaced_native_method(&self, owner: usize, method: &str) -> Option<ScriptValue> {
        let stored = self
            .fn_prototypes
            .get(&owner)?
            .iter()
            .find(|(name, _)| name == method)
            .map(|(_, value)| value.clone())?;
        match stored {
            ScriptValue::Function(id)
                if matches!(self.functions.get(id), Some(CallableFn::Host(_))) =>
            {
                None
            }
            ScriptValue::Function(_) => Some(stored),
            _ => None,
        }
    }

    /// An ordinary object whose `[[Prototype]]` is `Object.prototype` and that has no own
    /// member `method`.
    fn plain_object_without_prototype(&self, receiver: &ScriptValue, method: &str) -> bool {
        let Some(pairs) = self.object_properties(receiver) else {
            return false;
        };
        if host_object_tag(pairs).is_some() || self.stored_property(receiver, method).is_some() {
            return false;
        }
        if let ScriptValue::ObjectRef(id) = receiver {
            if self.object_prototypes.contains_key(id) {
                return false;
            }
        }
        self.object_class(receiver).is_none()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn eval_member_call(
        &mut self,
        doc: &mut Document,
        object: &Expr,
        key: ReceiverKey<'_, &Expr>,
        args: &[CallArg],
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let (receiver, location) = match (object, &key) {
            (Expr::Regex { pattern, flags }, ReceiverKey::Named(name))
                if super::regexp::consumes_regexp(name) =>
            {
                (self.literal_regexp(pattern, flags)?, None)
            }
            _ => self.eval_method_receiver(
                doc,
                object,
                fuel,
                call_depth,
                event_state.as_deref_mut(),
            )?,
        };
        self.call_member(
            doc,
            (object, receiver, location),
            key,
            args,
            false,
            fuel,
            call_depth,
            event_state,
        )
    }

    /// `object?.method(...)` (`optional_call` false) and `object.method?.(...)`: gives
    /// `undefined` when the object, or the method of an optional call, is null or undefined.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn eval_optional_member_call(
        &mut self,
        doc: &mut Document,
        object: &Expr,
        key: ReceiverKey<'_, &Expr>,
        args: &[CallArg],
        optional_call: bool,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let (receiver, location) =
            self.eval_method_receiver(doc, object, fuel, call_depth, event_state.as_deref_mut())?;
        if nullish_kind(&receiver).is_some() {
            return Ok(ScriptValue::Undefined);
        }
        self.call_member(
            doc,
            (object, receiver, location),
            key,
            args,
            optional_call,
            fuel,
            call_depth,
            event_state,
        )
    }

    /// Calls the method `key` of a receiver already evaluated from the expression `object`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn call_member(
        &mut self,
        doc: &mut Document,
        (object, receiver, location): (&Expr, ScriptValue, Option<ReceiverLocation<'_>>),
        key: ReceiverKey<'_, &Expr>,
        args: &[CallArg],
        optional_call: bool,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let computed;
        let property = match key {
            ReceiverKey::Named(name) => name,
            ReceiverKey::Indexed(index) => {
                let value = self.eval_property_key(
                    doc,
                    index,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                )?;
                computed = value.to_js_string();
                if let ScriptValue::Array(items) = &receiver {
                    if let Ok(i) = computed.parse::<usize>() {
                        let function = self.read_array_item(
                            doc,
                            items,
                            i,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
                        if optional_call && nullish_kind(&function).is_some() {
                            return Ok(ScriptValue::Undefined);
                        }
                        let values = self.eval_call_args(
                            doc,
                            args,
                            fuel,
                            call_depth,
                            event_state.as_deref_mut(),
                        )?;
                        return self.call_array_item(
                            doc,
                            receiver,
                            function,
                            values,
                            fuel,
                            call_depth,
                            event_state,
                        );
                    }
                }
                computed.as_str()
            }
        };

        // Some methods of built-in objects can be called without being readable as values.
        let readable = match &receiver {
            ScriptValue::Object(pairs) => {
                matches!(host_object_tag(pairs), None | Some("instance" | "window"))
            }
            _ => true,
        };
        if optional_call && readable {
            let method = self.read_script_property(
                doc,
                &receiver,
                &ReceiverKey::Named(property),
                fuel,
                call_depth,
                event_state.as_deref_mut(),
            )?;
            if nullish_kind(&method).is_some() {
                return Ok(ScriptValue::Undefined);
            }
        }

        // An extracted array method still updates the array used as its explicit receiver.
        if let Some((name, this_expr, remaining)) =
            self.explicit_array_call(&receiver, property, args)
        {
            let (target, location) = self.eval_method_receiver(
                doc,
                this_expr,
                fuel,
                call_depth,
                event_state.as_deref_mut(),
            )?;
            let mut args =
                self.eval_call_args(doc, remaining, fuel, call_depth, event_state.as_deref_mut())?;
            if property == "apply" {
                args = self.apply_arguments(doc, &args, fuel, call_depth)?;
            }
            let (result, updated) = self.invoke_array_method(
                doc,
                name,
                Some(target),
                args,
                fuel,
                call_depth,
                event_state,
            )?;
            if let Some(updated) = updated {
                self.store_method_receiver(doc, location, updated)?;
            }
            return Ok(result);
        }

        // `text.replace(/x/g, f)`: the literal is used by this call only.
        let args = match args.split_first() {
            Some((CallArg::Expr(Expr::Regex { pattern, flags }), rest))
                if super::regexp::consumes_regexp(property)
                    && matches!(receiver, ScriptValue::String(_)) =>
            {
                let mut values = vec![self.literal_regexp(pattern, flags)?];
                values.extend(self.eval_call_args(
                    doc,
                    rest,
                    fuel,
                    call_depth,
                    event_state.as_deref_mut(),
                )?);
                values
            }
            _ => self.eval_call_args(doc, args, fuel, call_depth, event_state.as_deref_mut())?,
        };
        let (result, updated) =
            match self.call_method(doc, receiver, property, args, fuel, call_depth, event_state) {
                Ok(res) => res,
                Err(EvalAbort::Lumen(mut err)) if err.code == "SCRIPT_TYPE_ERROR" => {
                    let label = describe_expr(object, 4);
                    err.message = if property.is_empty() {
                        format!("{} (calling {label}[\"\"])", err.message)
                    } else {
                        format!(
                            "{} (calling {label}.{})",
                            err.message,
                            truncate_chars(property, 64)
                        )
                    };
                    return Err(EvalAbort::Lumen(err));
                }
                Err(err) => return Err(err),
            };
        if let Some(updated) = updated {
            self.store_method_receiver(doc, location, updated)?;
        }
        Ok(result)
    }

    pub(super) fn explicit_array_call<'a>(
        &self,
        receiver: &ScriptValue,
        property: &str,
        args: &'a [CallArg],
    ) -> Option<(&'static str, &'a Expr, &'a [CallArg])> {
        let name = self.array_method_of_call(receiver, property)?;
        let (CallArg::Expr(this_expr), rest) = args.split_first()? else {
            return None;
        };
        Some((name, this_expr, rest))
    }

    /// The array method that `receiver.call` or `receiver.apply` runs, when the receiver is a
    /// native one.
    fn array_method_of_call(&self, receiver: &ScriptValue, property: &str) -> Option<&'static str> {
        let ScriptValue::Function(id) = receiver else {
            return None;
        };
        if !matches!(property, "call" | "apply") || self.function_property(*id, property).is_some()
        {
            return None;
        }
        let CallableFn::Host(HostBuiltin::ArrayMethod(name)) = self.functions.get(*id)? else {
            return None;
        };
        Some(name)
    }

    /// The arguments `apply` takes from its second parameter.
    fn apply_arguments(
        &mut self,
        doc: &mut Document,
        args: &[ScriptValue],
        fuel: &mut BudgetCounter,
        call_depth: usize,
    ) -> Result<Vec<ScriptValue>, EvalAbort> {
        Ok(match args.first() {
            Some(ScriptValue::Array(items)) => items
                .items()
                .iter()
                .map(|value| value.array_item_value().clone())
                .collect(),
            None | Some(ScriptValue::Null | ScriptValue::Undefined) => Vec::new(),
            Some(list @ (ScriptValue::Object(_) | ScriptValue::ObjectRef(_))) => {
                let list = list.clone();
                self.array_like_items(doc, &list, fuel, call_depth)?
            }
            _ => {
                return Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    "Array method apply expects an array of arguments",
                )))
            }
        })
    }

    /// [`call_member`](Self::call_member) for compiled code, whose receiver and arguments are
    /// values already. Gives the result, the new version of a receiver held by value and which
    /// of `(location, first_location)` it came from.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn invoke_member_values<'l>(
        &mut self,
        doc: &mut Document,
        receiver: ScriptValue,
        property: &str,
        indexed: bool,
        mut args: Vec<ScriptValue>,
        (location, first_location): (&'l Location, &'l Location),
        label: &str,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(ScriptValue, Option<ScriptValue>, &'l Location), EvalAbort> {
        if let (true, ScriptValue::Array(items), Ok(index)) =
            (indexed, &receiver, property.parse::<usize>())
        {
            let mut event_state = event_state;
            let function = self.read_array_item(
                doc,
                items,
                index,
                fuel,
                call_depth,
                event_state.as_deref_mut(),
            )?;
            let result =
                self.call_array_item(doc, receiver, function, args, fuel, call_depth, event_state)?;
            return Ok((result, None, location));
        }
        if let Some(name) = self
            .array_method_of_call(&receiver, property)
            .filter(|_| !args.is_empty())
        {
            let target = args.remove(0);
            if property == "apply" {
                args = self.apply_arguments(doc, &args, fuel, call_depth)?;
            }
            let (result, updated) = self.invoke_array_method(
                doc,
                name,
                Some(target),
                args,
                fuel,
                call_depth,
                event_state,
            )?;
            return Ok((result, updated, first_location));
        }
        match self.call_method(doc, receiver, property, args, fuel, call_depth, event_state) {
            Ok((result, updated)) => Ok((result, updated, location)),
            Err(EvalAbort::Lumen(mut err)) if err.code == "SCRIPT_TYPE_ERROR" => {
                err.message = if property.is_empty() {
                    format!("{} (calling {label}[\"\"])", err.message)
                } else {
                    format!(
                        "{} (calling {label}.{})",
                        err.message,
                        truncate_chars(property, 64)
                    )
                };
                Err(EvalAbort::Lumen(err))
            }
            Err(err) => Err(err),
        }
    }

    /// The callee of `list[index](...)`, read as any other property of the list.
    fn read_array_item(
        &mut self,
        doc: &mut Document,
        items: &JsArray,
        index: usize,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        if let Some(ScriptValue::Function(id)) = items.items().get(index) {
            return Ok(ScriptValue::Function(*id));
        }
        let list = ScriptValue::Array(items.clone());
        self.read_script_property(
            doc,
            &list,
            &ReceiverKey::Indexed(ScriptValue::Number(index as f64)),
            fuel,
            call_depth,
            event_state,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn call_array_item(
        &mut self,
        doc: &mut Document,
        list: ScriptValue,
        callee: ScriptValue,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        if let ScriptValue::Function(id) = callee {
            return self.call_user_fn_with_this(
                doc,
                id,
                args,
                Some(list),
                fuel,
                call_depth,
                event_state,
            );
        }
        if let Some(proxy) = self.proxy_id(&callee) {
            return self.proxy_apply(doc, proxy, args, Some(list), fuel, call_depth, event_state);
        }
        Err(EvalAbort::Lumen(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_TYPE_ERROR",
            "array item is not callable",
        )))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn invoke_array_method(
        &mut self,
        doc: &mut Document,
        name: &str,
        receiver: Option<ScriptValue>,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        let receiver = match receiver {
            Some(value)
                if matches!(name, "reduce" | "reduceRight")
                    && !matches!(value, ScriptValue::String(_)) =>
            {
                return self
                    .reduce_indexed(doc, name, value, &args, fuel, call_depth, event_state)
                    .map(|value| (value, None));
            }
            Some(arr @ ScriptValue::Array(_)) => arr,
            Some(ScriptValue::String(s)) => {
                let items: Vec<ScriptValue> = s
                    .chars()
                    .map(|c| ScriptValue::String(c.to_string().into()))
                    .collect();
                self.charge_array_bytes(&items)?;
                ScriptValue::Array(JsArray::from(items))
            }
            Some(ref obj) if self.proxy_id(obj).is_some() => {
                return self
                    .array_method_through_proxy(doc, obj, name, args, fuel, call_depth)
                    .map(|value| (value, None));
            }
            // Shared objects take the changes of mutating methods (jQuery objects use `push`
            // and `splice` of `Array.prototype` on themselves).
            Some(ref obj)
                if mutates_receiver(name)
                    && match obj {
                        ScriptValue::ObjectRef(_) => true,
                        ScriptValue::Object(pairs) => host_object_tag(pairs) == Some("instance"),
                        _ => false,
                    } =>
            {
                return self
                    .array_method_through_proxy(doc, obj, name, args, fuel, call_depth)
                    .map(|value| (value, None));
            }
            Some(ref obj @ (ScriptValue::Object(_) | ScriptValue::ObjectRef(_))) => {
                let items = self.array_like_items(doc, obj, fuel, call_depth)?;
                self.charge_array_bytes(&items)?;
                ScriptValue::Array(JsArray::from(items))
            }
            None | Some(ScriptValue::Undefined | ScriptValue::Null) => {
                return Err(self
                    .method_type_error(format!("Array method '{name}' cannot use this receiver")));
            }
            // Array methods are generic: any other value is an array-like object with the
            // items its `length` reaches (an element has none; `Array.prototype.slice.call(
            // document.documentElement)` is how polyfills test for this).
            Some(ref other) => {
                let items = self.array_like_items(doc, other, fuel, call_depth)?;
                ScriptValue::Array(JsArray::from(items))
            }
        };
        // The native method itself (`Array.prototype.push.call(a)`, a bound `a.push`): never
        // an override stored on the array.
        if let ScriptValue::Array(array) = receiver {
            return self.call_array_method(doc, array, name, args, fuel, call_depth, event_state);
        }
        self.call_method(doc, receiver, name, args, fuel, call_depth, event_state)
    }

    pub(super) fn eval_method_receiver<'a>(
        &mut self,
        doc: &mut Document,
        expr: &'a Expr,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(ScriptValue, Option<ReceiverLocation<'a>>), EvalAbort> {
        let (object, member, index) = match expr {
            Expr::Member { object, property } => (object, Some(property.as_str()), None),
            Expr::Index { object, index } => (object, None, Some(index)),
            _ => {
                let location = match expr {
                    Expr::Ident(name) => Some(ReceiverLocation::Binding(name)),
                    Expr::This => Some(ReceiverLocation::Binding("this")),
                    _ => None,
                };
                return Ok((
                    self.eval_expr(doc, expr, fuel, call_depth, event_state)?,
                    location,
                ));
            }
        };
        self.step_fuel(fuel)?;
        let (owner, outer) =
            self.eval_method_receiver(doc, object, fuel, call_depth, event_state.as_deref_mut())?;
        let key = if let Some(index) = index {
            ReceiverKey::Indexed(self.eval_property_key(
                doc,
                index,
                fuel,
                call_depth,
                event_state,
            )?)
        } else {
            ReceiverKey::Named(member.unwrap_or_default())
        };
        match &key {
            ReceiverKey::Named(name) => self.reject_nullish_read(&owner, object, name)?,
            ReceiverKey::Indexed(index) => {
                if nullish_kind(&owner).is_some() {
                    self.reject_nullish_read(&owner, object, &index.to_js_string())?;
                }
            }
        }
        let value = self.read_script_property(doc, &owner, &key, fuel, call_depth, None)?;
        Ok((
            value,
            Some(ReceiverLocation::Property {
                owner,
                key,
                outer: outer.map(Box::new),
            }),
        ))
    }

    pub(super) fn store_method_receiver(
        &mut self,
        doc: &mut Document,
        mut location: Option<ReceiverLocation<'_>>,
        mut updated: ScriptValue,
    ) -> Result<(), LumenError> {
        while let Some(target) = location {
            match target {
                ReceiverLocation::Binding(name) => {
                    self.assign_existing_or_global(name, updated)?;
                    return Ok(());
                }
                ReceiverLocation::Property { owner, key, outer } => {
                    match self.store_into_owner(doc, owner, key, updated)? {
                        Some(holder) => {
                            updated = holder;
                            location = outer.map(|location| *location);
                        }
                        None => return Ok(()),
                    }
                }
            }
        }
        Ok(())
    }

    /// Stores `updated` as `owner[key]`, and gives the new version of `owner` when it is held
    /// by value and so has to be stored in turn.
    pub(super) fn store_into_owner(
        &mut self,
        doc: &mut Document,
        owner: ScriptValue,
        key: ReceiverKey<'_>,
        updated: ScriptValue,
    ) -> Result<Option<ScriptValue>, LumenError> {
        let property = match &key {
            ReceiverKey::Named(name) => std::borrow::Cow::Borrowed(*name),
            ReceiverKey::Indexed(index) => std::borrow::Cow::Owned(index.to_js_string()),
        };
        Ok(Some(match owner {
            ScriptValue::Function(id) => {
                self.set_function_property(id, &property, updated)?;
                return Ok(None);
            }
            ScriptValue::Element(node_id) => {
                set_element_property(self, doc, node_id, &property, updated)?;
                return Ok(None);
            }
            ScriptValue::ObjectRef(id) => {
                self.set_plain_property(id, &property, updated)?;
                return Ok(None);
            }
            ScriptValue::Object(mut pairs) => {
                if set_host_object_property(self, doc, &pairs, &property, updated.clone())? {
                    return Ok(None);
                }
                if let Some((_, slot)) =
                    pairs.iter_mut().find(|(name, _)| name == property.as_ref())
                {
                    *slot = updated;
                } else {
                    self.charge_large_string(&updated)?;
                    self.alloc_heap(
                        property
                            .len()
                            .saturating_add(estimate_value_bytes(&updated)),
                    )?;
                    pairs.push((property.into_owned(), updated));
                }
                ScriptValue::Object(pairs)
            }
            ScriptValue::Array(items) => {
                let ReceiverKey::Indexed(index) = key else {
                    return Ok(None);
                };
                let index = index.to_number();
                if !index.is_finite() || index < 0.0 {
                    return Ok(None);
                }
                if let Some(slot) = items.items().get_mut(index as usize) {
                    *slot = updated;
                }
                // The array is shared, so the change is already visible to its holders.
                return Ok(None);
            }
            _ => return Ok(None),
        }))
    }
}

/// Array methods that change the array they are called on.
fn mutates_receiver(name: &str) -> bool {
    matches!(
        name,
        "push"
            | "pop"
            | "shift"
            | "unshift"
            | "splice"
            | "sort"
            | "reverse"
            | "fill"
            | "copyWithin"
    )
}

/// The members of `Object.prototype` a page may replace.
fn is_object_prototype_method(method: &str) -> bool {
    matches!(
        method,
        "hasOwnProperty"
            | "isPrototypeOf"
            | "propertyIsEnumerable"
            | "toString"
            | "toLocaleString"
            | "valueOf"
    )
}
