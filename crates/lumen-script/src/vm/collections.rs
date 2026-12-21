//! `Map`, `Set`, `WeakMap`, `WeakSet` and their iterators.
//!
//! The weak collections keep their entries in the same tables as `Map` and `Set`; what tells
//! them apart is the tag of the object that stands for them, which decides their constructor,
//! their methods and that only objects may be their keys.

use super::*;

/// The kind of keyed collection a host object stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Collection {
    Map,
    Set,
    WeakMap,
    WeakSet,
}

/// Where the entries of a collection are: maps and weak maps share one table, sets and weak
/// sets the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum CollectionSlot {
    Map(usize),
    Set(usize),
}

impl CollectionSlot {
    /// The collection a host object stands for, with the kind it is.
    pub(crate) fn of(pairs: &[(String, ScriptValue)]) -> Option<(Collection, Self)> {
        let kind = Collection::from_tag(host_object_tag(pairs)?)?;
        let id = host_usize_field(pairs, kind.id_field())?;
        Some((
            kind,
            if kind.holds_values() {
                Self::Set(id)
            } else {
                Self::Map(id)
            },
        ))
    }
}

impl Collection {
    /// The collection a host object tag names.
    pub(crate) fn from_tag(tag: &str) -> Option<Self> {
        match tag {
            "map" => Some(Self::Map),
            "set" => Some(Self::Set),
            "weak_map" => Some(Self::WeakMap),
            "weak_set" => Some(Self::WeakSet),
            _ => None,
        }
    }

    /// The tag of the host objects that stand for this kind of collection.
    pub(crate) const fn tag(self) -> &'static str {
        match self {
            Self::Map => "map",
            Self::Set => "set",
            Self::WeakMap => "weak_map",
            Self::WeakSet => "weak_set",
        }
    }

    /// The field holding the id of the entries in the context's tables.
    pub(crate) const fn id_field(self) -> &'static str {
        if self.holds_values() {
            "__lumen_set_id"
        } else {
            "__lumen_map_id"
        }
    }

    /// Whether the collection holds values (`Set`, `WeakSet`) rather than key/value entries.
    pub(crate) const fn holds_values(self) -> bool {
        matches!(self, Self::Set | Self::WeakSet)
    }

    pub(crate) const fn is_weak(self) -> bool {
        matches!(self, Self::WeakMap | Self::WeakSet)
    }

    /// Whether `name` is a method of this kind of collection. The weak ones cannot be listed,
    /// counted or cleared.
    pub(crate) fn has_method(self, name: &str) -> bool {
        match self {
            Self::Map => name != "add",
            Self::Set => !matches!(name, "get" | "set"),
            Self::WeakMap => matches!(name, "get" | "set" | "has" | "delete"),
            Self::WeakSet => matches!(name, "add" | "has" | "delete"),
        }
    }

    /// The error for a key a weak collection cannot hold, or `None` when it can hold `key`.
    pub(crate) fn reject_key(self, key: &ScriptValue) -> Option<LumenError> {
        let holdable = key.is_object()
            || matches!(key, ScriptValue::String(text) if crate::symbols::is_symbol(text));
        (self.is_weak() && !holdable).then(|| {
            record(
                ErrorTier::Low,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                if self.holds_values() {
                    "Invalid value used in weak set"
                } else {
                    "Invalid value used as weak map key"
                },
            )
        })
    }
}

impl ScriptContext {
    /// The kind of collection the constructor `fn_id` makes, if it is one of theirs.
    pub(crate) fn collection_constructor(&self, fn_id: usize) -> Option<Collection> {
        let fns = &self.host_fns;
        [
            (fns.map, Collection::Map),
            (fns.set, Collection::Set),
            (fns.weak_map, Collection::WeakMap),
            (fns.weak_set, Collection::WeakSet),
        ]
        .into_iter()
        .find_map(|(id, kind)| (id == fn_id).then_some(kind))
    }

    /// A property a script stored on the collection `slot`.
    pub(crate) fn collection_property(
        &self,
        slot: CollectionSlot,
        name: &str,
    ) -> Option<ScriptValue> {
        self.collection_props
            .get(&slot)?
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    }

    /// Stores the property `name` on the collection `slot`.
    pub(crate) fn set_collection_property(
        &mut self,
        slot: CollectionSlot,
        name: &str,
        value: ScriptValue,
    ) -> Result<(), LumenError> {
        self.alloc_heap(
            estimate_value_bytes(&value)
                .saturating_add(name.len())
                .saturating_add(16),
        )?;
        let props = self.collection_props.entry(slot).or_default();
        match props.iter_mut().find(|(key, _)| key == name) {
            Some((_, held)) => *held = value,
            None => props.push((name.to_owned(), value)),
        }
        Ok(())
    }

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

    /// An iterator object over `items`. `class` names its prototype (`array_iterator`).
    pub(crate) fn iterator_over(&mut self, items: Vec<ScriptValue>, class: &str) -> ScriptValue {
        let id = self.iterator_new(items);
        ScriptValue::Object(
            vec![
                (
                    "__lumen_kind".to_string(),
                    ScriptValue::String("iterator".into()),
                ),
                (
                    "__lumen_iter_id".to_string(),
                    ScriptValue::Number(id as f64),
                ),
                (
                    "__lumen_iter_class".to_string(),
                    ScriptValue::String(class.to_string().into()),
                ),
            ]
            .into(),
        )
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

    /// A new `Map` (or `WeakMap`, for `kind`) of the `[key, value]` entries `items`.
    pub(super) fn construct_map(
        &mut self,
        kind: Collection,
        items: Vec<ScriptValue>,
    ) -> Result<ScriptValue, LumenError> {
        self.alloc_heap(48)?;
        let map_id = self.maps.len();
        self.maps.push(Vec::new());
        for item in items {
            let ScriptValue::Array(pair) = item else {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    "Map iterable entry must be a [key, value] array",
                ));
            };
            let entry = |index: usize| {
                pair.items()
                    .get(index)
                    .map_or(ScriptValue::Undefined, |v| v.array_item_value().clone())
            };
            let key = entry(0);
            if let Some(error) = kind.reject_key(&key) {
                return Err(error);
            }
            self.map_set(map_id, key, entry(1))?;
        }
        Ok(make_collection_object(kind, map_id))
    }

    /// A new `Set` (or `WeakSet`, for `kind`) of `items`.
    pub(super) fn construct_set(
        &mut self,
        kind: Collection,
        items: Vec<ScriptValue>,
    ) -> Result<ScriptValue, LumenError> {
        self.alloc_heap(48)?;
        let set_id = self.sets.len();
        self.sets.push(Vec::new());
        for item in items {
            if let Some(error) = kind.reject_key(&item) {
                return Err(error);
            }
            self.set_add(set_id, item)?;
        }
        Ok(make_collection_object(kind, set_id))
    }
}
