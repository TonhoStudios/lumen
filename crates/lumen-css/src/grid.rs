//! What styles say about grids: their tracks, lines and areas, and where items go.

use std::ops::Range;
use std::sync::Arc;

/// A size in the definition of a track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GridTrackSize {
    Auto,
    MinContent,
    MaxContent,
    Px(f32),
    Percent(f32),
    /// `calc()` of a length and a percentage.
    Calc {
        px: f32,
        percent: f32,
    },
    /// `min()`, `max()` or `clamp()` that depends on the size of the grid.
    Bounded(crate::bounded::BoundedLength),
    Fr(f32),
}

/// A track: the two sizes of `minmax()`, or one size for both.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridTrack {
    pub least: GridTrackSize,
    pub most: GridTrackSize,
}

impl From<GridTrackSize> for GridTrack {
    fn from(size: GridTrackSize) -> Self {
        Self {
            least: match size {
                GridTrackSize::Fr(_) => GridTrackSize::Auto,
                other => other,
            },
            most: size,
        }
    }
}

impl PartialEq<GridTrackSize> for GridTrack {
    fn eq(&self, size: &GridTrackSize) -> bool {
        *self == Self::from(*size)
    }
}

/// The names of the lines of a template, each with the count of tracks before the line.
pub type GridLineNames = Option<Arc<[(Arc<str>, usize)]>>;

/// The names `grid-area`, `grid-column` and `grid-row` give: the start and the end side.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GridNamedLines {
    pub row: [Option<Arc<str>>; 2],
    pub column: [Option<Arc<str>>; 2],
}

/// `repeat(auto-fill, …)` among the tracks of a grid: they repeat to fill its width.
#[derive(Debug, Clone, PartialEq)]
pub struct GridAutoRepeat {
    /// Which tracks of the template repeat; they are held there once.
    pub tracks: Range<usize>,
    /// Whether repetitions without items are left out (`auto-fit`).
    pub fit: bool,
}

/// One side of `grid-column` or `grid-row`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GridLine {
    #[default]
    Auto,
    /// Counted from 1, or from the end when negative.
    Line(i32),
    Span(u16),
}

/// `grid-column` or `grid-row`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GridPlacement {
    pub start: GridLine,
    pub end: GridLine,
}

impl GridPlacement {
    /// `span count`.
    #[must_use]
    pub const fn span(count: u16) -> Self {
        Self {
            start: GridLine::Span(count),
            end: GridLine::Auto,
        }
    }
}

/// An area `grid-template-areas` names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GridArea {
    pub name: Arc<str>,
    pub rows: Range<usize>,
    pub columns: Range<usize>,
}

/// `grid-template-areas`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GridAreas {
    pub areas: Vec<GridArea>,
    pub rows: usize,
    pub columns: usize,
}

impl GridAreas {
    #[must_use]
    pub fn find(&self, name: &str) -> Option<&GridArea> {
        self.areas.iter().find(|area| &*area.name == name)
    }
}

/// `grid-auto-flow`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GridAutoFlow {
    pub column: bool,
    pub dense: bool,
}
