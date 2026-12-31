//! Shared JavaScript arrays.
//!
//! A JavaScript array is a reference: every variable, property, argument and closure that holds
//! the same array sees the same elements, and reading a variable copies only the reference.
//! [`JsArray`] gives `lumen-script` that behaviour while keeping the VM `Send`.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError, Weak};

use lumen_error::{record, ErrorTier, Subsystem};

use crate::ScriptValue;

/// A reference to a JavaScript array's elements, shared by every value that holds it.
#[derive(Clone, Default)]
pub struct JsArray(Arc<ArrayCell>);

/// What scripts see a list as. Only an [`Array`](ArrayKind::Array) is an array for
/// `Array.isArray`, `concat` and `instanceof`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ArrayKind {
    /// An ordinary array.
    #[default]
    Array,
    /// The `arguments` of a function call.
    Arguments,
    /// What `querySelectorAll` and `childNodes` give.
    NodeList,
    /// What `children` and `getElementsByTagName` give.
    HtmlCollection,
    /// The `attributes` of an element.
    NamedNodeMap,
}

/// The elements of an array and its named (non-index) properties, such as `array.extra = 1`
/// or the `index` and `input` of a `RegExp` match.
#[derive(Default)]
struct ArrayCell {
    items: Mutex<Vec<ScriptValue>>,
    named: Mutex<Vec<(String, ScriptValue)>>,
    /// Named properties defined as not enumerable; most arrays have none.
    hidden: Mutex<Vec<String>>,
    /// 1 after `Object.preventExtensions`, 2 after `Object.seal`, 3 after `Object.freeze`.
    restriction: AtomicU8,
    /// `true` after `Object.defineProperty(arr, "length", { writable: false })`.
    length_readonly: AtomicBool,
    kind: ArrayKind,
}

impl JsArray {
    /// Creates a new array that owns `items`.
    #[must_use]
    pub fn new(items: Vec<ScriptValue>) -> Self {
        Self::of_kind(items, ArrayKind::Array)
    }

    /// Creates a list that scripts see as `kind`.
    #[must_use]
    pub fn of_kind(items: Vec<ScriptValue>, kind: ArrayKind) -> Self {
        Self(Arc::new(ArrayCell {
            items: Mutex::new(items),
            named: Mutex::new(Vec::new()),
            hidden: Mutex::new(Vec::new()),
            restriction: AtomicU8::new(0),
            length_readonly: AtomicBool::new(false),
            kind,
        }))
    }

    /// What scripts see this list as.
    #[must_use]
    pub fn kind(&self) -> ArrayKind {
        self.0.kind
    }

