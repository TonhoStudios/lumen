//! Character-indexed string access with a cache of char-to-byte checkpoints.

use super::*;

const STRING_CACHE_MIN_BYTES: usize = 128;

const STRING_CACHE_SLOTS: usize = 8;

const STRING_CHECKPOINT_STRIDE: usize = 64;

#[derive(Debug, Clone, Default)]
pub(super) struct StringIndexCache {
    entries: Vec<StringIndexEntry>,
    next_slot: usize,
}

#[derive(Debug, Clone)]
struct StringIndexEntry {
    byte_len: usize,
    sample_hash: u64,
    is_ascii: bool,
    char_len: usize,
    checkpoints: Vec<u32>,
}

fn hash_string_sample(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325 ^ (bytes.len() as u64);
    let len = bytes.len();
    let ranges = [
        0..len.min(32),
        (len / 2).saturating_sub(16)..((len / 2) + 16).min(len),
        len.saturating_sub(32)..len,
    ];
    for r in ranges {
        // Every range is a whole number of words: only strings past the cache minimum are hashed.
        for word in bytes[r].as_chunks::<8>().0 {
            h = (h.rotate_left(5) ^ u64::from_le_bytes(*word)).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }
    h
}

impl StringIndexCache {
    fn get_or_build(&mut self, s: &str) -> &StringIndexEntry {
        let bytes = s.as_bytes();
        let byte_len = bytes.len();
        let sample_hash = hash_string_sample(bytes);
        if let Some(pos) = self
            .entries
            .iter()
            .position(|e| e.byte_len == byte_len && e.sample_hash == sample_hash)
        {
            if pos > 0 {
                self.entries.swap(0, pos);
            }
            return &self.entries[0];
        }

        let is_ascii = s.is_ascii();
        let (char_len, checkpoints) = if is_ascii {
            (byte_len, Vec::new())
        } else {
            let mut count = 0usize;
            let mut cps = Vec::with_capacity(byte_len / STRING_CHECKPOINT_STRIDE + 1);
            for (i, &b) in bytes.iter().enumerate() {
                if (b & 0xC0) != 0x80 {
                    if count.is_multiple_of(STRING_CHECKPOINT_STRIDE) {
                        if let Ok(off) = u32::try_from(i) {
                            cps.push(off);
                        }
                    }
                    count += 1;
                }
            }
            (count, cps)
        };
        let entry = StringIndexEntry {
            byte_len,
            sample_hash,
            is_ascii,
            char_len,
            checkpoints,
        };
        if self.entries.len() < STRING_CACHE_SLOTS {
            self.entries.push(entry);
            let idx = self.entries.len() - 1;
            &self.entries[idx]
        } else {
            let slot = self.next_slot % STRING_CACHE_SLOTS;
            self.next_slot = self.next_slot.wrapping_add(1);
            self.entries[slot] = entry;
            &self.entries[slot]
        }
    }
}

impl ScriptContext {
    pub(super) fn str_is_ascii_cached(&self, s: &str) -> bool {
        if s.len() < STRING_CACHE_MIN_BYTES {
            return s.is_ascii();
        }
        self.string_cache.borrow_mut().get_or_build(s).is_ascii
    }

    pub(super) fn str_char_len_cached(&self, s: &str) -> usize {
        if s.len() < STRING_CACHE_MIN_BYTES {
            return str_char_len(s);
        }
        self.string_cache.borrow_mut().get_or_build(s).char_len
    }

    pub(super) fn str_char_at_cached(&self, s: &str, idx: usize) -> Option<char> {
        if s.len() < STRING_CACHE_MIN_BYTES {
            return str_char_at(s, idx);
        }
        let mut cache = self.string_cache.borrow_mut();
        let entry = cache.get_or_build(s);
        if entry.is_ascii {
            return s.as_bytes().get(idx).copied().map(char::from);
        }
        if idx >= entry.char_len {
            return None;
        }
        let cp_idx = idx / STRING_CHECKPOINT_STRIDE;
        let base_byte = entry
            .checkpoints
            .get(cp_idx)
            .copied()
            .map_or(0, |v| v as usize)
            .min(s.len());
        let rem = idx - cp_idx * STRING_CHECKPOINT_STRIDE;
        let rel = utf8_byte_offset_of_char(&s[base_byte..], rem);
        s.get(base_byte + rel..)?.chars().next()
    }

    pub(super) fn str_slice_chars_cached(&self, s: &str, lo: usize, hi: usize) -> String {
        if lo >= hi {
            return String::new();
        }
        if s.len() < STRING_CACHE_MIN_BYTES {
            return str_slice_chars(s, lo, hi);
        }
        let mut cache = self.string_cache.borrow_mut();
        let entry = cache.get_or_build(s);
        if entry.is_ascii {
            return s.get(lo..hi.min(s.len())).unwrap_or("").to_string();
        }
        if lo >= entry.char_len {
            return String::new();
        }
        let clamped_hi = hi.min(entry.char_len);
        let cp_lo = lo / STRING_CHECKPOINT_STRIDE;
        let base_lo = entry
            .checkpoints
            .get(cp_lo)
            .copied()
            .map_or(0, |v| v as usize)
            .min(s.len());
        let byte_lo = base_lo
            + utf8_byte_offset_of_char(&s[base_lo..], lo - cp_lo * STRING_CHECKPOINT_STRIDE);

        let cp_hi = clamped_hi / STRING_CHECKPOINT_STRIDE;
        let base_hi = entry
            .checkpoints
            .get(cp_hi)
            .copied()
            .map_or(0, |v| v as usize)
            .min(s.len());
        let byte_hi = if base_hi >= byte_lo {
            base_hi
                + utf8_byte_offset_of_char(
                    &s[base_hi..],
                    clamped_hi - cp_hi * STRING_CHECKPOINT_STRIDE,
                )
        } else {
            byte_lo + utf8_byte_offset_of_char(&s[byte_lo..], clamped_hi - lo)
        };
        if byte_lo <= byte_hi && s.is_char_boundary(byte_lo) && s.is_char_boundary(byte_hi) {
            s[byte_lo..byte_hi].to_string()
        } else {
            str_slice_chars(s, lo, hi)
        }
    }
}

/// Returns the byte offset of the `char_idx`-th UTF-8 character in `s`, or `s.len()` if
/// `char_idx` is at or past the end.
fn utf8_byte_offset_of_char(s: &str, char_idx: usize) -> usize {
    if s.is_ascii() {
        return char_idx.min(s.len());
    }
    let bytes = s.as_bytes();
    let mut seen = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if (b & 0xC0) != 0x80 {
            if seen == char_idx {
                return i;
            }
            seen += 1;
        }
    }
    bytes.len()
}

