//! Classes and constructors: `class`, `new`, `super` and field initializers.

use super::*;

impl ScriptContext {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_class_fn(
        &mut self,
        doc: &mut Document,
        (name, binds_name): (&str, bool),
        super_expr: Option<&Expr>,
        constructor: Option<&ClassMethod>,
        methods: &[ClassMethod],
        initializers: &ClassInitializers,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<usize, EvalAbort> {
        let super_class = if let Some(expr) = super_expr {
            let super_val =
                self.eval_expr(doc, expr, fuel, call_depth, event_state.as_deref_mut())?;
            let ScriptValue::Function(super_id) = super_val else {
                return Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    format!(
                        "class extends value ({}) is not a constructor {}",
                        super_val.type_of(),
                        self.describe_origin()
                    ),
                )));
            };
            if !matches!(
                self.functions.get(super_id),
                Some(CallableFn::Class(_) | CallableFn::User { .. } | CallableFn::Host(_))
            ) {
                return Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    "class extends target is not a valid constructor",
                )));
            }
            Some(super_id)
        } else {
            None
        };

        let class_scope = if binds_name {
            let s = Scope::default();
            s.declare_undefined(&crate::JsStr::from(name));
            self.scopes.push(s.clone());
            Some(s)
        } else {
            None
        };
        let captured: Arc<[Scope]> = match self.capture_scopes() {
            Ok(c) => c.into(),
            Err(e) => {
                if class_scope.is_some() {
                    self.scopes.pop();
                }
                return Err(e.into());
            }
        };
        self.alloc_heap(
            name.len()
                .saturating_add(methods.len().saturating_mul(32))
                .saturating_add(48),
        )?;

        let user_fn = |ctx: &mut Self, m: &ClassMethod| {
            let id = ctx.functions.len();
            let origin = ctx.code_origin(m.function.offset as usize);
            ctx.functions.push(CallableFn::User {
                node: Arc::clone(&m.function),
                captured: captured.clone(),
                super_class,
                origin,
            });
            id
        };
        let ctor_fn_id = constructor.map(|ctor| user_fn(self, ctor));

        let field_init = initializers
            .field_init
            .as_ref()
            .map(|init| user_fn(self, init));
        let mut method_entries = Vec::new();
        let mut members = Vec::new();
        for m in methods {
            let m_id = user_fn(self, m);
            if !m.is_static && m.kind == ClassMethodKind::Method && m.computed_key.is_none() {
                method_entries.push((m.name.clone(), m_id));
            } else {
                members.push((m, m_id));
            }
        }
        let class_fn_id = self.functions.len();
        self.functions.push(CallableFn::Class(ClassDef {
            name: name.to_string(),
            super_class,
            constructor: ctor_fn_id,
            methods: method_entries,
            non_enumerable_proto: Vec::new(),
            field_init,
        }));
        if let Some(parent) = super_class {
            self.function_parents.insert(class_fn_id, parent);
        }

        if let Some(ref scope) = class_scope {
            scope.insert(name.to_string().into(), ScriptValue::Function(class_fn_id));
        }

        for (m, m_id) in members {
            let key = match &m.computed_key {
                Some(expr) => {
                    match self.eval_property_key(
                        doc,
                        expr,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    ) {
                        Ok(v) => v.to_js_string(),
                        Err(e) => {
                            if class_scope.is_some() {
                                self.scopes.pop();
                            }
                            return Err(e);
                        }
                    }
                }
                None => m.name.clone(),
            };
            if let Err(e) = self.install_class_member(class_fn_id, m, &key, m_id) {
                if class_scope.is_some() {
                    self.scopes.pop();
                }
                return Err(e.into());
            }
        }

        if let Some(init) = &initializers.static_init {
            let init_id = user_fn(self, init);
            let res = self.call_user_fn_with_this(
                doc,
                init_id,
                Vec::new(),
                Some(ScriptValue::Function(class_fn_id)),
                fuel,
                call_depth,
                event_state,
            );
            if let Err(e) = res {
                if class_scope.is_some() {
                    self.scopes.pop();
                }
                return Err(e);
            }
        }
        if class_scope.is_some() {
            self.scopes.pop();
        }
        Ok(class_fn_id)
    }

    /// Installs a static member, an accessor or a computed-name method of class `class_id`
    /// under `key`: static members on the class, the others on its prototype.
    pub(super) fn install_class_member(
        &mut self,
        class_id: usize,
        member: &ClassMethod,
        key: &str,
        fn_id: usize,
    ) -> Result<(), LumenError> {
        match (member.is_static, member.kind) {
            (true, ClassMethodKind::Method) => {
                self.set_function_property(class_id, key, ScriptValue::Function(fn_id))
            }
            (true, ClassMethodKind::Getter) => {
                self.alloc_heap(key.len().saturating_add(48))?;
                self.note_accessor_defined();
                self.function_getters
                    .entry(class_id)
                    .or_default()
                    .insert(key.to_owned(), (fn_id, false, true));
                Ok(())
            }
            (true, ClassMethodKind::Setter) => {
                self.alloc_heap(key.len().saturating_add(32))?;
                self.note_accessor_defined();
                self.function_setters
                    .entry(class_id)
                    .or_default()
                    .insert(key.to_owned(), fn_id);
                Ok(())
            }
            (false, ClassMethodKind::Method) => {
                if let Some(CallableFn::Class(def)) = self.functions.get_mut(class_id) {
                    if !def.non_enumerable_proto.iter().any(|k| k == key) {
                        def.non_enumerable_proto.push(key.to_owned());
                    }
                }
                if let Some(&obj_id) = self.fn_prototype_objects.get(&class_id) {
                    self.mark_non_enumerable(obj_id, key);
                }
                self.set_fn_prototype_property(
                    class_id,
                    key.to_owned(),
                    ScriptValue::Function(fn_id),
                )
            }
            (false, kind) => {
                let existing = self
                    .fn_prototypes
                    .get(&class_id)
                    .and_then(|props| props.iter().find(|(k, _)| k == key))
                    .and_then(|(_, v)| accessors::accessor_parts(v))
                    .unwrap_or((None, None));
                let accessor = if kind == ClassMethodKind::Getter {
                    accessors::make_accessor(Some(fn_id), existing.1)
                } else {
                    accessors::make_accessor(existing.0, Some(fn_id))
                };
                if let Some(CallableFn::Class(def)) = self.functions.get_mut(class_id) {
                    if !def.non_enumerable_proto.iter().any(|k| k == key) {
                        def.non_enumerable_proto.push(key.to_owned());
                    }
                }
                if let Some(&obj_id) = self.fn_prototype_objects.get(&class_id) {
                    self.mark_non_enumerable(obj_id, key);
                }
                self.note_accessor_defined();
                self.set_fn_prototype_property(class_id, key.to_owned(), accessor)
            }
        }
    }

    /// Runs `new` on the function `fn_id` with arguments already evaluated.
    pub(super) fn construct_function(
        &mut self,
        doc: &mut Document,
        fn_id: usize,
        arg_vals: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        if let Some(name) = self.custom_element_names.get(&fn_id).cloned() {
            return self.construct_custom_element(doc, fn_id, &name, arg_vals, fuel, call_depth);
        }
        // "new" ignores bound this values and prepends arguments from the
        // innermost binding first. Walk the chain without native recursion.
        let mut target_id = fn_id;
        let mut prefixes = Vec::new();
        let mut depth = call_depth;
        while let Some(CallableFn::Bound {
            target, bound_args, ..
        }) = self.functions.get(target_id)
        {
            let next_target = *target;
            let bound = bound_args.clone();
            self.step_fuel(fuel)?;
            depth = depth.saturating_add(1);
            if let Err(violation) = check_limit(
                LimitKind::ScriptCallDepth,
                depth,
                self.limits.max_script_call_depth,
            ) {
                return Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    violation.kind.as_str(),
                    format!("{violation} {}", self.describe_origin()),
                )));
            }
            prefixes.push(bound);
            target_id = next_target;
        }
        let fn_id = target_id;
        let call_depth = depth;
        let arg_vals = if prefixes.is_empty() {
            arg_vals
        } else {
            prefixes
                .into_iter()
                .rev()
                .flatten()
                .chain(arg_vals)
                .collect()
        };
        match self.functions.get(fn_id).cloned() {
            Some(CallableFn::Host(builtin)) => match builtin {
                HostBuiltin::ProxyCall(proxy_id) => self.proxy_construct(
                    doc,
                    fn_id,
                    proxy_id,
                    arg_vals,
                    fuel,
                    call_depth,
                    event_state,
                ),
                HostBuiltin::Url
                | HostBuiltin::UrlSearchParams
                | HostBuiltin::MutationObserver
                | HostBuiltin::Proxy
                | HostBuiltin::Promise
                | HostBuiltin::Error
                | HostBuiltin::NamedError(_)
                | HostBuiltin::Date
                | HostBuiltin::RegExp
                | HostBuiltin::Object
                | HostBuiltin::EventTarget
                | HostBuiltin::Array
                | HostBuiltin::Map
                | HostBuiltin::Set
                | HostBuiltin::WeakMap
                | HostBuiltin::WeakSet
                | HostBuiltin::Event
                | HostBuiltin::CustomEvent
                | HostBuiltin::AbortController
                | HostBuiltin::Image
                | HostBuiltin::XmlHttpRequest
                | HostBuiltin::Intl(_)
                | HostBuiltin::Request
                | HostBuiltin::Headers
                | HostBuiltin::FormData
                | HostBuiltin::NoopObserver
                | HostBuiltin::MessageChannel
                | HostBuiltin::TextEncoder
                | HostBuiltin::TextDecoder
                | HostBuiltin::Binary(_) => {
                    if matches!(
                        builtin,
                        HostBuiltin::Date | HostBuiltin::RegExp | HostBuiltin::Binary(_)
                    ) {
                        self.pending_new_target = Some(fn_id);
                    }
                    self.call_user_fn(doc, fn_id, arg_vals, fuel, call_depth, event_state)
                }
                HostBuiltin::Number | HostBuiltin::GlobalFn("String" | "Boolean" | "Number") => {
                    let value =
                        self.call_user_fn(doc, fn_id, arg_vals, fuel, call_depth, event_state)?;
                    Ok(boxed::boxed(self, value)?)
                }
                other => Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    format!(
                        "builtin function '{other:?}' is not a constructor {}",
                        self.describe_origin()
                    ),
                ))),
            },
            Some(CallableFn::Class(_)) => {
                let next_depth = call_depth.saturating_add(1);
                self.check_call_depth(next_depth)?;
                self.alloc_heap(48)?;
                let inst_id = self.instances.len();
                self.instances.push(InstanceState {
                    class_fn_id: fn_id,
                    fields: Vec::new(),
                    non_enumerable: Vec::new(),
                    base: None,
                });
                let this_val = make_instance_object(inst_id);
                self.pending_new_target = Some(fn_id);
                let ret = self.call_class_constructor(
                    doc,
                    fn_id,
                    this_val.clone(),
                    arg_vals,
                    fuel,
                    call_depth,
                    event_state,
                )?;
                if ret.is_object() {
                    Ok(ret)
                } else {
                    Ok(this_val)
                }
            }
            None | Some(CallableFn::Bound { .. }) => Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                "constructor does not exist",
            ))),
            Some(CallableFn::User { .. }) => {
                self.alloc_heap(48)?;
                let this_val = match self.linked_instance(fn_id)? {
                    Some(linked) => linked,
                    None => {
                        self.constructed.insert(fn_id);
                        let inst_id = self.instances.len();
                        self.instances.push(InstanceState {
                            class_fn_id: fn_id,
                            fields: Vec::new(),
                            non_enumerable: Vec::new(),
                            base: None,
                        });
                        make_instance_object(inst_id)
                    }
                };
                self.pending_new_target = Some(fn_id);
                let ret = self.call_user_fn_with_this(
                    doc,
                    fn_id,
                    arg_vals,
                    Some(this_val.clone()),
                    fuel,
                    call_depth,
                    event_state,
                )?;
                if ret.is_object() {
                    Ok(ret)
                } else {
                    Ok(this_val)
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn call_class_constructor(
        &mut self,
        doc: &mut Document,
        class_fn_id: usize,
        this_val: ScriptValue,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let next_depth = call_depth.saturating_add(1);
        self.check_call_depth(next_depth)?;
        match self.functions.get(class_fn_id).cloned() {
            Some(CallableFn::Class(def)) => {
                if def.super_class.is_none() {
                    self.run_field_init(
                        doc,
                        def.field_init,
                        &this_val,
                        fuel,
                        call_depth,
                        event_state.as_deref_mut(),
                    )?;
                }
                if let Some(ctor_id) = def.constructor {
                    let derived = def.super_class.is_some();
                    if derived {
                        self.constructing_classes.push(class_fn_id);
                        self.constructed_this.push(None);
                    }
                    let result = self.call_user_fn_with_this(
                        doc,
                        ctor_id,
                        args,
                        Some(this_val),
                        fuel,
                        call_depth,
                        event_state,
                    );
                    if derived {
                        self.constructing_classes.pop();
                        // `this` became what the parent constructor returned.
                        if let Some(Some(replaced)) = self.constructed_this.pop() {
                            return result
                                .map(|value| if value.is_object() { value } else { replaced });
                        }
                    }
                    result
                } else if let Some(super_id) = def.super_class {
                    let result = self.call_class_constructor(
                        doc,
                        super_id,
                        this_val.clone(),
                        args,
                        fuel,
                        next_depth,
                        event_state.as_deref_mut(),
                    )?;
                    let this_val = if result.is_object() {
                        result.clone()
                    } else {
                        this_val
                    };
                    self.run_field_init(
                        doc,
                        def.field_init,
                        &this_val,
                        fuel,
                        call_depth,
                        event_state,
                    )?;
                    Ok(result)
                } else {
                    Ok(ScriptValue::Undefined)
                }
            }
            Some(CallableFn::User { .. }) => self.call_user_fn_with_this(
                doc,
                class_fn_id,
                args,
                Some(this_val),
                fuel,
                call_depth,
                event_state,
            ),
            Some(CallableFn::Host(HostBuiltin::Error | HostBuiltin::NamedError(_))) => {
                // `class AppError extends Error { constructor(m) { super(m); } }` keeps the
                // message on the instance, as the `Error` constructor does.
                let instance = match &this_val {
                    ScriptValue::Object(pairs) => host_usize_field(pairs, "__lumen_instance_id"),
                    _ => None,
                };
                let Some(inst_id) = instance else {
                    return Ok(this_val);
                };
                let message = args
                    .first()
                    .filter(|m| !matches!(m, ScriptValue::Undefined))
                    .map(|m| self.coerce_string(m));
                let name = self
                    .instances
                    .get(inst_id)
                    .map(|instance| self.function_name(instance.class_fn_id))
                    .unwrap_or_default();
                let stack = self.error_stack(&name, message.as_deref().unwrap_or_default());
                self.set_instance_field(inst_id, "stack", ScriptValue::String(stack.into()))?;
                if let Some(message) = message {
                    self.set_instance_field(
                        inst_id,
                        "message",
                        ScriptValue::String(message.into()),
                    )?;
                }
                let cause = args
                    .get(1)
                    .and_then(|options| self.object_properties(options))
                    .and_then(|pairs| pairs.iter().find(|(key, _)| key == "cause"))
                    .map(|(_, cause)| cause.clone());
                if let Some(cause) = cause {
                    self.set_instance_field(inst_id, "cause", cause)?;
                }
                Ok(this_val)
            }
            Some(CallableFn::Host(builtin)) => {
                if native_base::holds_contents(builtin) {
                    if matches!(
                        builtin,
                        HostBuiltin::Date | HostBuiltin::RegExp | HostBuiltin::Binary(_)
                    ) {
                        self.pending_new_target = Some(class_fn_id);
                    }
                    let base =
                        self.call_user_fn(doc, class_fn_id, args, fuel, call_depth, event_state)?;
                    // `String`, `Number` and `Boolean` called as functions give a primitive.
                    let base = self.object_from(Some(base))?;
                    self.set_native_base(&this_val, base)?;
                }
                Ok(this_val)
            }
            _ => Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                "superclass is not a constructor",
            ))),
        }
    }

    /// Assigns a class's instance fields on `this_val` by running its field initializer.
    pub(super) fn run_field_init(
        &mut self,
        doc: &mut Document,
        field_init: Option<usize>,
        this_val: &ScriptValue,
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(), EvalAbort> {
        let Some(init_id) = field_init else {
            return Ok(());
        };
        let new_target = self.pending_new_target.take();
        let result = self.call_user_fn_with_this(
            doc,
            init_id,
            Vec::new(),
            Some(this_val.clone()),
            fuel,
            call_depth,
            event_state,
        );
        self.pending_new_target = new_target;
        result.map(|_| ())
    }

    pub(super) fn eval_super_call(
        &mut self,
        doc: &mut Document,
        args: &[CallArg],
        fuel: &mut BudgetCounter,
        call_depth: usize,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let Some(super_id) = self.active_super_class else {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                "'super()' called outside subclass constructor",
            )));
        };
        let arg_vals =
            self.eval_call_args(doc, args, fuel, call_depth, event_state.as_deref_mut())?;
        let this_val = self.lookup_var("this").unwrap_or(ScriptValue::Undefined);
        if let Some(ScriptValue::Function(target)) = self.lookup_var(NEW_TARGET_BINDING) {
            self.pending_new_target = Some(target);
        }
        let returned = self.call_class_constructor(
            doc,
            super_id,
            this_val.clone(),
            arg_vals,
            fuel,
            call_depth,
            event_state.as_deref_mut(),
        )?;
        let this_val = if returned.is_object() && !strict_eq(&returned, &this_val) {
            let frame = self
                .scopes
                .iter()
                .rev()
                .find(|scope| scope.get("this").is_some());
            if let Some(scope) = frame {
                scope.insert("this".into(), returned.clone());
            }
            if let Some(slot) = self.constructed_this.last_mut() {
                *slot = Some(returned.clone());
            }
            returned
        } else {
            this_val
        };
        let field_init = self.constructing_classes.last().and_then(|&class_id| {
            match self.functions.get(class_id) {
                Some(CallableFn::Class(def)) => def.field_init,
                _ => None,
            }
        });
        self.run_field_init(doc, field_init, &this_val, fuel, call_depth, event_state)?;
        Ok(this_val)
    }
}
