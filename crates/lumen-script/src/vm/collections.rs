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

/// An entry of a built-in iterator arena.
#[derive(Clone, Debug)]
pub(crate) enum BuiltinIterator {
    /// Values copied when the iterator was made (`Array`, `String`, ...).
    Snapshot {
        items: Vec<ScriptValue>,
        position: usize,
    },
    /// A `Map` or `Set` read as the iterator is stepped, by insertion serial, so entries
    /// added while it runs are visited and entries deleted before they are visited are skipped.
    Collection {
        slot: CollectionSlot,
        projection: CollectionProjection,
        next_serial: u64,
        done: bool,
    },
}

impl BuiltinIterator {
    /// The snapshot values still held, if this is a snapshot iterator.
    pub(crate) fn snapshot_items(&self) -> Option<&Vec<ScriptValue>> {
        match self {
            Self::Snapshot { items, .. } => Some(items),
            Self::Collection { .. } => None,
        }
    }

    /// The `Map` or `Set` a live iterator still reads; `None` once it is exhausted, as the
    /// specification drops the iterator's reference to its collection when it is done.
    pub(crate) fn live_collection(&self) -> Option<CollectionSlot> {
        match self {
            Self::Collection {
                slot, done: false, ..
            } => Some(*slot),
            _ => None,
        }
    }

    /// Drops what an unreachable iterator holds.
    pub(crate) fn release(&mut self) -> bool {
        match self {
            Self::Snapshot { items, .. } if items.capacity() > 0 => {
                *items = Vec::new();
                true
            }
            Self::Collection { done, .. } if !*done => {
                *done = true;
                true
            }
            _ => false,
        }
    }
}

