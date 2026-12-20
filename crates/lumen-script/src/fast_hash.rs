//! A fast, non-cryptographic hasher for the interpreter's hottest tables (the bindings of
//! lexical environments), where the standard SipHash dominated variable lookups.
//!
//! The mixing step is the multiply-rotate scheme of the Rust compiler's `FxHasher`; each
//! process starts from its own random state so that hash values differ between runs. It is
//! not resistant to deliberately colliding keys: a page could slow down only its own script
//! with crafted variable names, which its step and heap budgets still bound.

use std::hash::{BuildHasher, Hasher};
use std::sync::OnceLock;

const MULTIPLIER: u64 = 0x517c_c1b7_2722_0a95;

/// Builds [`FastHasher`]s seeded with this process's random state.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct FastHashState;

impl BuildHasher for FastHashState {
    type Hasher = FastHasher;

    fn build_hasher(&self) -> FastHasher {
        FastHasher {
            hash: process_seed(),
        }
    }
}

/// A random value fixed for the lifetime of the process.
fn process_seed() -> u64 {
    static SEED: OnceLock<u64> = OnceLock::new();
    *SEED.get_or_init(|| {
        let state = std::collections::hash_map::RandomState::new();
        state.hash_one(0x6c75_6d65_6e5f_7631_u64)
    })
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct FastHasher {
    hash: u64,
}

impl FastHasher {
    #[inline]
    fn add(&mut self, word: u64) {
        self.hash = (self.hash.rotate_left(5) ^ word).wrapping_mul(MULTIPLIER);
    }
}

impl Hasher for FastHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let (words, rest) = bytes.as_chunks::<8>();
        for word in words {
            self.add(u64::from_le_bytes(*word));
        }
        if !rest.is_empty() {
            let mut word = [0u8; 8];
            word[..rest.len()].copy_from_slice(rest);
            self.add(u64::from_le_bytes(word) ^ ((rest.len() as u64) << 59));
        }
    }

    #[inline]
    fn write_u8(&mut self, value: u8) {
        self.add(u64::from(value));
    }

    #[inline]
    fn write_u32(&mut self, value: u32) {
        self.add(u64::from(value));
    }

    #[inline]
    fn write_u64(&mut self, value: u64) {
        self.add(value);
    }

    #[inline]
    fn write_usize(&mut self, value: usize) {
        self.add(value as u64);
    }

    #[inline]
    fn finish(&self) -> u64 {
        // A final avalanche so that the low bits the table indexes by depend on every byte.
        let mut h = self.hash;
        h ^= h >> 33;
        h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
        h ^= h >> 33;
        h
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn equal_keys_hash_alike_and_close_keys_do_not() {
        let state = FastHashState;
        assert_eq!(state.hash_one("counter"), state.hash_one("counter"));
        assert_ne!(state.hash_one("counter"), state.hash_one("counted"));
        assert_ne!(state.hash_one("a"), state.hash_one("a\0"));
        assert_ne!(state.hash_one(""), state.hash_one("\0"));
    }

    #[test]
    fn tables_keyed_by_names_work() {
        let mut table: HashMap<String, usize, FastHashState> = HashMap::default();
        for i in 0..1_000 {
            table.insert(format!("name{i}"), i);
        }
        assert!((0..1_000).all(|i| table.get(&format!("name{i}")) == Some(&i)));
        assert_eq!(table.get("name1000"), None);
    }
}
