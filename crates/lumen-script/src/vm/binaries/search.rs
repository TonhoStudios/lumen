//! Search the shared backing bytes, restricted to the requested part of the view.
use super::*;

/// Charge each visited block, including the first. An early match never pays
/// for scanning the rest of a large buffer.
const BLOCK_BYTES: usize = 256;

fn search_range(len: usize, from: Option<f64>, reverse: bool) -> std::ops::Range<usize> {
    let Some(n) = from else { return 0..len };
    let n = if n.is_nan() { 0.0 } else { n.trunc() };
    let at = if n < 0.0 { len as f64 + n } else { n };
    if reverse {
        0..((at + 1.0) as usize).min(len)
    } else {
        (at as usize).min(len)..len
    }
}

impl ScriptContext {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn search_view(
        &mut self,
        doc: &mut Document,
        target: &Binary,
        kind: ElementKind,
        name: &str,
        args: &[ScriptValue],
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let includes = name == "includes";
        let reverse = name == "lastIndexOf";
        let result = |index: Option<usize>| {
            if includes {
                ScriptValue::Bool(index.is_some())
            } else {
                ScriptValue::Number(index.map_or(-1.0, |i| i as f64))
            }
        };
        let invalid = || type_error(self, "Typed array is outside its buffer".into());
        let len = target.len();
        let size = kind.size();
        let start = target.offset();
        let end = len
            .checked_mul(size)
            .and_then(|n| start.checked_add(n))
            .ok_or_else(invalid)?;
        if len == 0 {
            return if end <= target.storage().len() {
                Ok(result(None))
            } else {
                Err(invalid())
            };
        }
        // Coercion can run JavaScript, including writes to the same buffer.
        // Do not hold the storage lock across it.
        let from = match args.get(1) {
            None => None,
            Some(ScriptValue::Number(n)) => Some(*n),
            Some(value) => {
                if end > target.storage().len() {
                    return Err(invalid());
                }
                let value =
                    self.to_primitive(doc, value.clone(), Hint::Number, fuel, depth, event)?;
                if matches!(value, ScriptValue::BigInt(_))
                    || matches!(&value, ScriptValue::String(s) if crate::symbols::is_symbol(s))
                {
                    return Err(type_error(self, "Invalid typed array search offset".into()));
                }
                Some(value.to_number())
            }
        };
        let storage = target.storage();
        let view = storage
            .get(start..end)
            .ok_or_else(|| type_error(self, "Typed array is outside its buffer".into()))?;
        let range = search_range(len, from, reverse);
        let Some(needle) = args.first() else {
            return Ok(result(None));
        };
        if range.is_empty()
            || !matches!(
                (kind.is_bigint(), needle),
                (true, ScriptValue::BigInt(_)) | (false, ScriptValue::Number(_))
            )
        {
            return Ok(result(None));
        }
        // A value that would wrap, round or clamp on assignment cannot match.
        // Compare integer bytes directly, including BigInts, after one round trip.
        let encoded = kind.encode(needle);
        let key = &encoded[..size];
        let nan = includes && matches!(needle, ScriptValue::Number(n) if n.is_nan());
        if !(strict_eq(&kind.decode(key), needle) || nan && kind.is_float()) {
            return Ok(result(None));
        }
        let matches = |bytes: &[u8]| {
            if !kind.is_float() {
                return bytes == key;
            }
            let value = kind.decode(bytes);
            strict_eq(&value, needle)
                || (nan && matches!(value, ScriptValue::Number(n) if n.is_nan()))
        };
        // range is clamped to len and len * size was checked above.
        let mut lo = range.start;
        let mut hi = range.end;
        while lo < hi {
            self.step_fuel(fuel)?;
            let count = (hi - lo).min(BLOCK_BYTES / size);
            let base = if reverse { hi - count } else { lo };
            let block = &view[base * size..(base + count) * size];
            let found = if size == 1 {
                let same = |byte: &u8| *byte == encoded[0];
                if reverse {
                    block.iter().rposition(same)
                } else {
                    block.iter().position(same)
                }
            } else {
                let mut elements = block.chunks_exact(size);
                if reverse {
                    elements.rposition(matches)
                } else {
                    elements.position(matches)
                }
            };
            if let Some(offset) = found {
                return Ok(result(Some(base + offset)));
            }
            if reverse {
                hi -= count;
            } else {
                lo += count;
            }
        }
        Ok(result(None))
    }
}
