//! `ArrayBuffer`, typed arrays and `DataView`: values that read and write shared bytes.
//!
//! A [`Binary`] is a reference, like [`JsArray`]: copies of it are the same object. A typed array
//! or `DataView` points into the bytes of its buffer, so a write through one view is visible
//! through all the others, with the rounding and wrapping its element type has.

use std::fmt;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use crate::array::JsArray;
use crate::bigint::BigInt;
use crate::scope::HeapReleaseSink;
use crate::ScriptValue;

/// The element type of a typed array or of a `DataView` access.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ElementKind {
    Int8,
    Uint8,
    Uint8Clamped,
    Int16,
    Uint16,
    Int32,
    Uint32,
    Float32,
    Float64,
    BigInt64,
    BigUint64,
}

impl ElementKind {
    pub(crate) const ALL: [Self; 11] = [
        Self::Int8,
        Self::Uint8,
        Self::Uint8Clamped,
        Self::Int16,
        Self::Uint16,
        Self::Int32,
        Self::Uint32,
        Self::Float32,
        Self::Float64,
        Self::BigInt64,
        Self::BigUint64,
    ];

    /// Bytes one element takes.
    pub(crate) const fn size(self) -> usize {
        match self {
            Self::Int8 | Self::Uint8 | Self::Uint8Clamped => 1,
            Self::Int16 | Self::Uint16 => 2,
            Self::Int32 | Self::Uint32 | Self::Float32 => 4,
            Self::Float64 | Self::BigInt64 | Self::BigUint64 => 8,
        }
    }

    pub(crate) const fn class_name(self) -> &'static str {
        match self {
            Self::Int8 => "Int8Array",
            Self::Uint8 => "Uint8Array",
            Self::Uint8Clamped => "Uint8ClampedArray",
            Self::Int16 => "Int16Array",
            Self::Uint16 => "Uint16Array",
            Self::Int32 => "Int32Array",
            Self::Uint32 => "Uint32Array",
            Self::Float32 => "Float32Array",
            Self::Float64 => "Float64Array",
            Self::BigInt64 => "BigInt64Array",
            Self::BigUint64 => "BigUint64Array",
        }
    }

    pub(crate) const fn is_bigint(self) -> bool {
        matches!(self, Self::BigInt64 | Self::BigUint64)
    }

    pub(crate) const fn is_float(self) -> bool {
        matches!(self, Self::Float32 | Self::Float64)
    }

    /// The type a `DataView` method works on: `Int16` in `getInt16` and `setInt16`.
    pub(crate) fn from_accessor(name: &str) -> Option<Self> {
        Some(match name {
            "Int8" => Self::Int8,
            "Uint8" => Self::Uint8,
            "Int16" => Self::Int16,
            "Uint16" => Self::Uint16,
            "Int32" => Self::Int32,
            "Uint32" => Self::Uint32,
            "Float32" => Self::Float32,
            "Float64" => Self::Float64,
            "BigInt64" => Self::BigInt64,
            "BigUint64" => Self::BigUint64,
            _ => return None,
        })
    }

    /// The little-endian bytes of `value`, in the first [`Self::size`] places. A Number kind
    /// takes any value; a BigInt kind takes a BigInt (others count as zero).
    pub(crate) fn encode(self, value: &ScriptValue) -> [u8; 8] {
        let mut out = [0u8; 8];
        if let Self::BigInt64 | Self::BigUint64 = self {
            if let ScriptValue::BigInt(value) = value {
                out = value.low_bits().to_le_bytes();
            }
            return out;
        }
        let number = value.to_number();
        match self {
            Self::Float32 => out[..4].copy_from_slice(&(number as f32).to_le_bytes()),
            Self::Float64 => out = number.to_le_bytes(),
            Self::Uint8Clamped => out[0] = number.clamp(0.0, 255.0).round_ties_even() as u8,
            _ => out[..4].copy_from_slice(&wrap_to_u32(number).to_le_bytes()),
        }
        out
    }

    /// The value of the little-endian bytes of one element.
    pub(crate) fn decode(self, bytes: &[u8]) -> ScriptValue {
        let mut wide = [0u8; 8];
        let size = self.size().min(bytes.len());
        wide[..size].copy_from_slice(&bytes[..size]);
        let raw = u64::from_le_bytes(wide);
        ScriptValue::Number(match self {
            Self::Int8 => f64::from(raw as u8 as i8),
            Self::Uint8 | Self::Uint8Clamped => f64::from(raw as u8),
            Self::Int16 => f64::from(raw as u16 as i16),
            Self::Uint16 => f64::from(raw as u16),
            Self::Int32 => f64::from(raw as u32 as i32),
            Self::Uint32 => f64::from(raw as u32),
            Self::Float32 => f64::from(f32::from_bits(raw as u32)),
            Self::Float64 => f64::from_bits(raw),
            Self::BigInt64 => return ScriptValue::BigInt(Arc::new(BigInt::from_i64(raw as i64))),
            Self::BigUint64 => return ScriptValue::BigInt(Arc::new(BigInt::from_u64(raw))),
        })
    }
}

