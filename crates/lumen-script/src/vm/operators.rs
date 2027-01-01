//! Binary operators and the `in` test.

use super::*;

impl ScriptContext {
    /// The `in` operator: own and inherited properties, static accessors of functions and
    /// classes, and the members the engine provides for elements and host objects.
    pub(super) fn has_property(&self, doc: &Document, obj: &ScriptValue, key: &str) -> bool {
        let has_member = || {
            !matches!(
                self.get_member_value(doc, obj, key),
                Ok(ScriptValue::Undefined) | Err(_)
            )
        };
        // Every object inherits these from `Object.prototype`.
        let object_prototype_member = matches!(
            key,
            "constructor"
                | "toString"
                | "toLocaleString"
                | "valueOf"
                | "hasOwnProperty"
                | "isPrototypeOf"
                | "propertyIsEnumerable"
                | "__proto__"
        );
        if object_prototype_member
            && matches!(
                obj,
                ScriptValue::Object(_)
                    | ScriptValue::ObjectRef(_)
                    | ScriptValue::Array(_)
                    | ScriptValue::Binary(_)
                    | ScriptValue::Function(_)
                    | ScriptValue::Element(_)
            )
        {
            return true;
        }
        match obj {
            // A class instance has a field even while its value is `undefined` (`field;`).
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("instance") => {
                host_usize_field(pairs, "__lumen_instance_id")
                    .and_then(|id| self.instances.get(id))
                    .is_some_and(|inst| inst.fields.iter().any(|(k, _)| k == key))
                    || has_member()
            }
            ScriptValue::Object(_) | ScriptValue::ObjectRef(_) => {
                self.stored_property(obj, key).is_some()
                    || self.inherited_key_exists(obj, key)
                    || has_member()
            }
            ScriptValue::Array(items) => {
                key == "length"
                    || array_has_key(&items.items(), key)
                    || items.named_property(key).is_some()
                    || self.array_native_method(items, key).is_some()
                    || self
                        .fn_prototype_raw_property(self.array_class(items), key)
                        .is_some()
            }
            ScriptValue::Binary(value) => Self::binary_has_own(value, key) || has_member(),
            ScriptValue::Function(id) => {
                matches!(key, "name" | "length")
                    || (key == "prototype" && self.has_prototype_property(*id))
                    || self.static_member(*id, key).is_some()
                    || has_member()
            }
            ScriptValue::Element(_) => has_member(),
            _ => false,
        }
    }

