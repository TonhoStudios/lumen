//! Reduction reads each index when it is visited. Only the length is fixed.

use super::*;

impl ScriptContext {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn reduce_indexed(
        &mut self,
        doc: &mut Document,
        method: &str,
        receiver: ScriptValue,
        args: &[ScriptValue],
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let length = match &receiver {
            ScriptValue::Null | ScriptValue::Undefined => {
                return Err(self.reduction_error(
                    method,
                    if matches!(receiver, ScriptValue::Null) {
                        "called on null"
                    } else {
                        "called on undefined"
                    },
                ));
            }
            ScriptValue::Array(a) => a.len(),
            ScriptValue::Binary(view) => view.len(),
            value if value.is_object() => {
                let length = self
                    .read_script_property(
                        doc,
                        value,
                        &ReceiverKey::Named("length"),
                        fuel,
                        depth,
                        event.as_deref_mut(),
                    )?
                    .to_number();
                // ToLength, without allocating storage proportional to an untrusted length.
                length.clamp(0.0, 9_007_199_254_740_991.0) as usize
            }
            _ => 0,
        };
        let Some(&ScriptValue::Function(id)) = args.first() else {
            return Err(self.reduction_error(method, "expects a function"));
        };
        let mut accumulator = args.get(1).cloned();
        for offset in 0..length {
            self.step_fuel(fuel)?;
            let index = if method == "reduceRight" {
                length - 1 - offset
            } else {
                offset
            };
            let item = match &receiver {
                ScriptValue::Array(array) => array
                    .items()
                    .get(index)
                    .filter(|v| !v.is_array_hole())
                    .cloned(),
                ScriptValue::Binary(view) => view.get(index),
                value => {
                    let key = index.to_string();
                    if !self.contains_property(
                        doc,
                        value,
                        &key,
                        fuel,
                        depth,
                        event.as_deref_mut(),
                    )? {
                        continue;
                    }
                    Some(self.read_script_property(
                        doc,
                        value,
                        &ReceiverKey::Named(&key),
                        fuel,
                        depth,
                        event.as_deref_mut(),
                    )?)
                }
            };
            let Some(item) = item else { continue };
            accumulator = Some(match accumulator {
                None => item,
                Some(acc) => self.call_user_fn(
                    doc,
                    id,
                    vec![
                        acc,
                        item,
                        ScriptValue::Number(index as f64),
                        receiver.clone(),
                    ],
                    fuel,
                    depth,
                    event.as_deref_mut(),
                )?,
            });
        }
        accumulator.ok_or_else(|| {
            self.reduction_error(method, "of empty collection with no initial value")
        })
    }

    fn reduction_error(&self, method: &str, reason: &str) -> EvalAbort {
        self.method_type_error(format!("{method} {reason}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_error::ScopedThreadLogDir;

    #[test]
    fn reductions_keep_receiver_identity_and_observe_index_changes() {
        let _logs = ScopedThreadLogDir::new_temp("live_reduce");
        let limits = ResourceLimits::strict_for_tests();
        let mut context = ScriptContext::new(limits);
        let mut doc = Document::new(limits);
        let value = context
            .eval_script(
                &mut doc,
                r#"
            var a = [1,2,3];
            var sum = a.reduce(function(total, n, i, source) {
                if (i === 0) { source[1] = 5; source.push(10); }
                return total + n;
            },0);
            var view = new Uint8Array([1,2,3]);
            var reverse = view.reduceRight(function(total,n,i,source) {
                if (i === 2) source[0] = 9;
                return total * 10 + n;
            },0);
            var borrowed = Array.prototype.reduce.call(view, function(t,n,i,source) {
                return source === view ? t+n : -100;
            },0);
            var sparse = {0:2, 3:5, length:4};
            var result = Array.prototype.reduceRight.call(sparse, function(t,n,i,source) {
                return source === sparse ? t-n : -100;
            });
            [sum,reverse,borrowed,result].join();
        "#,
            )
            .unwrap();
        assert_eq!(value, ScriptValue::String("9,329,14,3".into()));
    }

    #[test]
    fn reductions_reject_invalid_callbacks_and_respect_step_limits() {
        let _logs = ScopedThreadLogDir::new_temp("bounded_reduce");
        let mut limits = ResourceLimits::strict_for_tests();
        limits.max_script_steps = 2000;
        let mut context = ScriptContext::new(limits);
        let mut doc = Document::new(limits);
        for source in [
            "[].reduce(function(a,b){return a+b;})",
            "[1].reduce(null,0)",
            "Array.prototype.reduceRight.call(null, function(){}, 0)",
        ] {
            assert_eq!(
                context.eval_script(&mut doc, source).unwrap_err().code,
                "SCRIPT_TYPE_ERROR"
            );
        }
        let error = context
            .eval_script(
                &mut doc,
                "Array.prototype.reduce.call({length: 1e30},function(){},0)",
            )
            .unwrap_err();
        assert_eq!(error.code, "SCRIPT_STEPS");
    }
}
