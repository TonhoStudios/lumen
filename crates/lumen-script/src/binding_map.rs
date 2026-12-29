//! The variables of one environment, by name, in the order they were declared.
//!
//! Most environments are a function frame or a block with a handful of names, looked up far
//! more often than they are built. A short list scanned in place beats a hash table there:
//! its first [`INLINE`] bindings live inside the environment itself, so building a frame
//! allocates nothing beyond the environment, and the parser shares one string per distinct
//! name so most comparisons are a pointer check. Environments that grow past
//! [`INDEX_THRESHOLD`] names (the global scope, large module scopes) add a hash index.

use std::collections::HashMap;

use crate::fast_hash::FastHashState;
use crate::{JsStr, ScriptValue};

/// How many bindings an environment holds before it indexes them by hash.
const INDEX_THRESHOLD: usize = 16;

/// How many bindings are stored inline, before any separate allocation.
const INLINE: usize = 4;

type Entry = (JsStr, ScriptValue);

/// Bindings in declaration order: the first [`INLINE`] in place, the rest in `spill`.
#[derive(Debug, Default)]
struct Entries {
    inline: [Option<Entry>; INLINE],
    inline_len: usize,
    spill: Vec<Entry>,
}

impl Entries {
    fn len(&self) -> usize {
        self.inline_len + self.spill.len()
    }

    fn get(&self, at: usize) -> Option<&Entry> {
        if at < INLINE {
            self.inline.get(at)?.as_ref()
        } else {
            self.spill.get(at - INLINE)
        }
    }

    fn get_mut(&mut self, at: usize) -> Option<&mut Entry> {
        if at < INLINE {
            self.inline.get_mut(at)?.as_mut()
        } else {
            self.spill.get_mut(at - INLINE)
        }
    }

    fn push(&mut self, entry: Entry) {
        if self.inline_len < INLINE {
            self.inline[self.inline_len] = Some(entry);
            self.inline_len += 1;
        } else {
            self.spill.push(entry);
        }
    }

    fn pop(&mut self) -> Option<Entry> {
        if let Some(entry) = self.spill.pop() {
            return Some(entry);
        }
        if self.inline_len == 0 {
            return None;
        }
        self.inline_len -= 1;
        self.inline[self.inline_len].take()
    }

    /// Removes the entry at `at`, moving the last entry into its place.
    fn swap_remove(&mut self, at: usize) -> Option<Entry> {
        let last = self.pop()?;
        if at == self.len() {
            return Some(last);
        }
        let slot = self.get_mut(at)?;
        Some(std::mem::replace(slot, last))
    }

    fn iter(&self) -> impl Iterator<Item = &Entry> {
        self.inline[..self.inline_len]
            .iter()
            .flatten()
            .chain(self.spill.iter())
    }
}

/// Bindings of one environment: name, value pairs in declaration order.
#[derive(Debug, Default)]
pub(crate) struct BindingMap {
    entries: Entries,
    /// Position of every entry by name, once there are more than [`INDEX_THRESHOLD`].
    index: Option<HashMap<JsStr, usize, FastHashState>>,
}