    pub(super) fn eval_binary(
        &mut self,
        op: BinaryOp,
        left: ScriptValue,
        right: ScriptValue,
    ) -> Result<ScriptValue, LumenError> {
        if matches!(left, ScriptValue::BigInt(_)) || matches!(right, ScriptValue::BigInt(_)) {
            if let Some(result) = self.bigint_binary(op, &left, &right)? {
                return Ok(result);
            }
        }
        match op {
            BinaryOp::Add => {
                if matches!(left, ScriptValue::String(_)) || matches!(right, ScriptValue::String(_))
                {
                    let mut combined = self.coerce_string(&left);
                    let r = self.coerce_string(&right);
                    self.ensure_heap_room(combined.len().saturating_add(r.len()))?;
                    combined.push_str(&r);
                    Ok(ScriptValue::String(combined.into()))
                } else {
                    Ok(ScriptValue::Number(left.to_number() + right.to_number()))
                }
            }
            BinaryOp::Pow => Ok(ScriptValue::Number(
                left.to_number().powf(right.to_number()),
            )),
            BinaryOp::Sub => Ok(ScriptValue::Number(left.to_number() - right.to_number())),
            BinaryOp::Mul => Ok(ScriptValue::Number(left.to_number() * right.to_number())),
            BinaryOp::Div => Ok(ScriptValue::Number(left.to_number() / right.to_number())),
            BinaryOp::Mod => Ok(ScriptValue::Number(left.to_number() % right.to_number())),
            BinaryOp::Shl => {
                let l = js_to_i32(&left);
                let r = js_to_u32(&right) & 0x1f;
                Ok(ScriptValue::Number(f64::from(l.wrapping_shl(r))))
            }
            BinaryOp::Shr => {
                let l = js_to_i32(&left);
                let r = js_to_u32(&right) & 0x1f;
                Ok(ScriptValue::Number(f64::from(l.wrapping_shr(r))))
            }
            BinaryOp::UShr => {
                let l = js_to_u32(&left);
                let r = js_to_u32(&right) & 0x1f;
                Ok(ScriptValue::Number(f64::from(l.wrapping_shr(r))))
            }
            BinaryOp::Lt => Ok(ScriptValue::Bool(compare_lt(&left, &right))),
            BinaryOp::Le => Ok(ScriptValue::Bool(compare_le(&left, &right))),
            BinaryOp::Gt => Ok(ScriptValue::Bool(compare_lt(&right, &left))),
            BinaryOp::Ge => Ok(ScriptValue::Bool(compare_le(&right, &left))),
            BinaryOp::In => {
                let key = left.to_js_string();
                let found = match &right {
                    ScriptValue::Object(_) | ScriptValue::ObjectRef(_) => {
                        self.stored_property(&right, &key).is_some()
                            || self.inherited_key_exists(&right, &key)
                    }
                    ScriptValue::Array(items) => {
                        array_has_key(&items.items(), &key)
                            || items.named_property(&key).is_some()
                            || self.array_native_method(items, &key).is_some()
                            || self
                                .fn_prototype_raw_property(self.array_class(items), &key)
                                .is_some()
                    }
                    ScriptValue::Binary(value) => {
                        Self::binary_has_own(value, &key)
                            || self
                                .fn_prototype_raw_property(self.binary_class(value), &key)
                                .is_some()
                    }
                    _ => false,
                };
                Ok(ScriptValue::Bool(found))
            }
            BinaryOp::StrictEq => Ok(ScriptValue::Bool(strict_eq(&left, &right))),
            BinaryOp::StrictNe => Ok(ScriptValue::Bool(!strict_eq(&left, &right))),
            BinaryOp::Eq => Ok(ScriptValue::Bool(loose_eq(&left, &right))),
            BinaryOp::Ne => Ok(ScriptValue::Bool(!loose_eq(&left, &right))),
            BinaryOp::BitAnd => Ok(ScriptValue::Number(f64::from(
                js_to_i32(&left) & js_to_i32(&right),
            ))),
            BinaryOp::BitXor => Ok(ScriptValue::Number(f64::from(
                js_to_i32(&left) ^ js_to_i32(&right),
            ))),
            BinaryOp::BitOr => Ok(ScriptValue::Number(f64::from(
                js_to_i32(&left) | js_to_i32(&right),
            ))),
            BinaryOp::Instanceof => {
                // A proxy is an instance of what its target is an instance of.
                let mut left = left;
                let mut right = right;
                for side in [&mut left, &mut right] {
                    for _ in 0..8 {
                        match self.proxy_target_handler(side) {
                            Some((target, _)) => *side = target,
                            None => break,
                        }
                    }
                }
                let host_class = match &left {
                    ScriptValue::Object(pairs) => self.host_class(pairs),
                    ScriptValue::Binary(value) => Some(self.binary_prototype_class(value)),
                    _ => None,
                };
                let matched = match (&left, &right) {
                    (
                        ScriptValue::Object(_) | ScriptValue::Binary(_),
                        ScriptValue::Function(fid),
                    ) if host_class.is_some_and(|class| self.class_chain_contains(class, *fid)) => {
                        true
                    }
                    (ScriptValue::Binary(_), ScriptValue::Function(fid)) => {
                        *fid == self.host_fns.object
                    }
                    (ScriptValue::Array(array), ScriptValue::Function(fid))
                        if self.class_chain_contains(self.array_class(array), *fid) =>
                    {
                        true
                    }
                    (ScriptValue::Element(_), ScriptValue::Function(fid)) => {
                        // Expr::Binary answers with the node's prototype chain before this.
                        *fid == self.host_fns.node
                            || *fid == self.host_fns.object
                            || *fid == self.host_fns.event_target
                    }
                    (ScriptValue::Function(fn_id), ScriptValue::Function(fid)) => {
                        *fid == self.host_fns.function
                            || *fid == self.host_fns.object
                            || match self.functions.get(*fn_id) {
                                Some(CallableFn::User { node, .. })
                                    if node.is_async && node.is_generator =>
                                {
                                    *fid == self.host_fns.async_generator_function
                                }
                                Some(CallableFn::User { node, .. }) if node.is_async => {
                                    *fid == self.host_fns.async_function
                                }
                                Some(CallableFn::User { node, .. }) if node.is_generator => {
                                    *fid == self.host_fns.generator_function
                                }
                                _ => false,
                            }
                    }
                    (
                        obj @ (ScriptValue::ObjectRef(_) | ScriptValue::Object(_)),
                        ScriptValue::Function(fid),
                    ) if *fid == self.host_fns.object
                        || self.object_class(obj).is_some_and(|class| {
                            self.class_chain_contains(class, *fid)
                                || self
                                    .fn_prototype_objects
                                    .get(&self.prototype_owner(class))
                                    .is_some_and(|a| {
                                        self.fn_prototype_objects.get(&self.prototype_owner(*fid))
                                            == Some(a)
                                    })
                        }) =>
                    {
                        true
                    }
                    (ScriptValue::ObjectRef(id), ScriptValue::Function(fid)) => {
                        let tag = self
                            .plain_objects
                            .get(*id)
                            .and_then(|pairs| host_object_tag(pairs));
                        match (self.functions.get(*fid), tag) {
                            (Some(CallableFn::Host(builtin)), Some(tag)) => matches!(
                                (builtin, tag),
                                (HostBuiltin::Request, "request")
                                    | (HostBuiltin::Headers, "headers")
                                    | (HostBuiltin::FormData, "form_data")
                                    | (HostBuiltin::Url, "url")
                                    | (HostBuiltin::UrlSearchParams, "search_params")
                                    | (HostBuiltin::Promise, "promise" | "arena_promise")
                                    | (HostBuiltin::Event, "event" | "custom_event")
                                    | (HostBuiltin::CustomEvent, "custom_event")
                                    | (HostBuiltin::AbortController, "abort_controller")
                                    | (HostBuiltin::MutationObserver, "mutation_observer")
                                    | (HostBuiltin::Error | HostBuiltin::NamedError(_), "error")
                            ),
                            _ => false,
                        }
                    }
                    (ScriptValue::Object(pairs), ScriptValue::Function(fid)) => {
                        if *fid == self.host_fns.event_target {
                            matches!(
                                host_object_tag(pairs),
                                Some(
                                    "window"
                                        | "document"
                                        | "abort_signal"
                                        | "media_query_list"
                                        | "performance"
                                )
                            )
                        } else if *fid == self.host_fns.date {
                            host_object_tag(pairs) == Some("date")
                        } else if let Some(kind) = self.collection_constructor(*fid) {
                            host_object_tag(pairs) == Some(kind.tag())
                        } else if let Some(CallableFn::Host(builtin)) = self.functions.get(*fid) {
                            matches!(
                                (builtin, host_object_tag(pairs)),
                                (HostBuiltin::Request, Some("request"))
                                    | (HostBuiltin::Headers, Some("headers"))
                                    | (HostBuiltin::FormData, Some("form_data"))
                                    | (HostBuiltin::Url, Some("url"))
                                    | (HostBuiltin::UrlSearchParams, Some("search_params"))
                                    | (HostBuiltin::Promise, Some("promise" | "arena_promise"))
                                    | (HostBuiltin::Event, Some("event" | "custom_event"))
                                    | (HostBuiltin::CustomEvent, Some("custom_event"))
                                    | (HostBuiltin::AbortController, Some("abort_controller"))
                                    | (HostBuiltin::MutationObserver, Some("mutation_observer"))
                                    | (
                                        HostBuiltin::Error | HostBuiltin::NamedError(_),
                                        Some("error"),
                                    )
                            )
                        } else if let Some(inst_id) = host_usize_field(pairs, "__lumen_instance_id")
                        {
                            self.instances
                                .get(inst_id)
                                .is_some_and(|st| st.class_fn_id == *fid)
                        } else {
                            false
                        }
                    }
                    _ => false,
                };
                Ok(ScriptValue::Bool(matched))
            }
        }
    }
}

