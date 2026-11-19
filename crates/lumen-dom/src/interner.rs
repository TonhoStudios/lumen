#![forbid(unsafe_code)]

//! String interner for DOM tag and attribute names.

use std::collections::HashMap;

use lumen_error::{ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind};

/// Compact handle referencing an interned string inside [`StringInterner`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Atom(pub u32);

/// Deduplicates repeated DOM tag and attribute names into [`Atom`] handles.
#[derive(Debug, Clone, Default)]
pub struct StringInterner {
    strings: Vec<String>,
    index: HashMap<String, Atom>,
}

impl StringInterner {
    /// Creates an empty [`StringInterner`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Interns `s` after enforcing `max_bytes`, returning its [`Atom`].
    ///
    /// If `s.len() > max_bytes`, records a `Medium`-tier DOM error and returns `Err`.
    pub fn intern(&mut self, s: &str, max_bytes: usize) -> Result<Atom, LumenError> {
        if let Err(violation) = check_limit(LimitKind::StringBytes, s.len(), max_bytes) {
            return Err(lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Dom,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }

        if let Some(&atom) = self.index.get(s) {
            return Ok(atom);
        }

        let Ok(raw_id) = u32::try_from(self.strings.len()) else {
            return Err(lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Dom,
                "STRING_INTERNER_FULL",
                "string interner capacity exceeded u32::MAX",
            ));
        };

        let atom = Atom(raw_id);
        let owned = s.to_owned();
        self.strings.push(owned.clone());
        self.index.insert(owned, atom);
        Ok(atom)
    }

    /// Resolves `atom` back to its underlying string slice (or `""` if invalid).
    #[must_use]
    pub fn resolve(&self, atom: Atom) -> &str {
        self.strings.get(atom.0 as usize).map_or("", String::as_str)
    }

    /// Looks up an already-interned string without inserting it.
    pub(crate) fn lookup(&self, s: &str) -> Option<Atom> {
        self.index.get(s).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interner_deduplicates_and_resolves_strings() {
        let mut interner = StringInterner::new();
        let a1 = interner.intern("div", 64).expect("intern div");
        let a2 = interner.intern("div", 64).expect("intern div again");
        let b1 = interner.intern("span", 64).expect("intern span");

        assert_eq!(a1, a2);
        assert_ne!(a1, b1);
        assert_eq!(interner.resolve(a1), "div");
        assert_eq!(interner.resolve(b1), "span");
        assert_eq!(interner.lookup("div"), Some(a1));
        assert_eq!(interner.lookup("missing"), None);
    }

    #[test]
    fn interner_rejects_oversized_string_and_logs_medium_error() {
        let log_scope = lumen_error::ScopedThreadLogDir::new_temp("dom_interner_limit");
        let mut interner = StringInterner::new();

        let err = interner
            .intern("oversized-tag-name", 8)
            .expect_err("must reject string over max_bytes");

        assert_eq!(err.tier, ErrorTier::Medium);
        assert_eq!(err.subsystem, Subsystem::Dom);
        assert_eq!(err.code, LimitKind::StringBytes.as_str());

        let log_file = log_scope.path().join("medium.jsonl");
        assert!(log_file.exists());
    }

    #[test]
    fn resolve_invalid_atom_returns_empty_without_panic() {
        let interner = StringInterner::default();
        assert_eq!(interner.resolve(Atom(9999)), "");
    }
}