/// `ToUint32`: the whole part modulo 2^32.
fn wrap_to_u32(number: f64) -> u32 {
    if number.is_finite() {
        number.trunc().rem_euclid(4_294_967_296.0) as u32
    } else {
        0
    }
}

/// What a [`Binary`] is to scripts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BinaryKind {
    Buffer,
    View(ElementKind),
    DataView,
}

impl BinaryKind {
    pub(crate) const fn class_name(self) -> &'static str {
        match self {
            Self::Buffer => "ArrayBuffer",
            Self::View(kind) => kind.class_name(),
            Self::DataView => "DataView",
        }
    }
}

/// The bytes the views of a buffer share.
struct Storage {
    bytes: Mutex<Vec<u8>>,
    /// Where the script heap learns that the bytes are free again.
    sink: OnceLock<HeapReleaseSink>,
}

impl Drop for Storage {
    fn drop(&mut self) {
        if let Some(sink) = self.sink.get() {
            let bytes = self.bytes.get_mut().unwrap_or_else(PoisonError::into_inner);
            sink.fetch_add(bytes.len(), Ordering::Relaxed);
        }
    }
}

struct BinaryCell {
    kind: BinaryKind,
    storage: Arc<Storage>,
    /// Where the view starts in its buffer, in bytes.
    offset: usize,
    /// Elements of a typed array, bytes of a `DataView`; unused for a buffer.
    len: usize,
    /// The buffer a view looks into.
    buffer: Option<Binary>,
    /// Properties scripts added, kept as the named properties of an otherwise empty array.
    named: JsArray,
}

/// A reference to an `ArrayBuffer`, a typed array or a `DataView`.
#[derive(Clone)]
pub struct Binary(Arc<BinaryCell>);

impl Binary {
    /// A new `ArrayBuffer` over `bytes`.
    #[must_use]
    pub fn buffer(bytes: Vec<u8>) -> Self {
        Self(Arc::new(BinaryCell {
            kind: BinaryKind::Buffer,
            storage: Arc::new(Storage {
                bytes: Mutex::new(bytes),
                sink: OnceLock::new(),
            }),
            offset: 0,
            len: 0,
            buffer: None,
            named: JsArray::default(),
        }))
    }

    /// A typed array or `DataView` over part of `buffer`.
    pub(crate) fn view(buffer: &Self, kind: BinaryKind, offset: usize, len: usize) -> Self {
        Self(Arc::new(BinaryCell {
            kind,
            storage: Arc::clone(&buffer.0.storage),
            offset,
            len,
            buffer: Some(buffer.clone()),
            named: JsArray::default(),
        }))
    }

    /// A typed array over a new buffer that holds `bytes`.
    pub(crate) fn typed(kind: ElementKind, bytes: Vec<u8>) -> Self {
        let len = bytes.len() / kind.size();
        Self::view(&Self::buffer(bytes), BinaryKind::View(kind), 0, len)
    }