fn compare_lt(left: &ScriptValue, right: &ScriptValue) -> bool {
    match (left, right) {
        (ScriptValue::String(a), ScriptValue::String(b)) => a < b,
        (ScriptValue::BigInt(_), _) | (_, ScriptValue::BigInt(_)) => {
            bigints::compare(left, right).is_some_and(std::cmp::Ordering::is_lt)
        }
        _ => left.to_number() < right.to_number(),
    }
}

fn compare_le(left: &ScriptValue, right: &ScriptValue) -> bool {
    match (left, right) {
        (ScriptValue::String(a), ScriptValue::String(b)) => a <= b,
        (ScriptValue::BigInt(_), _) | (_, ScriptValue::BigInt(_)) => {
            bigints::compare(left, right).is_some_and(std::cmp::Ordering::is_le)
        }
        _ => left.to_number() <= right.to_number(),
    }
}

/// A binary operator between two numbers, which needs no conversion; `None` for the operators
/// that are not about numbers.
#[inline]
pub(super) fn number_binary(op: BinaryOp, left: f64, right: f64) -> Option<ScriptValue> {
    let int = |value: f64| f64_to_i32(value);
    let shift = |value: f64| f64_to_i32(value) as u32 & 0x1f;
    let number = match op {
        BinaryOp::Add => left + right,
        BinaryOp::Sub => left - right,
        BinaryOp::Mul => left * right,
        BinaryOp::Div => left / right,
        BinaryOp::Mod => left % right,
        BinaryOp::BitAnd => f64::from(int(left) & int(right)),
        BinaryOp::BitOr => f64::from(int(left) | int(right)),
        BinaryOp::BitXor => f64::from(int(left) ^ int(right)),
        BinaryOp::Shl => f64::from(int(left).wrapping_shl(shift(right))),
        BinaryOp::Shr => f64::from(int(left).wrapping_shr(shift(right))),
        BinaryOp::UShr => f64::from((int(left) as u32).wrapping_shr(shift(right))),
        BinaryOp::Lt => return Some(ScriptValue::Bool(left < right)),
        BinaryOp::Le => return Some(ScriptValue::Bool(left <= right)),
        BinaryOp::Gt => return Some(ScriptValue::Bool(left > right)),
        BinaryOp::Ge => return Some(ScriptValue::Bool(left >= right)),
        BinaryOp::StrictEq | BinaryOp::Eq => return Some(ScriptValue::Bool(left == right)),
        BinaryOp::StrictNe | BinaryOp::Ne => return Some(ScriptValue::Bool(left != right)),
        BinaryOp::Pow | BinaryOp::In | BinaryOp::Instanceof => return None,
    };
    Some(ScriptValue::Number(number))
}

