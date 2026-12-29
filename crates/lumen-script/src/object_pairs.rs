//! The key/value list of a host object value, shared between copies of the value until one
//! of them changes it.
//!
//! Host objects are plain values: assigning one copies it, and changing a copy leaves the
//! others alone.

use std::fmt;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use crate::ScriptValue;

type Pairs = Vec<(String, ScriptValue)>;

#[derive(Clone)]
enum Storage {
    List(Pairs),
    /// A computed style that shares the serialized properties of another, with an identity
    /// of its own. The base is always a plain list.
    Distinct {
        base: Arc<Storage>,
        identity: (String, ScriptValue),
    },
}

impl Storage {
    fn pairs(&self) -> &Pairs {
        static EMPTY: Pairs = Vec::new();
        match self {
            Self::List(pairs) => pairs,
            Self::Distinct { base, .. } => match &**base {
                Self::List(pairs) => pairs,
                Self::Distinct { .. } => &EMPTY,
            },
        }
    }
}

/// Copy-on-write key/value pairs of a host object.
#[derive(Clone)]
pub struct ObjectPairs(Arc<Storage>);

impl Default for ObjectPairs {
    fn default() -> Self {
        Self::from(Vec::new())
    }
}

impl PartialEq for ObjectPairs {
    fn eq(&self, other: &Self) -> bool {
        let left: &Pairs = self;
        let right: &Pairs = other;
        if left.len() != right.len() {
            return false;
        }
        if self.distinct_identity().is_none() && other.distinct_identity().is_none() {
            return left == right;
        }
        left.iter()
            .zip(right.iter())
            .enumerate()
            .all(|(index, (a, b))| {
                let a = match &*self.0 {
                    Storage::Distinct { identity, .. } if index == 1 => identity,
                    _ => a,
                };
                let b = match &*other.0 {
                    Storage::Distinct { identity, .. } if index == 1 => identity,
                    _ => b,
                };
                a == b
            })
    }
}

impl ObjectPairs {
    /// The pairs as an owned list, copying them only when another value shares them.
    #[must_use]
    pub fn into_vec(self) -> Pairs {
        match Arc::try_unwrap(self.0) {
            Ok(Storage::List(pairs)) => pairs,
            Ok(Storage::Distinct { base, identity }) => Self::materialize(base.pairs(), identity),
            Err(shared) => match &*shared {
                Storage::List(pairs) => pairs.clone(),
                Storage::Distinct { base, identity } => {
                    Self::materialize(base.pairs(), identity.clone())
                }
            },
        }
    }

    fn materialize(base: &Pairs, identity: (String, ScriptValue)) -> Pairs {
        let mut pairs = base.clone();
        if let Some(slot) = pairs.get_mut(1) {
            *slot = identity;
        }
        pairs
    }

    /// Shares a computed style's properties while giving the result a distinct identity.
    pub(crate) fn distinct(&self) -> Self {
        let base = match &*self.0 {
            Storage::List(_) => Arc::clone(&self.0),
            Storage::Distinct { base, .. } => Arc::clone(base),
        };
        Self(Arc::new(Storage::Distinct {
            base,
            identity: crate::dom_api::new_identity(),
        }))
    }

    pub(crate) fn distinct_identity(&self) -> Option<&ScriptValue> {
        match &*self.0 {
            Storage::Distinct { identity, .. } => Some(&identity.1),
            Storage::List(_) => None,
        }
    }
}

impl Deref for ObjectPairs {
    type Target = Pairs;

    #[inline]
    fn deref(&self) -> &Pairs {
        self.0.pairs()
    }
}

impl DerefMut for ObjectPairs {
    fn deref_mut(&mut self) -> &mut Pairs {
        if let Storage::Distinct { base, identity } = &*self.0 {
            let pairs = Self::materialize(base.pairs(), identity.clone());
            self.0 = Arc::new(Storage::List(pairs));
        }
        match Arc::make_mut(&mut self.0) {
            Storage::List(pairs) => pairs,
            Storage::Distinct { .. } => unreachable!("distinct object pairs were materialized"),
        }
    }
}

impl fmt::Debug for ObjectPairs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Storage::Distinct { base, identity } = &*self.0 {
            fmt::Debug::fmt(&Self::materialize(base.pairs(), identity.clone()), f)
        } else {
            fmt::Debug::fmt(self.0.pairs(), f)
        }
    }
}

impl From<Pairs> for ObjectPairs {
    fn from(pairs: Pairs) -> Self {
        Self(Arc::new(Storage::List(pairs)))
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
        self.0.pairs().iter()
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
