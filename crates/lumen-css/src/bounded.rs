//! `min()`, `max()` and `clamp()` whose arguments cannot be compared until layout, such as
//! `min(50%, 300px)`: which one wins depends on the size the percentage refers to.
//!
//! Styles stay small: a length keeps only the index of its expression, and the expressions
//! live in a table shared by the process. Equal expressions share one entry, and the table is
//! bounded (`MAX_BOUNDED_EXPRESSIONS`); past it, new expressions are refused and the
//! declaration is dropped as one Lumen cannot use.

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::sync::{Mutex, OnceLock, PoisonError};

/// Most distinct expressions of each kind the process keeps.
pub(crate) const MAX_BOUNDED_EXPRESSIONS: usize = 4096;

/// A length of `px` pixels plus `percent` of the size it refers to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Linear {
    pub px: f32,
    pub percent: f32,
}

impl Linear {
    /// The length for a reference size of `basis` pixels.
    #[must_use]
    pub fn at(self, basis: f32) -> f32 {
        self.px + basis * self.percent / 100.0
    }

    fn to_css(self) -> String {
        if self.percent == 0.0 {
            format!("{}px", self.px)
        } else if self.px == 0.0 {
            format!("{}%", self.percent)
        } else {
            let sign = if self.px < 0.0 { '-' } else { '+' };
            format!("calc({}% {sign} {}px)", self.percent, self.px.abs())
        }
    }
}

/// `value`, but no less than `low` and no more than `high` (`low` wins over `high`, as in
/// `clamp()`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds<T> {
    pub low: Option<T>,
    pub value: T,
    pub high: Option<T>,
}

impl<T: Copy> Bounds<T> {
    fn parts(&self) -> impl Iterator<Item = T> {
        self.low
            .into_iter()
            .chain(std::iter::once(self.value))
            .chain(self.high)
    }

    fn map<U>(&self, mut f: impl FnMut(T) -> U) -> Bounds<U> {
        Bounds {
            low: self.low.map(&mut f),
            value: f(self.value),
            high: self.high.map(&mut f),
        }
    }
}

impl Bounds<Linear> {
    /// The length for a reference size of `basis` pixels.
    #[must_use]
    pub fn resolve(&self, basis: f32) -> f32 {
        let mut value = self.value.at(basis);
        if let Some(high) = self.high {
            value = value.min(high.at(basis));
        }
        if let Some(low) = self.low {
            value = value.max(low.at(basis));
        }
        value
    }
}

/// Pixels, ems, rems and percent, as a stylesheet writes them.
pub(crate) type Terms = [f32; 4];

/// A computed `min()`/`max()`/`clamp()` length that depends on its reference size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BoundedLength(NonZeroU32);

impl BoundedLength {
    /// Stores `bounds`, or gives the entry of an equal expression; `None` once the table is
    /// full or when a term is not finite.
    pub(crate) fn intern(bounds: Bounds<Linear>) -> Option<Self> {
        let key: Vec<u32> = bounds
            .parts()
            .flat_map(|part| [part.px.to_bits(), part.percent.to_bits()])
            .chain([
                u32::from(bounds.low.is_some()),
                u32::from(bounds.high.is_some()),
            ])
            .collect();
        if bounds
            .parts()
            .any(|part| !part.px.is_finite() || !part.percent.is_finite())
        {
            return None;
        }
        lengths()
            .intern(key, bounds)
            .and_then(|id| NonZeroU32::new(id.checked_add(1)?))
            .map(Self)
    }

    /// The expression.
    #[must_use]
    pub fn bounds(self) -> Bounds<Linear> {
        lengths().get(self.0.get() - 1).unwrap_or(Bounds {
            low: None,
            value: Linear {
                px: 0.0,
                percent: 0.0,
            },
            high: None,
        })
    }

    /// The length for a reference size of `basis` pixels.
    #[must_use]
    pub fn resolve(self, basis: f32) -> f32 {
        self.bounds().resolve(basis)
    }

    /// The expression as CSS text, as `getComputedStyle` gives it.
    #[must_use]
    pub fn to_css(self) -> String {
        let bounds = self.bounds();
        let value = bounds.value.to_css();
        match (bounds.low, bounds.high) {
            (Some(low), Some(high)) => {
                format!("clamp({}, {value}, {})", low.to_css(), high.to_css())
            }
            (None, Some(high)) => format!("min({value}, {})", high.to_css()),
            (Some(low), None) => format!("max({value}, {})", low.to_css()),
            (None, None) => value,
        }
    }
}

/// A `min()`/`max()`/`clamp()` length as the stylesheet wrote it, before font sizes are known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct BoundedTerms(u32);