/// `ToInt32` of a number.
#[inline]
pub(super) fn f64_to_i32(value: f64) -> i32 {
    let truncated = value as i32;
    if f64::from(truncated) == value {
        return truncated;
    }
    // Wrapping the integer part keeps its low 32 bits, which is what the conversion asks for.
    if value.abs() < 9_007_199_254_740_992.0 {
        return value as i64 as i32;
    }
    js_to_i32(&ScriptValue::Number(value))
}

pub(crate) fn same_value_zero(left: &ScriptValue, right: &ScriptValue) -> bool {
    if let (ScriptValue::Number(a), ScriptValue::Number(b)) = (left, right) {
        if a.is_nan() && b.is_nan() {
            return true;
        }
        return a == b;
    }
    strict_eq(left, right)
}

pub(super) fn strict_eq(left: &ScriptValue, right: &ScriptValue) -> bool {
    match (left, right) {
        (ScriptValue::Undefined, ScriptValue::Undefined) => true,
        (ScriptValue::Null, ScriptValue::Null) => true,
        (ScriptValue::Bool(a), ScriptValue::Bool(b)) => a == b,
        (ScriptValue::Number(a), ScriptValue::Number(b)) => a == b,
        (ScriptValue::BigInt(a), ScriptValue::BigInt(b)) => a == b,
        (ScriptValue::String(a), ScriptValue::String(b)) => a == b,
        (ScriptValue::Element(a), ScriptValue::Element(b)) => a == b,
        (ScriptValue::Function(a), ScriptValue::Function(b)) => a == b,
        (ScriptValue::ObjectRef(a), ScriptValue::ObjectRef(b)) => a == b,
        (ScriptValue::Array(a), ScriptValue::Array(b)) => a.same_array(b),
        (ScriptValue::Binary(a), ScriptValue::Binary(b)) => a.same(b),
        (ScriptValue::Object(a), ScriptValue::Object(b)) => {
            if a.distinct_identity().is_some() || b.distinct_identity().is_some() {
                let identity = |pairs: &crate::ObjectPairs| {
                    pairs.distinct_identity().cloned().or_else(|| {
                        pairs
                            .iter()
                            .find(|(key, _)| key == "__lumen_identity")
                            .map(|(_, value)| value.clone())
                    })
                };
                host_object_tag(a) == host_object_tag(b)
                    && identity(a).is_some()
                    && identity(a) == identity(b)
            } else {
                host_object_identity_eq(a, b)
            }
        }
        _ => false,
    }
}