impl BindingMap {
    /// An empty map with room for `capacity` bindings.
    pub(crate) fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: Entries {
                spill: Vec::with_capacity(capacity.saturating_sub(INLINE)),
                ..Entries::default()
            },
            index: None,
        }
    }

    fn position(&self, name: &str) -> Option<usize> {
        if let Some(index) = &self.index {
            return index.get(name).copied();
        }
        // Two plain loops: chaining the parts costs more than the comparisons.
        let entries = &self.entries;
        for (at, entry) in entries.inline[..entries.inline_len].iter().enumerate() {
            if matches!(entry, Some((key, _)) if crate::text_eq::same_key(key, name)) {
                return Some(at);
            }
        }
        entries
            .spill
            .iter()
            .position(|(key, _)| crate::text_eq::same_key(key, name))
            .map(|at| at + INLINE)
    }

    pub(crate) fn get(&self, name: &str) -> Option<&ScriptValue> {
        let at = self.position(name)?;
        self.entries.get(at).map(|(_, value)| value)
    }

    /// The binding called `name` and its position.
    pub(crate) fn get_slotted(&self, name: &str) -> Option<(usize, &ScriptValue)> {
        let at = self.position(name)?;
        self.entries.get(at).map(|(_, value)| (at, value))
    }

    /// The value at position `at` if the binding there is `name` itself: the same text
    /// allocation, as names shared by one parse are.
    pub(crate) fn value_at(&self, at: usize, name: &str) -> Option<&ScriptValue> {
        let (key, value) = self.entries.get(at)?;
        // Names from another script or from the globals are other allocations of the same text.
        crate::text_eq::same_key(key, name).then_some(value)
    }

    /// [`value_at`](Self::value_at), mutably.
    pub(crate) fn value_at_mut(&mut self, at: usize, name: &str) -> Option<&mut ScriptValue> {
        let (key, value) = self.entries.get_mut(at)?;
        (key.as_ptr() == name.as_ptr() && key.len() == name.len()).then_some(value)
    }

    pub(crate) fn get_mut(&mut self, name: &str) -> Option<&mut ScriptValue> {
        let at = self.position(name)?;
        self.entries.get_mut(at).map(|(_, value)| value)
    }

    pub(crate) fn contains_key(&self, name: &str) -> bool {
        self.position(name).is_some()
    }

    /// Stores `value` under `name`, keeping its place if it was already bound, and returns
    /// the value it replaced.
    pub(crate) fn insert(&mut self, name: JsStr, value: ScriptValue) -> Option<ScriptValue> {
        if let Some((_, held)) = self.position(&name).and_then(|at| self.entries.get_mut(at)) {
            return Some(std::mem::replace(held, value));
        }
        let at = self.entries.len();
        if let Some(index) = &mut self.index {
            index.insert(name.clone(), at);
        }
        self.entries.push((name, value));
        if self.index.is_none() && self.entries.len() > INDEX_THRESHOLD {
            self.build_index();
        }
        None
    }

    /// Removes the binding called `name` and returns its value. The last binding takes its
    /// place.
    pub(crate) fn remove(&mut self, name: &str) -> Option<ScriptValue> {
        let at = self.position(name)?;
        let (_, value) = self.entries.swap_remove(at)?;
        if let Some(index) = &mut self.index {
            index.remove(name);
            if let Some((moved, _)) = self.entries.get(at) {
                index.insert(moved.clone(), at);
            }
        }
        Some(value)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&JsStr, &ScriptValue)> {
        self.entries.iter().map(|(name, value)| (name, value))
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    fn build_index(&mut self) {
        let mut index =
            HashMap::with_capacity_and_hasher(self.entries.len().saturating_mul(2), FastHashState);
        for (at, (name, _)) in self.entries.iter().enumerate() {
            index.insert(name.clone(), at);
        }
        self.index = Some(index);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(value: f64) -> ScriptValue {
        ScriptValue::Number(value)
    }

    #[test]
    fn small_maps_find_replace_and_remove() {
        let mut map = BindingMap::with_capacity(2);
        assert_eq!(map.insert("a".into(), number(1.0)), None);
        assert_eq!(map.insert("b".into(), number(2.0)), None);
        // A different allocation of the same text is the same name.
        assert_eq!(map.get(&String::from("a")), Some(&number(1.0)));
        assert_eq!(map.insert("a".into(), number(3.0)), Some(number(1.0)));
        assert_eq!(map.len(), 2);
        if let Some(value) = map.get_mut("b") {
            *value = number(4.0);
        }
        assert_eq!(map.remove("a"), Some(number(3.0)));
        assert_eq!(map.get("a"), None);
        assert_eq!(map.get("b"), Some(&number(4.0)));
        assert!(!map.contains_key("ab"));
        assert_eq!(map.remove("missing"), None);
    }

    #[test]
    fn large_maps_stay_consistent_after_indexing_and_removal() {
        let mut map = BindingMap::default();
        let names: Vec<String> = (0..100).map(|i| format!("name{i}")).collect();
        for (i, name) in names.iter().enumerate() {
            map.insert(name.as_str().into(), number(i as f64));
        }
        assert!(map.index.is_some());
        for i in (0..100).step_by(3) {
            assert_eq!(map.remove(&names[i]), Some(number(i as f64)));
        }
        for (i, name) in names.iter().enumerate() {
            let expected = (i % 3 != 0).then(|| number(i as f64));
            assert_eq!(map.get(name), expected.as_ref(), "{name}");
        }
        map.insert("name0".into(), number(-1.0));
        assert_eq!(map.get("name0"), Some(&number(-1.0)));
        assert_eq!(map.len(), 67);
    }

    #[test]
    fn maps_past_the_inline_part_move_entries_across_it() {
        let mut map = BindingMap::with_capacity(12);
        for i in 0..12 {
            map.insert(format!("v{i}").into(), number(f64::from(i)));
        }
        assert!(map.index.is_none());
        // Removing an inline entry moves the last spilled one into its place.
        assert_eq!(map.remove("v2"), Some(number(2.0)));
        assert_eq!(map.get_slotted("v11").map(|(at, _)| at), Some(2));
        assert_eq!(map.remove("v11"), Some(number(11.0)));
        assert_eq!(map.remove("v10"), Some(number(10.0)));
        for i in [0, 1, 3, 4, 5, 6, 7, 8, 9] {
            assert_eq!(map.get(&format!("v{i}")), Some(&number(f64::from(i))));
        }
        assert_eq!(map.len(), 9);
        let names: Vec<JsStr> = map.iter().map(|(name, _)| name.clone()).collect();
        for name in names {
            assert!(map.remove(&name).is_some());
        }
        assert_eq!(map.len(), 0);
        map.insert("again".into(), number(1.0));
        assert_eq!(map.get("again"), Some(&number(1.0)));
    }

    #[test]
    fn iteration_follows_declaration_order() {
        let mut map = BindingMap::default();
        for name in ["z", "a", "m"] {
            map.insert(name.into(), ScriptValue::Undefined);
        }
        let order: Vec<&str> = map.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(order, ["z", "a", "m"]);
    }
}