impl BoundedTerms {
    pub(crate) fn intern(bounds: Bounds<Terms>) -> Option<Self> {
        if bounds.parts().flatten().any(|term| !term.is_finite()) {
            return None;
        }
        let key: Vec<u32> = bounds
            .parts()
            .flatten()
            .map(f32::to_bits)
            .chain([
                u32::from(bounds.low.is_some()),
                u32::from(bounds.high.is_some()),
            ])
            .collect();
        terms().intern(key, bounds).map(Self)
    }

    /// The expression with ems and rems turned into pixels.
    pub(crate) fn resolve(self, em_base: f32, rem_base: f32) -> Option<Bounds<Linear>> {
        let bounds = terms().get(self.0)?;
        let linear = bounds.map(|[px, em, rem, percent]| Linear {
            px: px + em * em_base + rem * rem_base,
            percent,
        });
        linear
            .parts()
            .all(|part| part.px.is_finite() && part.percent.is_finite())
            .then_some(linear)
    }
}

struct Table<T> {
    items: Vec<T>,
    index: HashMap<Vec<u32>, u32>,
}

impl<T: Copy> Table<T> {
    fn new() -> Self {
        Self {
            items: Vec::new(),
            index: HashMap::new(),
        }
    }
}

struct Shared<T>(Mutex<Table<T>>);

impl<T: Copy> Shared<T> {
    fn intern(&self, key: Vec<u32>, value: T) -> Option<u32> {
        let mut table = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(&id) = table.index.get(&key) {
            return Some(id);
        }
        if table.items.len() >= MAX_BOUNDED_EXPRESSIONS {
            return None;
        }
        let id = u32::try_from(table.items.len()).ok()?;
        table.items.push(value);
        table.index.insert(key, id);
        Some(id)
    }

    fn get(&self, id: u32) -> Option<T> {
        let table = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        table.items.get(id as usize).copied()
    }
}

fn lengths() -> &'static Shared<Bounds<Linear>> {
    static TABLE: OnceLock<Shared<Bounds<Linear>>> = OnceLock::new();
    TABLE.get_or_init(|| Shared(Mutex::new(Table::new())))
}

fn terms() -> &'static Shared<Bounds<Terms>> {
    static TABLE: OnceLock<Shared<Bounds<Terms>>> = OnceLock::new();
    TABLE.get_or_init(|| Shared(Mutex::new(Table::new())))
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn linear(px: f32, percent: f32) -> Linear {
        Linear { px, percent }
    }

    #[test]
    fn bounded_lengths_resolve_against_their_reference() {
        let clamp = Bounds {
            low: Some(linear(20.0, 0.0)),
            value: linear(0.0, 30.0),
            high: Some(linear(50.0, 0.0)),
        };
        assert_eq!(clamp.resolve(10.0), 20.0);
        assert_eq!(clamp.resolve(100.0), 30.0);
        assert_eq!(clamp.resolve(1000.0), 50.0);
        let id = BoundedLength::intern(clamp).unwrap();
        assert_eq!(
            BoundedLength::intern(clamp),
            Some(id),
            "equal expressions share one entry"
        );
        assert_eq!(id.to_css(), "clamp(20px, 30%, 50px)");
        let min = BoundedLength::intern(Bounds {
            low: None,
            value: linear(-10.0, 50.0),
            high: Some(linear(300.0, 0.0)),
        })
        .unwrap();
        assert_eq!(min.to_css(), "min(calc(50% - 10px), 300px)");
        assert!(BoundedLength::intern(Bounds {
            low: None,
            value: linear(f32::NAN, 1.0),
            high: None,
        })
        .is_none());
    }

    #[test]
    fn the_expression_table_is_bounded() {
        let table: Shared<u32> = Shared(Mutex::new(Table::new()));
        for n in 0..MAX_BOUNDED_EXPRESSIONS as u32 {
            assert!(table.intern(vec![n], n).is_some());
        }
        assert_eq!(table.intern(vec![u32::MAX], 0), None, "full: refused");
        assert_eq!(table.intern(vec![7], 7), Some(7), "known: still found");
    }

    /// Bounded lengths keep styles small: a `Dimension` holds only an index.
    /// (1176 bytes with bounded padding; 1184 since `aspect-ratio`, packed in one `f32`; the
    /// scheme-dependent `color` fits there too, by packing `letter-spacing`/`word-spacing`;
    /// 1192 since the inherited `line-height` form is kept, which restyling only the elements
    /// a change reaches needs to match a full computation.)
    #[test]
    fn styles_stay_small() {
        assert!(std::mem::size_of::<crate::Dimension>() <= 12);
        assert!(std::mem::size_of::<crate::ComputedStyle>() <= 1192);
    }
}
