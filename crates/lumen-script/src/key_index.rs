//! Lists of keyed entries in insertion order that stay fast to search when they grow.
//!
//! Script objects, maps and sets keep their entries in lists, because most hold a handful and
//! scripts observe the insertion order. A list past [`INDEX_THRESHOLD`] entries that is
//! searched repeatedly gets a hash index beside it, so filling or reading an object with
//! thousands of keys does not take quadratic time.

use std::collections::HashMap;
use std::hash::{BuildHasher, Hash};
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

use crate::fast_hash::FastHashState;
use crate::vm::same_value_zero;
use crate::ScriptValue;

/// Lists up to this length are always scanned.
const INDEX_THRESHOLD: usize = 24;

/// How many scans a long list gets before it is indexed, so that one read of a large object
/// (or code that keeps rewriting the list) does not pay for an index it does not use.
const SCANS_BEFORE_INDEX: u32 = 4;

/// The position recorded for a hash that several keys share: such keys are found by scanning.
const SHARED: u32 = u32::MAX;

/// An entry found by its key.
pub(crate) trait Keyed {
    type Key: ?Sized;

    fn matches(&self, key: &Self::Key) -> bool;

    /// The hash of the entry's key; `None` when the key cannot be indexed.
    fn entry_hash(&self) -> Option<u64>;

    /// The hash of `key`: equal keys have equal hashes, and a key without one is equal to no
    /// key that has one.
    fn key_hash(key: &Self::Key) -> Option<u64>;
}

/// An own property of an object.
impl Keyed for (String, ScriptValue) {
    type Key = str;

    #[inline]
    fn matches(&self, key: &str) -> bool {
        crate::text_eq::same_key(&self.0, key)
    }

    fn entry_hash(&self) -> Option<u64> {
        Self::key_hash(&self.0)
    }

    fn key_hash(key: &str) -> Option<u64> {
        Some(FastHashState.hash_one(key))
    }
}

/// An entry of a `Map`.
impl Keyed for (ScriptValue, ScriptValue) {
    type Key = ScriptValue;

    fn matches(&self, key: &ScriptValue) -> bool {
        same_value_zero(&self.0, key)
    }

    fn entry_hash(&self) -> Option<u64> {
        value_hash(&self.0)
    }

    fn key_hash(key: &ScriptValue) -> Option<u64> {
        value_hash(key)
    }
}

/// An item of a `Set`.
impl Keyed for ScriptValue {
    type Key = ScriptValue;

    fn matches(&self, key: &ScriptValue) -> bool {
        same_value_zero(self, key)
    }

    fn entry_hash(&self) -> Option<u64> {
        value_hash(self)
    }

    fn key_hash(key: &ScriptValue) -> Option<u64> {
        value_hash(key)
    }
}

/// A hash that agrees with [`same_value_zero`]. Values compared by the identity of shared
/// storage have none.
fn value_hash(value: &ScriptValue) -> Option<u64> {
    fn of(kind: u8, key: impl Hash) -> Option<u64> {
        Some(FastHashState.hash_one((kind, key)))
    }
    match value {
        ScriptValue::Undefined => of(0, 0u8),
        ScriptValue::Null => of(1, 0u8),
        ScriptValue::Bool(value) => of(2, u8::from(*value)),
        // `0` and `-0` are the same key, and so are all `NaN`s.
        ScriptValue::Number(value) if *value == 0.0 => of(3, 0u64),
        ScriptValue::Number(value) if value.is_nan() => of(3, f64::NAN.to_bits()),
        ScriptValue::Number(value) => of(3, value.to_bits()),
        ScriptValue::String(text) => of(4, text.as_str()),
        ScriptValue::Element(node) => of(5, node.0),
        ScriptValue::ObjectRef(id) => of(6, *id),
        ScriptValue::Function(id) => of(7, *id),
        ScriptValue::BigInt(_)
        | ScriptValue::Array(_)
        | ScriptValue::Binary(_)
        | ScriptValue::ArrayHole
        | ScriptValue::Object(_) => None,
    }
}

type Positions = HashMap<u64, u32, FastHashState>;

/// Entries in insertion order. It reads as a `Vec`; changing it as one drops the index, while
/// [`push_entry`](Self::push_entry), [`entry_mut`](Self::entry_mut) and
/// [`remove_at`](Self::remove_at) keep it.
#[derive(Debug)]
pub(crate) struct KeyedList<T> {
    entries: Vec<T>,
    index: OnceLock<Box<Positions>>,
    scans: AtomicU32,
}

impl<T> Default for KeyedList<T> {
    fn default() -> Self {
        Self::from(Vec::new())
    }
}

impl<T> From<Vec<T>> for KeyedList<T> {
    fn from(entries: Vec<T>) -> Self {
        Self {
            entries,
            index: OnceLock::new(),
            scans: AtomicU32::new(0),
        }
    }
}

/// A copy starts without an index.
impl<T: Clone> Clone for KeyedList<T> {
    fn clone(&self) -> Self {
        Self::from(self.entries.clone())
    }
}

impl<T> Deref for KeyedList<T> {
    type Target = Vec<T>;

    #[inline]
    fn deref(&self) -> &Vec<T> {
        &self.entries
    }
}

impl<T> DerefMut for KeyedList<T> {
    fn deref_mut(&mut self) -> &mut Vec<T> {
        self.index.take();
        *self.scans.get_mut() = 0;
        &mut self.entries
    }
}

impl<T: Keyed> KeyedList<T> {
    /// The position of the first entry with `key`.
    #[inline]
    pub(crate) fn position_of(&self, key: &T::Key) -> Option<usize> {
        if self.entries.len() <= INDEX_THRESHOLD {
            return self.scan(key);
        }
        self.position_in_long_list(key)
    }

