//! A name a script reads or assigns, with a hint of where the last lookup found it.

use std::fmt;
use std::ops::Deref;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::JsStr;

/// The hint value meaning "no hint yet".
const NO_HINT: u32 = u32::MAX;

/// An identifier in the syntax tree. `slot_hint` remembers the position at which the
/// innermost environment held this name on the last lookup; the lookup tries that position
/// first and accepts it only if the entry there carries this very name, so a stale hint costs
/// one comparison and never a wrong binding.
pub(crate) struct Ident {
    name: JsStr,
    slot_hint: AtomicU32,
    /// Distance from the innermost environment (8 bits) and position (24 bits) at which the
    /// last lookup found this name in an enclosing environment.
    outer_hint: AtomicU32,
}

impl Ident {
    pub(crate) fn new(name: JsStr) -> Self {
        Self {
            name,
            slot_hint: AtomicU32::new(NO_HINT),
            outer_hint: AtomicU32::new(NO_HINT),
        }
    }

    pub(crate) fn name(&self) -> &JsStr {
        &self.name
    }

    /// The position the last lookup found this name at in the innermost environment.
    pub(crate) fn slot_hint(&self) -> Option<usize> {
        match self.slot_hint.load(Ordering::Relaxed) {
            NO_HINT => None,
            slot => Some(slot as usize),
        }
    }

    pub(crate) fn remember_slot(&self, slot: usize) {
        if let Ok(slot) = u32::try_from(slot) {
            if slot != NO_HINT {
                self.slot_hint.store(slot, Ordering::Relaxed);
            }
        }
    }

    #[inline]
    pub(crate) fn outer_hint(&self) -> Option<(usize, usize)> {
        match self.outer_hint.load(Ordering::Relaxed) {
            NO_HINT => None,
            hint => Some(((hint >> 24) as usize, (hint & 0x00ff_ffff) as usize)),
        }
    }

    pub(crate) fn remember_outer(&self, depth: usize, slot: usize) {
        if (1..255).contains(&depth) && slot < 0x00ff_ffff {
            let hint = ((depth as u32) << 24) | slot as u32;
            if self.outer_hint.load(Ordering::Relaxed) != hint {
                self.outer_hint.store(hint, Ordering::Relaxed);
            }
        }
    }
}

impl Clone for Ident {
    fn clone(&self) -> Self {
        Self {
            name: self.name.clone(),
            slot_hint: AtomicU32::new(self.slot_hint.load(Ordering::Relaxed)),
            outer_hint: AtomicU32::new(self.outer_hint.load(Ordering::Relaxed)),
        }
    }
}

impl fmt::Debug for Ident {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&*self.name, f)
    }
}

impl Deref for Ident {
    type Target = JsStr;

    fn deref(&self) -> &JsStr {
        &self.name
    }
}

impl From<JsStr> for Ident {
    fn from(name: JsStr) -> Self {
        Self::new(name)
    }
}

impl From<String> for Ident {
    fn from(name: String) -> Self {
        Self::new(name.into())
    }
}

impl From<&str> for Ident {
    fn from(name: &str) -> Self {
        Self::new(name.into())
    }
}

impl fmt::Display for Ident {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&*self.name, f)
    }
}

impl From<Ident> for JsStr {
    fn from(ident: Ident) -> Self {
        ident.name
    }
}

impl PartialEq<str> for Ident {
    fn eq(&self, other: &str) -> bool {
        *self.name == *other
    }
}

impl PartialEq<&str> for Ident {
    fn eq(&self, other: &&str) -> bool {
        *self.name == **other
    }
}
