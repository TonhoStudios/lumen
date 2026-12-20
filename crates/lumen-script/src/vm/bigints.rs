//! `BigInt` values in expressions, their methods and the `BigInt()` function.

use std::cmp::Ordering;

use super::*;
use crate::bigint::BigIntError;

fn bigint_error(error: BigIntError) -> LumenError {
    record(
        ErrorTier::Medium,
        Subsystem::Script,
        if error == BigIntError::NotANumeral {
            "SCRIPT_SYNTAX_ERROR"
        } else {
            "SCRIPT_RANGE_ERROR"
        },
        error.to_string(),
    )
}

/// Compares a BigInt with another primitive, in either order. `None` when they have no order,
/// as with `NaN` or text that names no integer.
pub(super) fn compare(left: &ScriptValue, right: &ScriptValue) -> Option<Ordering> {
    match (left, right) {
        (ScriptValue::BigInt(a), ScriptValue::BigInt(b)) => Some(a.cmp(b)),
        (ScriptValue::BigInt(a), ScriptValue::String(text)) => {
            BigInt::parse(text).ok().map(|b| (**a).cmp(&b))
        }
        (ScriptValue::BigInt(a), other) => a.compare_f64(other.to_number()),
        (_, ScriptValue::BigInt(_)) => compare(right, left).map(Ordering::reverse),
        _ => None,
    }
}

impl ScriptContext {
    /// `BigInt(value)`.
    pub(super) fn make_bigint(
        &mut self,
        value: Option<&ScriptValue>,
    ) -> Result<ScriptValue, EvalAbort> {
        let made = match value {
            Some(ScriptValue::BigInt(value)) => return Ok(ScriptValue::BigInt(Arc::clone(value))),
            Some(ScriptValue::Number(number)) => BigInt::from_f64(*number),
            Some(ScriptValue::Bool(flag)) => BigInt::from_f64(f64::from(u8::from(*flag))),
            None | Some(ScriptValue::Undefined | ScriptValue::Null | ScriptValue::ArrayHole) => {
                return Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    format!(
                        "Cannot convert {} to a BigInt {}",
                        value.map_or("undefined".to_owned(), ScriptValue::to_js_string),
                        self.describe_origin()
                    ),
                )));
            }
            Some(other) => BigInt::parse(&other.to_js_string()),
        };
        Ok(self.new_bigint(made)?)
    }

    fn new_bigint(&mut self, made: Result<BigInt, BigIntError>) -> Result<ScriptValue, LumenError> {
        let value = made.map_err(bigint_error)?;
        self.ensure_heap_room(value.byte_len())?;
        Ok(ScriptValue::BigInt(Arc::new(value)))
    }

    /// Runs `left op right` where one side is a BigInt. `None` leaves the operation to the
    /// rules all values share: comparisons, and `+` with text.
    pub(super) fn bigint_binary(
        &mut self,
        op: BinaryOp,
        left: &ScriptValue,
        right: &ScriptValue,
    ) -> Result<Option<ScriptValue>, LumenError> {
        match op {
            BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge
            | BinaryOp::Eq
            | BinaryOp::Ne
            | BinaryOp::StrictEq
            | BinaryOp::StrictNe
            | BinaryOp::In
            | BinaryOp::Instanceof => return Ok(None),
            BinaryOp::Add
                if matches!(left, ScriptValue::String(_))
                    || matches!(right, ScriptValue::String(_)) =>
            {
                return Ok(None);
            }
            _ => {}
        }
        let (ScriptValue::BigInt(a), ScriptValue::BigInt(b)) = (left, right) else {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                format!(
                    "Cannot mix BigInt and other types, use explicit conversions {}",
                    self.describe_origin()
                ),
            ));
        };
        let result = match op {
            BinaryOp::Add => a.add(b),
            BinaryOp::Sub => a.sub(b),
            BinaryOp::Mul => a.mul(b),
            BinaryOp::Div => a.div(b),
            BinaryOp::Mod => a.rem(b),
            BinaryOp::Pow => a.pow(b),
            BinaryOp::Shl => a.shl(b),
            BinaryOp::Shr => a.shr(b),
            BinaryOp::BitAnd => Ok(a.bit_and(b)),
            BinaryOp::BitOr => Ok(a.bit_or(b)),
            BinaryOp::BitXor => Ok(a.bit_xor(b)),
            _ => {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    "BigInts have no unsigned right shift, use >> instead",
                ));
            }
        };
        self.new_bigint(result).map(Some)
    }

    pub(super) fn bigint_method(
        &mut self,
        value: Arc<BigInt>,
        method: &str,
        args: &[ScriptValue],
    ) -> Result<(ScriptValue, Option<ScriptValue>), EvalAbort> {
        match method {
            "toString" | "toLocaleString" => {
                let radix = match args.first() {
                    Some(radix)
                        if method == "toString" && !matches!(radix, ScriptValue::Undefined) =>
                    {
                        radix.to_number()
                    }
                    _ => 10.0,
                };
                if !(2.0..=36.0).contains(&radix) {
                    return Err(EvalAbort::Lumen(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_RANGE_ERROR",
                        "toString() radix must be between 2 and 36",
                    )));
                }
                let text = value.to_text(radix as u32);
                self.ensure_heap_room(text.len())?;
                Ok((ScriptValue::String(text.into()), None))
            }
            "valueOf" => Ok((ScriptValue::BigInt(value), None)),
            _ => Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                format!(
                    "unknown BigInt method '{method}' {}",
                    self.describe_origin()
                ),
            ))),
        }
    }
}