    /// A `Uint8Array` that holds `bytes`.
    #[must_use]
    pub fn uint8_array(bytes: Vec<u8>) -> Self {
        Self::typed(ElementKind::Uint8, bytes)
    }

    /// A typed array of converted copies of `values`.
    pub(crate) fn from_values(kind: ElementKind, values: &[ScriptValue]) -> Self {
        let size = kind.size();
        let bytes = values
            .iter()
            .flat_map(|value| kind.encode(value).into_iter().take(size))
            .collect();
        Self::typed(kind, bytes)
    }

    pub(crate) fn kind(&self) -> BinaryKind {
        self.0.kind
    }

    pub(crate) fn element_kind(&self) -> Option<ElementKind> {
        match self.0.kind {
            BinaryKind::View(kind) => Some(kind),
            _ => None,
        }
    }

    /// The bytes of the whole buffer. Never hold the guard while running script code or while
    /// reading another view, which may share the buffer.
    pub(crate) fn storage(&self) -> MutexGuard<'_, Vec<u8>> {
        // Bytes have no invariant a panic could break.
        self.0
            .storage
            .bytes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns the bytes to the script heap they were charged to once nothing refers to them.
    pub(crate) fn release_to(&self, sink: &HeapReleaseSink) {
        let _already_set = self.0.storage.sink.set(Arc::clone(sink));
    }

    /// Identifies the bytes the views of one buffer share.
    pub(crate) fn storage_identity(&self) -> usize {
        Arc::as_ptr(&self.0.storage) as usize
    }

    pub(crate) fn offset(&self) -> usize {
        self.0.offset
    }

    /// `length` of a typed array; 0 for the other kinds.
    pub(crate) fn len(&self) -> usize {
        match self.0.kind {
            BinaryKind::View(_) => self.0.len,
            _ => 0,
        }
    }

    pub(crate) fn byte_len(&self) -> usize {
        match self.0.kind {
            BinaryKind::Buffer => self.storage().len(),
            BinaryKind::View(kind) => self.0.len * kind.size(),
            BinaryKind::DataView => self.0.len,
        }
    }

    /// The `ArrayBuffer` a view looks into; a buffer gives itself.
    pub(crate) fn owner(&self) -> Self {
        self.0.buffer.clone().unwrap_or_else(|| self.clone())
    }

    /// A copy of the bytes the buffer or view covers.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let end = self.0.offset.saturating_add(self.byte_len());
        self.storage()
            .get(self.0.offset..end)
            .map_or_else(Vec::new, <[u8]>::to_vec)
    }

    /// Writes `source` from byte `at` of the view; what does not fit is dropped.
    pub(crate) fn write_bytes(&self, at: usize, source: &[u8]) {
        let room = self.byte_len().saturating_sub(at);
        let start = self.0.offset.saturating_add(at);
        let source = &source[..source.len().min(room)];
        if let Some(target) = self
            .storage()
            .get_mut(start..start.saturating_add(source.len()))
        {
            target.copy_from_slice(source);
        }
    }

    /// The element at `index` of a typed array.
    pub(crate) fn get(&self, index: usize) -> Option<ScriptValue> {
        let kind = self.element_kind().filter(|_| index < self.0.len)?;
        let start = self.0.offset + index * kind.size();
        self.storage()
            .get(start..start + kind.size())
            .map(|bytes| kind.decode(bytes))
    }

    /// Stores into a typed array; an index outside it is ignored, as in JavaScript.
    pub(crate) fn set(&self, index: usize, value: &ScriptValue) {
        if let Some(kind) = self.element_kind().filter(|_| index < self.0.len) {
            self.write_bytes(index * kind.size(), &kind.encode(value)[..kind.size()]);
        }
    }

    /// Every element of a typed array.
    pub(crate) fn values(&self) -> Vec<ScriptValue> {
        let Some(kind) = self.element_kind() else {
            return Vec::new();
        };
        self.to_bytes()
            .chunks_exact(kind.size())
            .map(|bytes| kind.decode(bytes))
            .collect()
    }

    /// `DataView.prototype.get…`; `None` outside the view.
    pub(crate) fn read_at(
        &self,
        at: usize,
        kind: ElementKind,
        little_endian: bool,
    ) -> Option<ScriptValue> {
        let end = at
            .checked_add(kind.size())
            .filter(|&end| end <= self.byte_len())?;
        let mut bytes = self
            .storage()
            .get(self.0.offset + at..self.0.offset + end)?
            .to_vec();
        if !little_endian {
            bytes.reverse();
        }
        Some(kind.decode(&bytes))
    }

    /// `DataView.prototype.set…`; `false` outside the view.
    pub(crate) fn write_at(
        &self,
        at: usize,
        kind: ElementKind,
        value: &ScriptValue,
        little_endian: bool,
    ) -> bool {
        let fits = at
            .checked_add(kind.size())
            .is_some_and(|end| end <= self.byte_len());
        if fits {
            let mut encoded = kind.encode(value);
            let bytes = &mut encoded[..kind.size()];
            if !little_endian {
                bytes.reverse();
            }
            self.write_bytes(at, bytes);
        }
        fits
    }

    /// The properties scripts added to the object.
    pub(crate) fn named(&self) -> &JsArray {
        &self.0.named
    }

    pub(crate) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl PartialEq for Binary {
    fn eq(&self, other: &Self) -> bool {
        self.same(other)
    }
}