/// Returns the UTF-8 character length of `s`, using O(1) byte length for ASCII strings.
fn str_char_len(s: &str) -> usize {
    if s.is_ascii() {
        s.len()
    } else {
        s.as_bytes().iter().filter(|&&b| (b & 0xC0) != 0x80).count()
    }
}

/// Returns the `idx`-th Unicode scalar value in `s`, using O(1) indexing for ASCII strings.
fn str_char_at(s: &str, idx: usize) -> Option<char> {
    if s.is_ascii() {
        s.as_bytes().get(idx).copied().map(char::from)
    } else {
        let byte_pos = utf8_byte_offset_of_char(s, idx);
        s.get(byte_pos..)?.chars().next()
    }
}

/// Slices `s` by character indices `[lo..hi)`, using O(1) byte slicing for ASCII strings.
fn str_slice_chars(s: &str, lo: usize, hi: usize) -> String {
    if lo >= hi {
        return String::new();
    }
    if s.is_ascii() {
        s.get(lo..hi.min(s.len())).unwrap_or("").to_string()
    } else {
        let byte_lo = utf8_byte_offset_of_char(s, lo);
        if byte_lo >= s.len() {
            return String::new();
        }
        let rel_hi = utf8_byte_offset_of_char(&s[byte_lo..], hi - lo);
        s[byte_lo..byte_lo + rel_hi].to_string()
    }
}

pub(super) fn str_index_of(s: &str, needle: &str, from: usize) -> f64 {
    if s.is_ascii() && needle.is_ascii() {
        if from > s.len() {
            return if needle.is_empty() {
                s.len() as f64
            } else {
                -1.0
            };
        }
        return s[from..]
            .find(needle)
            .map_or(-1.0, |pos| (from + pos) as f64);
    }
    let byte_start = s.char_indices().nth(from).map_or(s.len(), |(idx, _)| idx);
    let hay = &s[byte_start..];
    hay.find(needle).map_or(-1.0, |byte_pos| {
        (from + hay[..byte_pos].chars().count()) as f64
    })
}

pub(super) fn str_last_index_of(s: &str, needle: &str) -> f64 {
    if s.is_ascii() && needle.is_ascii() {
        return s.rfind(needle).map_or(-1.0, |pos| pos as f64);
    }
    s.rfind(needle)
        .map_or(-1.0, |byte_pos| s[..byte_pos].chars().count() as f64)
}

pub(super) fn resolve_slice_index(raw: isize, len: isize) -> usize {
    if raw < 0 {
        (len + raw).max(0) as usize
    } else {
        raw.min(len) as usize
    }
}
