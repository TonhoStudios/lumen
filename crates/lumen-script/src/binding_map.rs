//! The variables of one environment, by name, in the order they were declared.
//!
//! Most environments are a function frame or a block with a handful of names, looked up far
//! more often than they are built. A short vector scanned in place beats a hash table there:
//! building it is one allocation and no hashing, and the parser shares one string per distinct
//! name so most comparisons are a pointer check. Environments that grow past
//! [`INDEX_THRESHOLD`] names (the global scope, large module scopes) add a hash index.

use std::collections::HashMap;

use crate::fast_hash::FastHashState;
use crate::{JsStr, ScriptValue};

/// How many bindings an environment holds before it indexes them by hash.
const INDEX_THRESHOLD: usize = 16;

/// Bindings of one environment: name, value pairs in declaration order.
#[derive(Debug, Default)]
pub(crate) struct BindingMap {
    entries: Vec<(JsStr, ScriptValue)>,
    /// Position of every entry by name, once there are more than [`INDEX_THRESHOLD`].
    index: Option<HashMap<JsStr, usize, FastHashState>>,
}

impl BindingMap {
    /// An empty map with room for `capacity` bindings.
    pub(crate) fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: Vec::with_capacity(capacity),
            index: None,
        }
    }

    fn position(&self, name: &str) -> Option<usize> {
        if let Some(index) = &self.index {
            return index.get(name).copied();
        }
        let ptr = name.as_ptr();
        self.entries.iter().position(|(key, _)| {
            key.len() == name.len() && (key.as_ptr() == ptr || key.as_bytes() == name.as_bytes())
        })
    }

    pub(crate) fn get(&self, name: &str) -> Option<&ScriptValue> {
        self.position(name).map(|at| &self.entries[at].1)
    }

    /// The binding called `name` and its position.
    pub(crate) fn get_slotted(&self, name: &str) -> Option<(usize, &ScriptValue)> {
        self.position(name).map(|at| (at, &self.entries[at].1))
    }

    /// The value at position `at` if the binding there is `name` itself: the same text
    /// allocation, as names shared by one parse are.
    pub(crate) fn value_at(&self, at: usize, name: &str) -> Option<&ScriptValue> {
        let (key, value) = self.entries.get(at)?;
        (key.as_ptr() == name.as_ptr() && key.len() == name.len()).then_some(value)
    }

    /// [`value_at`](Self::value_at), mutably.
    pub(crate) fn value_at_mut(&mut self, at: usize, name: &str) -> Option<&mut ScriptValue> {
        let (key, value) = self.entries.get_mut(at)?;
        (key.as_ptr() == name.as_ptr() && key.len() == name.len()).then_some(value)
    }

    pub(crate) fn get_mut(&mut self, name: &str) -> Option<&mut ScriptValue> {
        self.position(name).map(|at| &mut self.entries[at].1)
    }

    pub(crate) fn contains_key(&self, name: &str) -> bool {
        self.position(name).is_some()
    }

    /// Stores `value` under `name`, keeping its place if it was already bound, and returns
    /// the value it replaced.
    pub(crate) fn insert(&mut self, name: JsStr, value: ScriptValue) -> Option<ScriptValue> {
        if let Some(at) = self.position(&name) {
            return Some(std::mem::replace(&mut self.entries[at].1, value));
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
        let (_, value) = self.entries.swap_remove(at);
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
    fn iteration_follows_declaration_order() {
        let mut map = BindingMap::default();
        for name in ["z", "a", "m"] {
            map.insert(name.into(), ScriptValue::Undefined);
        }
        let order: Vec<&str> = map.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(order, ["z", "a", "m"]);
    }
}