    fn named(&self) -> MutexGuard<'_, Vec<(String, ScriptValue)>> {
        self.0.named.lock().unwrap_or_else(|error| {
            let _diagnostic = record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_ARRAY_POISONED",
                "array named-property storage mutex was poisoned",
            );
            self.0.named.clear_poison();
            error.into_inner()
        })
    }

    /// A named (non-index) property of the array.
    #[must_use]
    pub fn named_property(&self, key: &str) -> Option<ScriptValue> {
        self.named()
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
    }

    /// Sets a named property; returns `true` when it is new (the caller charges the heap).
    pub fn set_named_property(&self, key: &str, value: ScriptValue) -> bool {
        let mut named = self.named();
        if let Some((_, slot)) = named.iter_mut().find(|(name, _)| name == key) {
            *slot = value;
            false
        } else {
            named.push((key.to_owned(), value));
            true
        }
    }

    /// Removes a named property; returns `true` when it existed.
    pub fn remove_named_property(&self, key: &str) -> bool {
        let mut named = self.named();
        let before = named.len();
        named.retain(|(name, _)| name != key);
        let removed = named.len() != before;
        if removed {
            self.hidden().retain(|name| name != key);
        }
        removed
    }

    /// How far scripts restricted the array: 1 no additions, 2 sealed, 3 frozen.
    pub(crate) fn restriction(&self) -> u8 {
        self.0.restriction.load(Ordering::Relaxed)
    }

    /// Restricts the array; a restriction is never taken back.
    pub(crate) fn restrict(&self, level: u8) {
        self.0.restriction.fetch_max(level, Ordering::Relaxed);
    }

    /// Whether `length` was marked non-writable via `Object.defineProperty`.
    pub(crate) fn is_length_readonly(&self) -> bool {
        self.0.length_readonly.load(Ordering::Relaxed)
    }

    /// Marks `length` non-writable; this is never undone (array `length` is non-configurable).
    pub(crate) fn set_length_readonly(&self) {
        self.0.length_readonly.store(true, Ordering::Relaxed);
    }

    /// Whether writing `key` is refused: always when frozen, for non-writable `length`, or for new properties when sealed/non-extensible.
    pub(crate) fn is_restricted(&self, key: &str) -> bool {
        if key == "length" && self.is_length_readonly() {
            return true;
        }
        match self.restriction() {
            0 => false,
            3 => true,
            _ => {
                key != "length"
                    && self.named_property(key).is_none()
                    && key
                        .parse::<usize>()
                        .map_or(true, |index| index >= self.len())
            }
        }
    }

    fn hidden(&self) -> MutexGuard<'_, Vec<String>> {
        self.0.hidden.lock().unwrap_or_else(|error| {
            let _diagnostic = record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_ARRAY_POISONED",
                "array hidden-name storage mutex was poisoned",
            );
            self.0.hidden.clear_poison();
            error.into_inner()
        })
    }

    /// Whether `Object.keys` lists the named property `key`.
    pub(crate) fn is_named_enumerable(&self, key: &str) -> bool {
        !self.hidden().iter().any(|name| name == key)
    }

    /// Sets whether `Object.keys` lists the named property `key`.
    pub(crate) fn set_named_enumerable(&self, key: &str, enumerable: bool) {
        let mut hidden = self.hidden();
        hidden.retain(|name| name != key);
        if !enumerable {
            hidden.push(key.to_owned());
        }
    }

    /// The names of the named properties, in creation order.
    #[must_use]
    pub fn named_keys(&self) -> Vec<String> {
        self.named().iter().map(|(name, _)| name.clone()).collect()
    }

    /// Locks the elements for reading or writing.
    ///
    /// Never keep the guard while running script code or while locking another value that may
    /// be this same array: use [`Self::snapshot`] for that.
    pub fn items(&self) -> MutexGuard<'_, Vec<ScriptValue>> {
        self.0.items.lock().unwrap_or_else(|error| {
            let _diagnostic = record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_ARRAY_POISONED",
                "array storage mutex was poisoned",
            );
            self.0.items.clear_poison();
            error.into_inner()
        })
    }

    /// Locks the elements unless they are already locked further up the current traversal,
    /// which means the array contains itself. Recursive walks use this to stop at cycles.
    pub(crate) fn items_unless_cyclic(&self) -> Option<MutexGuard<'_, Vec<ScriptValue>>> {
        match self.0.items.try_lock() {
            Ok(guard) => Some(guard),
            Err(TryLockError::Poisoned(error)) => {
                self.0.items.clear_poison();
                Some(error.into_inner())
            }
            Err(TryLockError::WouldBlock) => None,
        }
    }

    /// Returns a copy of the current elements (nested arrays stay shared).
    #[must_use]
    pub fn snapshot(&self) -> Vec<ScriptValue> {
        self.items().clone()
    }

    /// Returns the number of elements.
    #[must_use]
    pub fn len(&self) -> usize {
        self.items().len()
    }

    /// Returns `true` when the array has no elements.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items().is_empty()
    }

    /// Identifies the storage this array shares with its clones.
    pub(crate) fn identity(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }

    /// Calls `visit` with every element and every named property value. `visit` must not lock
    /// any array.
    pub(crate) fn for_each_value(&self, mut visit: impl FnMut(Option<&str>, &ScriptValue)) {
        for item in self.items().iter() {
            visit(None, item);
        }
        for (name, value) in self.named().iter() {
            visit(Some(name), value);
        }
    }

    /// Returns `true` when both values are the same array (JavaScript identity).
    #[must_use]
    pub fn same_array(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// A handle that does not keep the array alive.
    pub(crate) fn downgrade(&self) -> WeakArray {
        WeakArray(Arc::downgrade(&self.0))
    }

    /// Replaces every element, keeping the array's identity and named properties.
    pub(crate) fn replace_items(&self, items: Vec<ScriptValue>) {
        *self.items() = items;
    }
}

/// An array that is not kept alive by this handle.
#[derive(Clone, Default)]
pub(crate) struct WeakArray(Weak<ArrayCell>);

impl WeakArray {
    /// The array, while something else still holds it.
    pub(crate) fn upgrade(&self) -> Option<JsArray> {
        self.0.upgrade().map(JsArray)
    }
}

impl FromIterator<ScriptValue> for JsArray {
    fn from_iter<I: IntoIterator<Item = ScriptValue>>(iter: I) -> Self {
        Self::new(iter.into_iter().collect())
    }
}

impl From<Vec<ScriptValue>> for JsArray {
    fn from(items: Vec<ScriptValue>) -> Self {
        Self::new(items)
    }
}

/// Compares identity first, then elements. Script equality (`===`) uses identity only; element
/// comparison exists for Rust callers and tests.
impl PartialEq for JsArray {
    fn eq(&self, other: &Self) -> bool {
        if self.same_array(other) {
            return true;
        }
        match (self.items_unless_cyclic(), other.items_unless_cyclic()) {
            (Some(left), Some(right)) => *left == *right,
            _ => false,
        }
    }
}

impl fmt::Debug for JsArray {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.items_unless_cyclic() {
            Some(items) => f.debug_list().entries(items.iter()).finish(),
            None => f.write_str("[cyclic array]"),
        }
    }
}