/// Which part of each entry a collection iterator yields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CollectionProjection {
    Keys,
    Values,
    Entries,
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

    /// A property a script stored on the built-in iterator `id`.
    pub(crate) fn iterator_property(&self, id: usize, name: &str) -> Option<ScriptValue> {
        self.iterator_props
            .get(&id)?
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    }

    /// Stores the property `name` on the built-in iterator `id`.
    pub(crate) fn set_iterator_property(
        &mut self,
        id: usize,
        name: &str,
        value: ScriptValue,
    ) -> Result<(), LumenError> {
        self.charge_large_string(&value)?;
        self.alloc_heap(
            estimate_value_bytes(&value)
                .saturating_add(name.len())
                .saturating_add(16),
        )?;
        let props = self.iterator_props.entry(id).or_default();
        match props.iter_mut().find(|(key, _)| key == name) {
            Some((_, held)) => *held = value,
            None => props.push((name.to_owned(), value)),
        }
        Ok(())
    }

    /// Removes a property a script stored on the built-in iterator `id`.
    pub(crate) fn delete_iterator_property(&mut self, id: usize, name: &str) {
        if let Some(props) = self.iterator_props.get_mut(&id) {
            props.retain(|(key, _)| key != name);
        }
    }

    /// Stores the property `name` on the collection `slot`.
    pub(crate) fn set_collection_property(
        &mut self,
        slot: CollectionSlot,
        name: &str,
        value: ScriptValue,
    ) -> Result<(), LumenError> {
        self.charge_large_string(&value)?;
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
        self.maps.get(map_id).map_or(0, |entries| entries.len())
    }

    pub(crate) fn map_set(
        &mut self,
        map_id: usize,
        key: ScriptValue,
        val: ScriptValue,
    ) -> Result<(), LumenError> {
        self.charge_large_string(&key)?;
        self.charge_large_string(&val)?;
        self.alloc_heap(
            estimate_value_bytes(&key)
                .saturating_add(estimate_value_bytes(&val))
                .saturating_add(16),
        )?;
        if let Some(entries) = self.maps.get_mut(map_id) {
            if let Some((_, slot)) = entries.entry_mut(&key) {
                *slot = val;
            } else {
                entries.push_entry((key, val));
                Self::record_serial(&mut self.map_serials, &mut self.map_next_serial, map_id);
            }
        }
        Ok(())
    }

    pub(crate) fn map_get(&self, map_id: usize, key: &ScriptValue) -> ScriptValue {
        self.maps
            .get(map_id)
            .and_then(|entries| entries.find_entry(key))
            .map_or(ScriptValue::Undefined, |(_, v)| v.clone())
    }

    pub(crate) fn map_has(&self, map_id: usize, key: &ScriptValue) -> bool {
        self.maps
            .get(map_id)
            .is_some_and(|entries| entries.position_of(key).is_some())
    }

    pub(crate) fn map_delete(&mut self, map_id: usize, key: &ScriptValue) -> bool {
        let Some(entries) = self.maps.get_mut(map_id) else {
            return false;
        };
        if let Some(idx) = entries.position_of(key) {
            entries.remove_at(idx);
            if let Some(serials) = self.map_serials.get_mut(map_id) {
                if idx < serials.len() {
                    serials.remove(idx);
                }
            }
            true
        } else {
            false
        }
    }

    /// An iterator object over `items`. `class` names its prototype (`array_iterator`).
    pub(crate) fn iterator_over(&mut self, items: Vec<ScriptValue>, class: &str) -> ScriptValue {
        let id = self.iterator_new(items);
        Self::iterator_object(id, class)
    }

    fn iterator_object(id: usize, class: &str) -> ScriptValue {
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
        self.iterators
            .push(BuiltinIterator::Snapshot { items, position: 0 });
        self.iterators.len() - 1
    }

    /// A live iterator object over the `Map` or `Set` `slot`. `class` names its prototype
    /// (`map_iterator`, `set_iterator`).
    pub(crate) fn collection_iterator_over(
        &mut self,
        slot: CollectionSlot,
        projection: CollectionProjection,
        class: &str,
    ) -> ScriptValue {
        self.iterators.push(BuiltinIterator::Collection {
            slot,
            projection,
            next_serial: 0,
            done: false,
        });
        let id = self.iterators.len() - 1;
        Self::iterator_object(id, class)
    }

    /// A live iterator over the `Map` or `Set` `value`, for `for...of`, spread and
    /// destructuring that read the collection directly; `None` when `value` is not one.
    pub(crate) fn live_collection_iterator(&mut self, value: &ScriptValue) -> Option<usize> {
        let ScriptValue::Object(pairs) = value else {
            return None;
        };
        let (kind, slot) = CollectionSlot::of(pairs)?;
        if kind.is_weak() {
            return None;
        }
        self.iterators.push(BuiltinIterator::Collection {
            slot,
            projection: CollectionProjection::Entries,
            next_serial: 0,
            done: false,
        });
        // A Set is iterated by its values, a Map by its [key, value] entries.
        if let (true, Some(BuiltinIterator::Collection { projection, .. })) =
            (kind.holds_values(), self.iterators.last_mut())
        {
            *projection = CollectionProjection::Values;
        }
        Some(self.iterators.len() - 1)
    }

    /// The next value of the built-in iterator `iter_id`; `None` once it is done.
    pub(crate) fn builtin_iterator_next(
        &mut self,
        iter_id: usize,
    ) -> Result<Option<ScriptValue>, LumenError> {
        let (slot, projection, from) = match self.iterators.get_mut(iter_id) {
            Some(BuiltinIterator::Snapshot { items, position }) => {
                let item = items.get(*position).cloned();
                *position = position.saturating_add(1);
                return Ok(item);
            }
            Some(BuiltinIterator::Collection {
                slot,
                projection,
                next_serial,
                done,
            }) => {
                if *done {
                    return Ok(None);
                }
                (*slot, *projection, *next_serial)
            }
            None => return Ok(None),
        };
        let found = match slot {
            CollectionSlot::Map(map_id) => self.map_entry_from_serial(map_id, from),
            CollectionSlot::Set(set_id) => self
                .set_value_from_serial(set_id, from)
                .map(|(serial, value)| (serial, value.clone(), value)),
        };
        let Some((serial, key, value)) = found else {
            // Exhausted: stays done even if entries are added later.
            if let Some(BuiltinIterator::Collection { done, .. }) = self.iterators.get_mut(iter_id)
            {
                *done = true;
            }
            return Ok(None);
        };
        if let Some(BuiltinIterator::Collection { next_serial, .. }) =
            self.iterators.get_mut(iter_id)
        {
            *next_serial = serial.saturating_add(1);
        }
        Ok(Some(match (slot, projection) {
            (CollectionSlot::Map(_), CollectionProjection::Keys) => key,
            (CollectionSlot::Set(_), CollectionProjection::Keys | CollectionProjection::Values)
            | (_, CollectionProjection::Values) => value,
            (_, CollectionProjection::Entries) => {
                self.alloc_heap(
                    estimate_value_bytes(&key)
                        .saturating_add(estimate_value_bytes(&value))
                        .saturating_add(32),
                )?;
                ScriptValue::Array(JsArray::from(vec![key, value]))
            }
        }))
    }

    pub(crate) fn iterator_next(&mut self, iter_id: usize) -> Result<ScriptValue, LumenError> {
        match self.builtin_iterator_next(iter_id)? {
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
        if let Some(serials) = self.map_serials.get_mut(map_id) {
            serials.clear();
        }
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
        self.sets.get(set_id).map_or(0, |entries| entries.len())
    }

    pub(crate) fn set_add(&mut self, set_id: usize, val: ScriptValue) -> Result<(), LumenError> {
        self.charge_large_string(&val)?;
        self.alloc_heap(estimate_value_bytes(&val).saturating_add(16))?;
        if let Some(entries) = self.sets.get_mut(set_id) {
            if entries.position_of(&val).is_none() {
                entries.push_entry(val);
                Self::record_serial(&mut self.set_serials, &mut self.set_next_serial, set_id);
            }
        }
        Ok(())
    }

    pub(crate) fn set_has(&self, set_id: usize, val: &ScriptValue) -> bool {
        self.sets
            .get(set_id)
            .is_some_and(|entries| entries.position_of(val).is_some())
    }

    pub(crate) fn set_delete(&mut self, set_id: usize, val: &ScriptValue) -> bool {
        let Some(entries) = self.sets.get_mut(set_id) else {
            return false;
        };
        if let Some(idx) = entries.position_of(val) {
            entries.remove_at(idx);
            if let Some(serials) = self.set_serials.get_mut(set_id) {
                if idx < serials.len() {
                    serials.remove(idx);
                }
            }
            true
        } else {
            false
        }
    }

    pub(crate) fn set_clear(&mut self, set_id: usize) {
        if let Some(entries) = self.sets.get_mut(set_id) {
            entries.clear();
        }
        if let Some(serials) = self.set_serials.get_mut(set_id) {
            serials.clear();
        }
    }

    pub(crate) fn set_values(&self, set_id: usize) -> Vec<ScriptValue> {
        self.sets
            .get(set_id)
            .map(|entries| entries.to_vec())
            .unwrap_or_default()
    }

    /// Notes that an entry was appended to collection id, giving it the next serial.
    fn record_serial(serials: &mut [Vec<u64>], next: &mut [u64], id: usize) {
        if let (Some(serials), Some(next)) = (serials.get_mut(id), next.get_mut(id)) {
            serials.push(*next);
            *next = next.saturating_add(1);
        }
    }

    /// The position of the first entry of collection id whose insertion serial is at least
    /// from, with that serial. Serials increase with insertion order, so this walks the
    /// entries a live forEach has not visited yet, including ones added while it runs.
    fn position_from_serial(serials: &[Vec<u64>], id: usize, from: u64) -> Option<(usize, u64)> {
        let serials = serials.get(id)?;
        let at = serials.partition_point(|serial| *serial < from);
        serials.get(at).map(|serial| (at, *serial))
    }

    /// The map entry a live forEach visits next: (serial, key, value).
    pub(super) fn map_entry_from_serial(
        &self,
        map_id: usize,
        from: u64,
    ) -> Option<(u64, ScriptValue, ScriptValue)> {
        let (at, serial) = Self::position_from_serial(&self.map_serials, map_id, from)?;
        let (key, value) = self.maps.get(map_id)?.get(at)?;
        Some((serial, key.clone(), value.clone()))
    }

    /// The set value a live forEach visits next: (serial, value).
    pub(super) fn set_value_from_serial(
        &self,
        set_id: usize,
        from: u64,
    ) -> Option<(u64, ScriptValue)> {
        let (at, serial) = Self::position_from_serial(&self.set_serials, set_id, from)?;
        let value = self.sets.get(set_id)?.get(at)?;
        Some((serial, value.clone()))
    }

    /// A new `Map` (or `WeakMap`, for `kind`) of the `[key, value]` entries `items`.
    pub(super) fn construct_map(
        &mut self,
        kind: Collection,
        items: Vec<ScriptValue>,
    ) -> Result<ScriptValue, LumenError> {
        self.alloc_heap(48)?;
        let map_id = self.maps.len();
        self.maps.push(KeyedList::default());
        self.map_serials.push(Vec::new());
        self.map_next_serial.push(0);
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
        self.sets.push(KeyedList::default());
        self.set_serials.push(Vec::new());
        self.set_next_serial.push(0);
        for item in items {
            if let Some(error) = kind.reject_key(&item) {
                return Err(error);
            }
            self.set_add(set_id, item)?;
        }
        Ok(make_collection_object(kind, set_id))
    }
}
