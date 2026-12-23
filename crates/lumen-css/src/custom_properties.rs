//! The custom properties (`--name: value`) an element has.
//!
//! Every element sees the whole set its ancestors declared, but declares few of its own. A
//! page with thousands of them at the root and a CSS-in-JS class with one `--x` on thousands
//! of elements would copy the whole set onto each of those elements. Here an element keeps
//! only what it changed, as a layer over the set of its parent, and the layers are shared.
//! When the chain of layers grows deep, the set is copied once into a new root layer, which
//! keeps lookups short.

use std::collections::HashMap;
use std::sync::Arc;

use crate::types::RegisteredProperty;

/// Layers a lookup walks at most before a new set is copied into one layer.
const MAX_LAYERS: usize = 16;

/// The custom properties of an element, cheap to clone and to share with its descendants.
#[derive(Clone, Default)]
pub struct CustomProperties(Option<Arc<Layer>>);

struct Layer {
    /// What this layer changed: a value, or `None` for a property it removed (`initial`, a
    /// cycle, a `var()` that resolved to nothing).
    own: HashMap<String, Option<String>>,
    parent: Option<Arc<Layer>>,
    /// Layers from the root to this one, this one included.
    depth: usize,
    /// How many properties have a value at this layer.
    len: usize,
}

impl CustomProperties {
    /// The value of the custom property `name`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        let mut layer = self.0.as_deref();
        while let Some(current) = layer {
            if let Some(value) = current.own.get(name) {
                return value.as_deref();
            }
            layer = current.parent.as_deref();
        }
        None
    }

    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// How many custom properties have a value.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.as_ref().map_or(0, |layer| layer.len)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Every property with a value, in no particular order.
    #[must_use]
    pub fn to_map(&self) -> HashMap<String, String> {
        let mut layers = Vec::new();
        let mut layer = self.0.as_deref();
        while let Some(current) = layer {
            layers.push(current);
            layer = current.parent.as_deref();
        }
        let mut map = HashMap::with_capacity(self.len());
        for current in layers.into_iter().rev() {
            for (name, value) in &current.own {
                match value {
                    Some(value) => map.insert(name.clone(), value.clone()),
                    None => map.remove(name),
                };
            }
        }
        map
    }

    /// This set with `changes` applied over it (`None` removes a property).
    #[must_use]
    pub fn with_changes(&self, mut changes: HashMap<String, Option<String>>) -> Self {
        // Rules that match every element (`* { --x: 0 }`) declare again what each element
        // already inherits: such a change changes nothing, and with none left the element
        // shares its parent's set.
        changes.retain(|name, value| self.get(name) != value.as_deref());
        if changes.is_empty() {
            return self.clone();
        }
        let mut len = self.len();
        for (name, value) in &changes {
            match (self.contains(name), value.is_some()) {
                (false, true) => len += 1,
                (true, false) => len -= 1,
                _ => {}
            }
        }
        let depth = self.0.as_ref().map_or(0, |layer| layer.depth);
        if depth >= MAX_LAYERS {
            let mut flat = self.to_map();
            for (name, value) in changes {
                match value {
                    Some(value) => flat.insert(name, value),
                    None => flat.remove(&name),
                };
            }
            return Self::from_map(flat);
        }
        Self(Some(Arc::new(Layer {
            own: changes,
            parent: self.0.clone(),
            depth: depth + 1,
            len,
        })))
    }

    /// A set of `map`'s properties.
    #[must_use]
    pub fn from_map(map: HashMap<String, String>) -> Self {
        if map.is_empty() {
            return Self::default();
        }
        let len = map.len();
        Self(Some(Arc::new(Layer {
            own: map
                .into_iter()
                .map(|(name, value)| (name, Some(value)))
                .collect(),
            parent: None,
            depth: 1,
            len,
        })))
    }

    /// Whether both made the same changes over the same shared set, as an element whose style
    /// is computed again makes over the set of a parent that kept its own.
    fn same_changes_over_same_set(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => {
                let same_parent = match (&a.parent, &b.parent) {
                    (Some(p), Some(q)) => Arc::ptr_eq(p, q),
                    (None, None) => true,
                    _ => false,
                };
                same_parent && a.len == b.len && a.own == b.own
            }
            _ => false,
        }
    }

    /// Whether both are the same shared set, which makes them equal without comparing.
    fn same_set(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }
}

impl PartialEq for CustomProperties {
    fn eq(&self, other: &Self) -> bool {
        self.same_set(other)
            || self.same_changes_over_same_set(other)
            || (self.len() == other.len() && self.to_map() == other.to_map())
    }
}

impl std::fmt::Debug for CustomProperties {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_map().entries(self.to_map()).finish()
    }
}

