//! The text of a JavaScript string value, shared between every copy of the value.
//!
//! Script values are cloned on every variable read, argument pass and property read. With an
//! owned `String` each of those copied the whole text, which made loops over long strings
//! quadratic and spent a third of a large page's script time in the allocator. A `JsStr` is
//! a reference-counted `str`: cloning it only bumps a counter. The text is immutable; code
//! that builds a string builds a `String` and converts it once.

use std::borrow::Borrow;
use std::fmt;
use std::ops::Deref;
use std::sync::{Arc, OnceLock};

/// Immutable, cheaply cloned string text.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct JsStr(Arc<str>);

impl JsStr {
    /// The text as a `&str`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Allocation identity of this shared string text.
    #[must_use]
    pub(crate) fn identity(&self) -> usize {
        Arc::as_ptr(&self.0) as *const u8 as usize
    }

    /// Weak handle to this shared string text for releasing heap accounting once unreferenced.
    #[must_use]
    pub(crate) fn downgrade(&self) -> std::sync::Weak<str> {
        Arc::downgrade(&self.0)
    }

    /// Number of live strong references to this shared string text.
    #[must_use]
    pub(crate) fn strong_count(&self) -> usize {
        Arc::strong_count(&self.0)
    }

    /// The empty string, shared by every empty value.
    #[must_use]
    pub fn empty() -> Self {
        static EMPTY: OnceLock<Arc<str>> = OnceLock::new();
        Self(Arc::clone(EMPTY.get_or_init(|| Arc::from(""))))
    }

    /// A fixed name the interpreter uses on every call (`this`, `arguments`), allocated once
    /// per thread and shared afterwards.
    #[must_use]
    pub fn constant(text: &'static str) -> Self {
        thread_local! {
            static CONSTANTS: std::cell::RefCell<
                std::collections::HashMap<(usize, usize), JsStr, crate::fast_hash::FastHashState>,
            > = std::cell::RefCell::new(std::collections::HashMap::default());
        }
        CONSTANTS.with(|constants| {
            constants
                .borrow_mut()
                .entry((text.as_ptr() as usize, text.len()))
                .or_insert_with(|| Self::from(text))
                .clone()
        })
    }

    /// A variable or property name read from source. While a [`NameTable`] is open (during a
    /// parse) every occurrence of the same name shares one allocation, so environments can
    /// compare names by pointer; otherwise this is a plain new string.
    pub(crate) fn name(text: &str) -> Self {
        NAMES.with(|names| match names.borrow_mut().as_mut() {
            Some(table) => {
                if let Some(known) = table.names.get(text) {
                    return known.clone();
                }
                let name = Self::from(text);
                table.names.insert(name.clone());
                name
            }
            None => Self::from(text),
        })
    }

    /// Whether `self` and `other` share the same text allocation.
    #[must_use]
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

thread_local! {
    static NAMES: std::cell::RefCell<Option<NameTable>> = const { std::cell::RefCell::new(None) };
}

/// The names shared by [`JsStr::name`] during one parse. [`NameTable::open`] returns a guard;
/// the table is dropped with the outermost guard, so names never outlive their parse here.
pub(crate) struct NameTable {
    names: std::collections::HashSet<JsStr, crate::fast_hash::FastHashState>,
    depth: usize,
}

/// Keeps the parse's [`NameTable`] open until dropped.
pub(crate) struct NameTableGuard(());

impl NameTable {
    pub(crate) fn open() -> NameTableGuard {
        NAMES.with(|names| {
            let mut names = names.borrow_mut();
            match names.as_mut() {
                Some(table) => table.depth += 1,
                None => {
                    *names = Some(Self {
                        names: std::collections::HashSet::default(),
                        depth: 1,
                    });
                }
            }
        });
        NameTableGuard(())
    }
}

impl Drop for NameTableGuard {
    fn drop(&mut self) {
        NAMES.with(|names| {
            let mut names = names.borrow_mut();
            if let Some(table) = names.as_mut() {
                table.depth -= 1;
                if table.depth == 0 {
                    *names = None;
                }
            }
        });
    }
}

impl Default for JsStr {
    fn default() -> Self {
        Self::empty()
    }
}

impl Deref for JsStr {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for JsStr {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Borrow<str> for JsStr {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for JsStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&*self.0, f)
    }
}

impl fmt::Display for JsStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&*self.0, f)
    }
}