fn loose_eq(left: &ScriptValue, right: &ScriptValue) -> bool {
    match (left, right) {
        (
            ScriptValue::Null | ScriptValue::Undefined | ScriptValue::ArrayHole,
            ScriptValue::Null | ScriptValue::Undefined | ScriptValue::ArrayHole,
        ) => true,
        (ScriptValue::Null | ScriptValue::Undefined | ScriptValue::ArrayHole, _)
        | (_, ScriptValue::Null | ScriptValue::Undefined | ScriptValue::ArrayHole) => false,
        (
            ScriptValue::BigInt(_),
            ScriptValue::Number(_) | ScriptValue::String(_) | ScriptValue::Bool(_),
        )
        | (
            ScriptValue::Number(_) | ScriptValue::String(_) | ScriptValue::Bool(_),
            ScriptValue::BigInt(_),
        ) => bigints::compare(left, right).is_some_and(std::cmp::Ordering::is_eq),
        (ScriptValue::Number(_), ScriptValue::String(_))
        | (ScriptValue::String(_), ScriptValue::Number(_))
        | (ScriptValue::Bool(_), _)
        | (_, ScriptValue::Bool(_))
        | (ScriptValue::Array(_), ScriptValue::Number(_))
        | (ScriptValue::Number(_), ScriptValue::Array(_)) => left.to_number() == right.to_number(),
        (ScriptValue::Array(_), ScriptValue::String(text))
        | (ScriptValue::String(text), ScriptValue::Array(_)) => {
            let array = if matches!(left, ScriptValue::Array(_)) {
                left
            } else {
                right
            };
            array.to_js_string() == *text
        }
        _ => strict_eq(left, right),
    }
}

pub(super) fn assign_op_to_binary(op: AssignOp) -> BinaryOp {
    match op {
        AssignOp::AddAssign => BinaryOp::Add,
        AssignOp::SubAssign => BinaryOp::Sub,
        AssignOp::MulAssign => BinaryOp::Mul,
        AssignOp::PowAssign => BinaryOp::Pow,
        AssignOp::DivAssign => BinaryOp::Div,
        AssignOp::ModAssign => BinaryOp::Mod,
        AssignOp::BitAndAssign => BinaryOp::BitAnd,
        AssignOp::BitXorAssign => BinaryOp::BitXor,
        AssignOp::BitOrAssign => BinaryOp::BitOr,
        AssignOp::ShlAssign => BinaryOp::Shl,
        AssignOp::ShrAssign => BinaryOp::Shr,
        AssignOp::UShrAssign => BinaryOp::UShr,
        AssignOp::Assign | AssignOp::AndAssign | AssignOp::OrAssign | AssignOp::NullishAssign => {
            BinaryOp::Add
        }
    }
}

pub(super) fn js_to_u32(val: &ScriptValue) -> u32 {
    let n = val.to_number();
    if !n.is_finite() || n == 0.0 {
        return 0;
    }
    n.trunc().rem_euclid(4_294_967_296.0) as u32
}

pub(super) fn js_to_i32(val: &ScriptValue) -> i32 {
    js_to_u32(val) as i32
}

pub(super) fn array_has_key(items: &[ScriptValue], key: &str) -> bool {
    key == "length"
        || key
            .parse::<usize>()
            .ok()
            .and_then(|index| items.get(index))
            .is_some_and(|value| !value.is_array_hole())
}