impl fmt::Debug for Binary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}({} bytes)", self.0.kind.class_name(), self.byte_len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbers(values: &[f64]) -> Vec<ScriptValue> {
        values.iter().map(|&n| ScriptValue::Number(n)).collect()
    }

    #[test]
    fn each_element_type_converts_as_javascript_does() {
        let input = numbers(&[-1.0, 1.5, 300.0, f64::NAN, 4_294_967_297.0]);
        let read = |kind| Binary::from_values(kind, &input).values();
        assert_eq!(
            read(ElementKind::Uint8),
            numbers(&[255.0, 1.0, 44.0, 0.0, 1.0])
        );
        assert_eq!(
            read(ElementKind::Int8),
            numbers(&[-1.0, 1.0, 44.0, 0.0, 1.0])
        );
        assert_eq!(
            read(ElementKind::Uint8Clamped),
            numbers(&[0.0, 2.0, 255.0, 0.0, 255.0])
        );
        assert_eq!(
            read(ElementKind::Uint32),
            numbers(&[4_294_967_295.0, 1.0, 300.0, 0.0, 1.0])
        );
        assert_eq!(
            Binary::from_values(ElementKind::Float32, &numbers(&[0.1])).values(),
            numbers(&[f64::from(0.1f32)])
        );
    }

    #[test]
    fn accesses_outside_a_view_do_nothing() {
        let buffer = Binary::buffer(vec![1, 2, 3, 4]);
        let view = Binary::view(&buffer, BinaryKind::View(ElementKind::Uint8), 1, 2);
        view.set(2, &ScriptValue::Number(9.0));
        view.write_bytes(1, &[7, 7, 7]);
        assert_eq!(view.get(2), None);
        assert_eq!(buffer.to_bytes(), [1, 2, 7, 4]);
        let data = Binary::view(&buffer, BinaryKind::DataView, 0, 4);
        assert_eq!(data.read_at(1, ElementKind::Uint32, true), None);
        assert_eq!(data.read_at(usize::MAX, ElementKind::Uint8, true), None);
        assert!(!data.write_at(3, ElementKind::Int16, &ScriptValue::Null, true));
    }

    #[test]
    fn views_of_a_shrunk_buffer_read_nothing() {
        let buffer = Binary::buffer(vec![1; 8]);
        let view = Binary::view(&buffer, BinaryKind::View(ElementKind::Uint32), 4, 1);
        buffer.storage().truncate(6);
        assert_eq!(view.get(0), None);
        view.set(0, &ScriptValue::Number(5.0));
        assert_eq!(buffer.to_bytes(), [1; 6]);
    }
}