impl From<String> for JsStr {
    fn from(text: String) -> Self {
        if text.is_empty() {
            return Self::empty();
        }
        Self(Arc::from(text))
    }
}

impl From<&String> for JsStr {
    fn from(text: &String) -> Self {
        Self::from(text.as_str())
    }
}

impl From<&str> for JsStr {
    fn from(text: &str) -> Self {
        if text.is_empty() {
            return Self::empty();
        }
        Self(Arc::from(text))
    }
}

impl From<&JsStr> for JsStr {
    fn from(text: &JsStr) -> Self {
        text.clone()
    }
}

impl From<char> for JsStr {
    fn from(c: char) -> Self {
        Self::from(c.encode_utf8(&mut [0; 4]) as &str)
    }
}

impl From<std::borrow::Cow<'_, str>> for JsStr {
    fn from(text: std::borrow::Cow<'_, str>) -> Self {
        Self::from(text.as_ref())
    }
}

impl From<JsStr> for String {
    fn from(text: JsStr) -> Self {
        text.0.as_ref().to_owned()
    }
}

impl FromIterator<char> for JsStr {
    fn from_iter<I: IntoIterator<Item = char>>(iter: I) -> Self {
        Self::from(iter.into_iter().collect::<String>())
    }
}

impl<'a> FromIterator<&'a char> for JsStr {
    fn from_iter<I: IntoIterator<Item = &'a char>>(iter: I) -> Self {
        Self::from(iter.into_iter().collect::<String>())
    }
}

impl<'a> FromIterator<&'a str> for JsStr {
    fn from_iter<I: IntoIterator<Item = &'a str>>(iter: I) -> Self {
        Self::from(iter.into_iter().collect::<String>())
    }
}

impl FromIterator<String> for JsStr {
    fn from_iter<I: IntoIterator<Item = String>>(iter: I) -> Self {
        Self::from(iter.into_iter().collect::<String>())
    }
}

impl PartialEq<str> for JsStr {
    fn eq(&self, other: &str) -> bool {
        &*self.0 == other
    }
}

impl PartialEq<&str> for JsStr {
    fn eq(&self, other: &&str) -> bool {
        &*self.0 == *other
    }
}

impl PartialEq<String> for JsStr {
    fn eq(&self, other: &String) -> bool {
        &*self.0 == other.as_str()
    }
}

impl PartialEq<JsStr> for str {
    fn eq(&self, other: &JsStr) -> bool {
        self == &*other.0
    }
}

impl PartialEq<JsStr> for &str {
    fn eq(&self, other: &JsStr) -> bool {
        *self == &*other.0
    }
}

impl PartialEq<JsStr> for String {
    fn eq(&self, other: &JsStr) -> bool {
        self.as_str() == &*other.0
    }
}

#[cfg(test)]
mod tests {
    use super::{JsStr, NameTable};

    #[test]
    fn names_are_shared_only_while_a_table_is_open() {
        assert!(!JsStr::name("x").ptr_eq(&JsStr::name("x")));
        let outer = NameTable::open();
        let first = JsStr::name("count");
        {
            let _inner = NameTable::open();
            assert!(first.ptr_eq(&JsStr::name("count")));
        }
        // Closing a nested guard keeps the outer table.
        assert!(first.ptr_eq(&JsStr::name("count")));
        assert!(!first.ptr_eq(&JsStr::name("other")));
        drop(outer);
        assert!(!first.ptr_eq(&JsStr::name("count")));
        assert_eq!(JsStr::name("count"), first);
    }

    #[test]
    fn clones_share_text_and_compare_like_strings() {
        let a = JsStr::from("hello".to_string());
        let b = a.clone();
        assert!(a.ptr_eq(&b));
        assert_eq!(a, "hello");
        assert_eq!(a, String::from("hello"));
        assert_eq!(a.len(), 5);
        assert_eq!(format!("{a} {a:?}"), "hello \"hello\"");
        assert!(JsStr::from("").ptr_eq(&JsStr::default()));
        assert_eq!(String::from(a), "hello");
        assert!(JsStr::constant("this").ptr_eq(&JsStr::constant("this")));
    }
}
