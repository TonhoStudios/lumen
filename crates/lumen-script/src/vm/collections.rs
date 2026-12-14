//! `Map`, `Set` and their iterators.

use super::*;

impl ScriptContext {
    pub(crate) fn map_len(&self, map_id: usize) -> usize {
        self.maps.get(map_id).map_or(0, Vec::len)
    }

    pub(crate) fn map_set(
        &mut self,
        map_id: usize,
        key: ScriptValue,
        val: ScriptValue,
    ) -> Result<(), LumenError> {
        self.alloc_heap(
            estimate_value_bytes(&key)
                .saturating_add(estimate_value_bytes(&val))
                .saturating_add(16),
        )?;
        if let Some(entries) = self.maps.get_mut(map_id) {
            if let Some((_, slot)) = entries.iter_mut().find(|(k, _)| same_value_zero(k, &key)) {
                *slot = val;
            } else {
                entries.push((key, val));
            }
        }
        Ok(())
    }

    pub(crate) fn map_get(&self, map_id: usize, key: &ScriptValue) -> ScriptValue {
        self.maps
            .get(map_id)
            .and_then(|entries| entries.iter().find(|(k, _)| same_value_zero(k, key)))
            .map_or(ScriptValue::Undefined, |(_, v)| v.clone())
    }

    pub(crate) fn map_has(&self, map_id: usize, key: &ScriptValue) -> bool {
        self.maps
            .get(map_id)
            .is_some_and(|entries| entries.iter().any(|(k, _)| same_value_zero(k, key)))
    }

    pub(crate) fn map_delete(&mut self, map_id: usize, key: &ScriptValue) -> bool {
        let Some(entries) = self.maps.get_mut(map_id) else {
            return false;
        };
        if let Some(idx) = entries.iter().position(|(k, _)| same_value_zero(k, key)) {
            entries.remove(idx);
            true
        } else {
            false
        }
    }

    pub(crate) fn iterator_new(&mut self, items: Vec<ScriptValue>) -> usize {
        self.iterators.push((items, 0));
        self.iterators.len() - 1
    }

    pub(crate) fn iterator_next(&mut self, iter_id: usize) -> Result<ScriptValue, LumenError> {
        let next_item = self.iterators.get_mut(iter_id).and_then(|(items, pos)| {
            let item = items.get(*pos).cloned()?;
            *pos += 1;
            Some(item)
        });
        match next_item {
            Some(v) => self.alloc_plain_object(vec![
                ("value".to_string(), v),
                ("done".to_string(), ScriptValue::Bool(false)),
            ]),
            None => self.alloc_plain_object(vec![
                ("value".to_string(), ScriptValue::Undefined),
                ("done".to_string(), ScriptValue::Bool(true)),
            ]),
        }
    }

    pub(crate) fn map_clear(&mut self, map_id: usize) {
        if let Some(entries) = self.maps.get_mut(map_id) {
            entries.clear();
        }
    }

    pub(crate) fn map_keys(&self, map_id: usize) -> Vec<ScriptValue> {
        self.maps
            .get(map_id)
            .map(|entries| entries.iter().map(|(k, _)| k.clone()).collect())
            .unwrap_or_default()
    }

    pub(crate) fn map_values(&self, map_id: usize) -> Vec<ScriptValue> {
        self.maps
            .get(map_id)
            .map(|entries| entries.iter().map(|(_, v)| v.clone()).collect())
            .unwrap_or_default()
    }

    pub(crate) fn map_entries(&self, map_id: usize) -> Vec<ScriptValue> {
        self.maps
            .get(map_id)
            .map(|entries| {
                entries
                    .iter()
                    .map(|(k, v)| ScriptValue::Array(JsArray::from(vec![k.clone(), v.clone()])))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn set_len(&self, set_id: usize) -> usize {
        self.sets.get(set_id).map_or(0, Vec::len)
    }

    pub(crate) fn set_add(&mut self, set_id: usize, val: ScriptValue) -> Result<(), LumenError> {
        self.alloc_heap(estimate_value_bytes(&val).saturating_add(16))?;
        if let Some(entries) = self.sets.get_mut(set_id) {
            if !entries.iter().any(|v| same_value_zero(v, &val)) {
                entries.push(val);
            }
        }
        Ok(())
    }

    pub(crate) fn set_has(&self, set_id: usize, val: &ScriptValue) -> bool {
        self.sets
            .get(set_id)
            .is_some_and(|entries| entries.iter().any(|v| same_value_zero(v, val)))
    }

    pub(crate) fn set_delete(&mut self, set_id: usize, val: &ScriptValue) -> bool {
        let Some(entries) = self.sets.get_mut(set_id) else {
            return false;
        };
        if let Some(idx) = entries.iter().position(|v| same_value_zero(v, val)) {
            entries.remove(idx);
            true
        } else {
            false
        }
    }

    pub(crate) fn set_clear(&mut self, set_id: usize) {
        if let Some(entries) = self.sets.get_mut(set_id) {
            entries.clear();
        }
    }

    pub(crate) fn set_values(&self, set_id: usize) -> Vec<ScriptValue> {
        self.sets.get(set_id).cloned().unwrap_or_default()
    }

    pub(super) fn construct_map(
        &mut self,
        args: &[ScriptValue],
    ) -> Result<ScriptValue, LumenError> {
        self.alloc_heap(48)?;
        let map_id = self.maps.len();
        self.maps.push(Vec::new());
        if let Some(init) = args.first() {
            if !matches!(init, ScriptValue::Undefined | ScriptValue::Null) {
                let items = self.extract_iterable_items(init)?;
                for item in items {
                    let ScriptValue::Array(pair) = item else {
                        return Err(record(
                            ErrorTier::Medium,
                            Subsystem::Script,
                            "SCRIPT_TYPE_ERROR",
                            "Map iterable entry must be a [key, value] array",
                        ));
                    };
                    let k = pair
                        .items()
                        .first()
                        .cloned()
                        .unwrap_or(ScriptValue::Undefined);
                    let v = pair
                        .items()
                        .get(1)
                        .cloned()
                        .unwrap_or(ScriptValue::Undefined);
                    self.map_set(map_id, k, v)?;
                }
            }
        }
        Ok(make_map_object(map_id))
    }

    pub(super) fn construct_set(
        &mut self,
        args: &[ScriptValue],
    ) -> Result<ScriptValue, LumenError> {
        self.alloc_heap(48)?;
        let set_id = self.sets.len();
        self.sets.push(Vec::new());
        if let Some(init) = args.first() {
            if !matches!(init, ScriptValue::Undefined | ScriptValue::Null) {
                let items = self.extract_iterable_items(init)?;
                for item in items {
                    self.set_add(set_id, item)?;
                }
            }
        }
        Ok(make_set_object(set_id))
    }
}
