//! Shared JavaScript arrays.
//!
//! A JavaScript array is a reference: every variable, property, argument and closure that holds
//! the same array sees the same elements, and reading a variable copies only the reference.
//! [`JsArray`] gives `lumen-script` that behaviour while keeping the VM `Send`.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};

use lumen_error::{record, ErrorTier, Subsystem};

use crate::ScriptValue;

/// A reference to a JavaScript array's elements, shared by every value that holds it.
#[derive(Clone, Default)]
pub struct JsArray(Arc<Mutex<Vec<ScriptValue>>>);

impl JsArray {
    /// Creates a new array that owns `items`.
    #[must_use]
    pub fn new(items: Vec<ScriptValue>) -> Self {
        Self(Arc::new(Mutex::new(items)))
    }

    /// Locks the elements for reading or writing.
    ///
    /// Never keep the guard while running script code or while locking another value that may
    /// be this same array: use [`Self::snapshot`] for that.
    pub fn items(&self) -> MutexGuard<'_, Vec<ScriptValue>> {
        self.0.lock().unwrap_or_else(|error| {
            let _diagnostic = record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_ARRAY_POISONED",
                "array storage mutex was poisoned",
            );
            self.0.clear_poison();
            error.into_inner()
        })
    }

    /// Locks the elements unless they are already locked further up the current traversal,
    /// which means the array contains itself. Recursive walks use this to stop at cycles.
    pub(crate) fn items_unless_cyclic(&self) -> Option<MutexGuard<'_, Vec<ScriptValue>>> {
        match self.0.try_lock() {
            Ok(guard) => Some(guard),
            Err(TryLockError::Poisoned(error)) => {
                self.0.clear_poison();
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

    /// Returns `true` when both values are the same array (JavaScript identity).
    #[must_use]
    pub fn same_array(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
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
