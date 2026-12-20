//! The key/value list of a host object value (`window`, events, DOM wrappers, ...), shared
//! between copies of the value until one of them changes it.
//!
//! Host objects are plain values: assigning one copies it, and changing a copy leaves the
//! others alone. Copies used to duplicate the whole list on every variable read; now they
//! share it and only a write copies the list first (`Arc::make_mut`), which keeps the same
//! behavior.

use std::fmt;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use crate::ScriptValue;

type Pairs = Vec<(String, ScriptValue)>;

/// Copy-on-write key/value pairs of a host object.
#[derive(Clone, PartialEq, Default)]
pub struct ObjectPairs(Arc<Pairs>);

impl ObjectPairs {
    /// The pairs as an owned list, copying them only when another value shares them.
    #[must_use]
    pub fn into_vec(self) -> Pairs {
        Arc::try_unwrap(self.0).unwrap_or_else(|shared| (*shared).clone())
    }
}

impl Deref for ObjectPairs {
    type Target = Pairs;

    fn deref(&self) -> &Pairs {
        &self.0
    }
}

impl DerefMut for ObjectPairs {
    fn deref_mut(&mut self) -> &mut Pairs {
        Arc::make_mut(&mut self.0)
    }
}

impl fmt::Debug for ObjectPairs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&*self.0, f)
    }
}

impl From<Pairs> for ObjectPairs {
    fn from(pairs: Pairs) -> Self {
        Self(Arc::new(pairs))
    }
}

impl From<ObjectPairs> for Pairs {
    fn from(pairs: ObjectPairs) -> Self {
        pairs.into_vec()
    }
}

impl FromIterator<(String, ScriptValue)> for ObjectPairs {
    fn from_iter<I: IntoIterator<Item = (String, ScriptValue)>>(iter: I) -> Self {
        Self::from(iter.into_iter().collect::<Pairs>())
    }
}

impl<'a> IntoIterator for &'a ObjectPairs {
    type Item = &'a (String, ScriptValue);
    type IntoIter = std::slice::Iter<'a, (String, ScriptValue)>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl IntoIterator for ObjectPairs {
    type Item = (String, ScriptValue);
    type IntoIter = std::vec::IntoIter<(String, ScriptValue)>;

    fn into_iter(self) -> Self::IntoIter {
        self.into_vec().into_iter()
    }
}

#[cfg(test)]
mod tests {
    use super::ObjectPairs;
    use crate::ScriptValue;

    #[test]
    fn copies_share_until_one_changes() {
        let original = ObjectPairs::from(vec![("a".to_owned(), ScriptValue::Number(1.0))]);
        let mut copy = original.clone();
        assert!(std::sync::Arc::ptr_eq(&original.0, &copy.0));
        copy.push(("b".to_owned(), ScriptValue::Number(2.0)));
        assert_eq!(original.len(), 1);
        assert_eq!(copy.len(), 2);
        assert_eq!(copy.into_vec().len(), 2);
    }
}