    fn scan(&self, key: &T::Key) -> Option<usize> {
        self.entries.iter().position(|entry| entry.matches(key))
    }

    fn position_in_long_list(&self, key: &T::Key) -> Option<usize> {
        let Some(hash) = T::key_hash(key) else {
            return self.scan(key);
        };
        let index = match self.index.get() {
            Some(index) => index,
            None => {
                if self.scans.fetch_add(1, Ordering::Relaxed) < SCANS_BEFORE_INDEX
                    || self.entries.len() >= SHARED as usize
                {
                    return self.scan(key);
                }
                self.index.get_or_init(|| Box::new(self.build_index()))
            }
        };
        match *index.get(&hash)? {
            SHARED => self.scan(key),
            at => self
                .entries
                .get(at as usize)
                .is_some_and(|entry| entry.matches(key))
                .then_some(at as usize),
        }
    }

    fn build_index(&self) -> Positions {
        let mut index = Positions::with_capacity_and_hasher(self.entries.len(), FastHashState);
        for (at, entry) in self.entries.iter().enumerate() {
            Self::record(&mut index, entry, at);
        }
        index
    }

    fn record(index: &mut Positions, entry: &T, at: usize) {
        if let Some(hash) = entry.entry_hash() {
            let at = u32::try_from(at).unwrap_or(SHARED);
            index
                .entry(hash)
                .and_modify(|held| *held = SHARED)
                .or_insert(at);
        }
    }

    #[inline]
    pub(crate) fn find_entry(&self, key: &T::Key) -> Option<&T> {
        self.entries.get(self.position_of(key)?)
    }

    /// The entry with `key`, to change its value: its key must stay the same.
    pub(crate) fn entry_mut(&mut self, key: &T::Key) -> Option<&mut T> {
        let at = self.position_of(key)?;
        self.entries.get_mut(at)
    }

    /// The entry at a position already looked up: its key must stay the same.
    pub(crate) fn entry_mut_at(&mut self, at: usize) -> Option<&mut T> {
        self.entries.get_mut(at)
    }

    /// Adds an entry whose key the list does not hold yet.
    pub(crate) fn push_entry(&mut self, entry: T) {
        if let Some(index) = self.index.get_mut() {
            Self::record(index, &entry, self.entries.len());
        }
        self.entries.push(entry);
    }

    /// Removes the entry at `at`; the ones after it move up.
    pub(crate) fn remove_at(&mut self, at: usize) -> Option<T> {
        if at >= self.entries.len() {
            return None;
        }
        let removed = self.entries.remove(at);
        if let Some(index) = self.index.get_mut() {
            let removed_at = u32::try_from(at).unwrap_or(SHARED);
            if let Some(hash) = removed.entry_hash() {
                if index.get(&hash) == Some(&removed_at) {
                    index.remove(&hash);
                }
            }
            if at < self.entries.len() {
                for held in index.values_mut() {
                    if *held != SHARED && *held > removed_at {
                        *held -= 1;
                    }
                }
            }
        }
        Some(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(value: f64) -> ScriptValue {
        ScriptValue::Number(value)
    }

    fn check(list: &KeyedList<(String, ScriptValue)>, keys: usize) {
        for i in 0..keys {
            let key = format!("k{i}");
            let expected = list.iter().position(|(name, _)| *name == key);
            assert_eq!(list.position_of(&key), expected, "{key}");
        }
    }

    #[test]
    fn long_lists_agree_with_a_scan_through_every_change() {
        let mut list = KeyedList::default();
        for i in 0..200 {
            let key = format!("k{i}");
            assert_eq!(list.position_of(key.as_str()), None);
            list.push_entry((key, number(f64::from(i))));
        }
        assert!(list.index.get().is_some());
        check(&list, 210);
        for at in [199 - 1, 0, 50, 0, 120] {
            assert!(list.remove_at(at).is_some());
            assert!(list.index.get().is_some());
            check(&list, 210);
        }
        assert!(list.remove_at(1_000).is_none());
        if let Some((_, value)) = list.entry_mut("k60") {
            *value = number(-1.0);
        }
        assert_eq!(list.find_entry("k60").map(|e| &e.1), Some(&number(-1.0)));
        // Changing the list directly forgets the index.
        list.reverse();
        check(&list, 210);
        check(&list, 210);
    }

    #[test]
    fn value_keys_follow_same_value_zero() {
        let mut set: KeyedList<ScriptValue> = KeyedList::default();
        let array = ScriptValue::Array(crate::JsArray::from(vec![number(1.0)]));
        set.push_entry(array.clone());
        set.push_entry(number(f64::NAN));
        set.push_entry(number(0.0));
        set.push_entry(ScriptValue::String("1".into()));
        for i in 1..60 {
            set.push_entry(number(f64::from(i)));
        }
        for _ in 0..10 {
            assert_eq!(set.position_of(&array), Some(0));
            assert_eq!(set.position_of(&number(-f64::NAN)), Some(1));
            assert_eq!(set.position_of(&number(-0.0)), Some(2));
            assert_eq!(set.position_of(&ScriptValue::String("1".into())), Some(3));
            assert_eq!(set.position_of(&number(1.0)), Some(4));
            assert_eq!(set.position_of(&ScriptValue::Undefined), None);
            let other = ScriptValue::Array(crate::JsArray::from(vec![number(1.0)]));
            assert_eq!(set.position_of(&other), None);
        }
        assert!(set.index.get().is_some());
    }
}