/// The custom properties the sheets of a page register with `@property`.
#[derive(Debug, Default)]
pub(crate) struct Registered {
    /// The value each has where nothing sets it.
    initial: CustomProperties,
    /// Those that do not inherit.
    own: HashMap<String, Option<String>>,
}

impl Registered {
    /// What `properties` register, at most `most` of them; the last one of a name counts.
    pub(crate) fn new<'r>(
        properties: impl Iterator<Item = &'r RegisteredProperty>,
        most: usize,
    ) -> Self {
        let mut known: HashMap<&str, &RegisteredProperty> = HashMap::new();
        for property in properties {
            if known.len() < most || known.contains_key(property.name.as_str()) {
                known.insert(&property.name, property);
            }
        }
        let mut initial = HashMap::new();
        let mut own = HashMap::new();
        for (name, property) in known {
            if let Some(value) = &property.initial {
                initial.insert(name.to_owned(), value.clone());
            }
            if !property.inherits {
                own.insert(name.to_owned(), property.initial.clone());
            }
        }
        Self {
            initial: CustomProperties::from_map(initial),
            own,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.initial.is_empty() && self.own.is_empty()
    }

    /// How many have a value without any declaration.
    pub(crate) fn len(&self) -> usize {
        self.initial.len()
    }

    /// The value of `name` where nothing sets it.
    pub(crate) fn initial(&self, name: &str) -> Option<&str> {
        self.initial.get(name)
    }

    /// What an element has before its own declarations, when its parent has `parent`.
    fn inherited_from(&self, parent: &CustomProperties) -> CustomProperties {
        let Some(layer) = parent.0.as_deref() else {
            return self.initial.clone();
        };
        // The parent started from a set without values to take back, so only what it changed
        // itself can have some.
        let changes = layer
            .own
            .keys()
            .filter_map(|name| Some((name.clone(), self.own.get(name)?.clone())))
            .collect();
        parent.with_changes(changes)
    }
}

/// Sets already made in one cascade, by the set they were made over and the custom
/// property declarations the element matched. Elements that share both get the same set.
#[derive(Clone, Debug, Default)]
pub(crate) struct CustomMemo {
    made: HashMap<MemoKey, Made>,
    /// The start of the children of an element, by its set, with that set, which keeps its
    /// address from being reused.
    starts: HashMap<usize, (CustomProperties, CustomProperties)>,
}

/// The inherited set and the matched declarations, by identity and in cascade order, each
/// with what decides which one wins (origin, layer and specificity).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct MemoKey {
    inherited: usize,
    declarations: Vec<(usize, u32, u64)>,
}

#[derive(Clone, Debug)]
struct Made {
    /// The set it was made over: holding it keeps its address, part of the key, from being
    /// reused by another set.
    _inherited: CustomProperties,
    /// The names and values of the declarations, to tell them from others that were later
    /// allocated where they had been.
    declared: Vec<(String, String)>,
    made: CustomProperties,
}

/// Sets remembered at most; the memo starts over past it.
const MAX_MEMO: usize = 4_096;

impl CustomMemo {
    /// What an element has before its own declarations, when its parent has `parent`.
    pub(crate) fn start(
        &mut self,
        parent: CustomProperties,
        registered: &Registered,
    ) -> CustomProperties {
        if registered.is_empty() {
            return parent;
        }
        let address = parent
            .0
            .as_ref()
            .map_or(0, |layer| Arc::as_ptr(layer) as usize);
        if let Some((_, start)) = self.starts.get(&address) {
            return start.clone();
        }
        if self.starts.len() >= MAX_MEMO {
            self.starts.clear();
        }
        let start = registered.inherited_from(&parent);
        self.starts.insert(address, (parent, start.clone()));
        start
    }

    pub(crate) fn key(
        inherited: &CustomProperties,
        declarations: Vec<(usize, u32, u64)>,
    ) -> MemoKey {
        MemoKey {
            inherited: inherited
                .0
                .as_ref()
                .map_or(0, |layer| Arc::as_ptr(layer) as usize),
            declarations,
        }
    }

    /// The set made for `key`, if the declarations it was made from had the names and values
    /// `declared` gives, in order.
    pub(crate) fn get<'d>(
        &self,
        key: &MemoKey,
        declared: impl ExactSizeIterator<Item = (&'d str, &'d str)>,
    ) -> Option<CustomProperties> {
        let known = self.made.get(key)?;
        (known.declared.len() == declared.len()
            && known
                .declared
                .iter()
                .zip(declared)
                .all(|((name, value), (now_name, now_value))| {
                    name == now_name && value == now_value
                }))
        .then(|| known.made.clone())
    }

    /// Remembers that `made` is what declarations with the names and values `declared` make
    /// over `inherited`, the set `key` was taken from.
    pub(crate) fn insert(
        &mut self,
        key: MemoKey,
        inherited: CustomProperties,
        declared: Vec<(String, String)>,
        made: CustomProperties,
    ) {
        if self.made.len() >= MAX_MEMO {
            self.made.clear();
        }
        self.made.insert(
            key,
            Made {
                _inherited: inherited,
                declared,
                made,
            },
        );
    }
}

/// Where `var()` finds the value of a custom property.
pub(crate) trait VarLookup {
    fn var(&self, name: &str) -> Option<&str>;
}

impl VarLookup for CustomProperties {
    fn var(&self, name: &str) -> Option<&str> {
        self.get(name)
    }
}

impl VarLookup for HashMap<String, String> {
    fn var(&self, name: &str) -> Option<&str> {
        self.get(name).map(String::as_str)
    }
}

/// The properties an element declares, seen over the set it inherits, while they resolve.
pub(crate) struct Overlay<'a> {
    pub(crate) base: &'a CustomProperties,
    pub(crate) own: &'a HashMap<String, Option<String>>,
}

impl VarLookup for Overlay<'_> {
    fn var(&self, name: &str) -> Option<&str> {
        match self.own.get(name) {
            Some(value) => value.as_deref(),
            None => self.base.get(name),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changes(entries: &[(&str, Option<&str>)]) -> HashMap<String, Option<String>> {
        entries
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.map(str::to_owned)))
            .collect()
    }

    #[test]
    fn layers_read_through_to_what_ancestors_declared() {
        let root = CustomProperties::default()
            .with_changes(changes(&[("--a", Some("1")), ("--b", Some("2"))]));
        let child = root.with_changes(changes(&[("--b", Some("3")), ("--c", Some("4"))]));
        let grandchild = child.with_changes(changes(&[("--a", None)]));
        assert_eq!((root.get("--b"), child.get("--b")), (Some("2"), Some("3")));
        assert_eq!((child.get("--a"), grandchild.get("--a")), (Some("1"), None));
        assert_eq!((root.len(), child.len(), grandchild.len()), (2, 3, 2));
        assert_eq!(grandchild.get("--c"), Some("4"));
        assert_eq!(grandchild.to_map().len(), 2);
    }

    #[test]
    fn deep_chains_are_copied_into_one_layer() {
        let mut set = CustomProperties::default();
        for depth in 0..(MAX_LAYERS * 3) {
            set = set.with_changes(changes(&[(&format!("--v{depth}"), Some("x"))]));
            let layers = set.0.as_ref().map_or(0, |layer| layer.depth);
            assert!(layers <= MAX_LAYERS + 1, "{layers} layers at {depth}");
        }
        assert_eq!(set.len(), MAX_LAYERS * 3);
        assert_eq!(set.get("--v0"), Some("x"));
    }

    #[test]
    fn sets_with_the_same_values_are_equal() {
        let a = CustomProperties::default().with_changes(changes(&[("--a", Some("1"))]));
        let b = CustomProperties::from_map(HashMap::from([("--a".into(), "1".into())]));
        assert_eq!(a, b);
        assert_ne!(a, a.with_changes(changes(&[("--a", Some("2"))])));
        assert_eq!(a.with_changes(HashMap::new()), a);
    }

    #[test]
    fn the_same_changes_over_one_set_compare_equal_and_others_do_not() {
        let parent = CustomProperties::default()
            .with_changes(changes(&[("--a", Some("1")), ("--b", Some("2"))]));
        let one = parent.with_changes(changes(&[("--b", Some("3"))]));
        let again = parent.with_changes(changes(&[("--b", Some("3"))]));
        assert!(!one.same_set(&again));
        assert!(one.same_changes_over_same_set(&again));
        assert_eq!(one, again);
        let other = parent.with_changes(changes(&[("--b", Some("4"))]));
        assert!(!one.same_changes_over_same_set(&other));
        assert_ne!(one, other);
        // Equal values over different sets still compare by value.
        let flat = CustomProperties::from_map(one.to_map());
        assert!(!one.same_changes_over_same_set(&flat));
        assert_eq!(one, flat);
    }

    #[test]
    fn declaring_what_is_inherited_shares_the_parent_set() {
        let parent = CustomProperties::default()
            .with_changes(changes(&[("--a", Some("1")), ("--b", Some("2"))]));
        let same = parent.with_changes(changes(&[("--a", Some("1")), ("--gone", None)]));
        assert!(same.same_set(&parent));
        let changed = parent.with_changes(changes(&[("--a", Some("1")), ("--b", Some("3"))]));
        assert!(!changed.same_set(&parent));
        assert_eq!(changed.0.as_ref().map(|layer| layer.own.len()), Some(1));
    }
}
