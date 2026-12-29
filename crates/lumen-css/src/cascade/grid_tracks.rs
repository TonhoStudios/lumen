//! The tracks of grids: `grid-template-columns`, `grid-template-rows`, `grid-auto-columns` and
//! `grid-auto-rows`, with the names of their lines.

use std::ops::Range;
use std::sync::Arc;

use lumen_error::{ErrorTier, Subsystem};
use lumen_limits::{LimitKind, LimitViolation, ResourceLimits};

use super::{
    grid_lines, parse_non_negative_length, parse_non_negative_number, set_slot_winner,
    CascadeWinners, CascadedValue, Priority,
};
use crate::parser::{split_top_level_commas, split_top_level_whitespace, CssLength};
use crate::types::{ComputedStyle, GridAutoRepeat, GridLineNames, GridTrack, GridTrackSize};

/// How many names a template may give for each track it may have.
const MAX_NAMES_PER_TRACK: usize = 4;

#[derive(Debug, Clone, PartialEq)]
pub(super) enum GridTracksValue {
    Inherit,
    Tracks(Tracks),
}

type Slot = Option<(Priority, GridTracksValue)>;

#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Tracks {
    specs: Vec<Spec>,
    repeat: Option<GridAutoRepeat>,
    /// The names of lines, each with the count of tracks before the line.
    names: Vec<(Arc<str>, usize)>,
}

/// A track: the two sizes of `minmax()`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Spec {
    least: Size,
    most: Size,
}

impl Spec {
    /// Whether the count of such tracks that fit in a length can be told.
    const fn has_length(self) -> bool {
        matches!(self.least, Size::Length(_)) || matches!(self.most, Size::Length(_))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Size {
    Auto,
    MinContent,
    MaxContent,
    Length(CssLength),
    Fr(f32),
}

impl Size {
    fn resolve(self, font_size: f32, root_font_size: f32) -> GridTrackSize {
        let length = match self {
            Self::Auto => return GridTrackSize::Auto,
            Self::MinContent => return GridTrackSize::MinContent,
            Self::MaxContent => return GridTrackSize::MaxContent,
            Self::Fr(share) => return GridTrackSize::Fr(share),
            Self::Length(length) => length,
        };
        match length {
            CssLength::Percent(percent) => return GridTrackSize::Percent(percent),
            CssLength::Bounded(_) => {
                return match length.resolve_dimension(font_size, root_font_size) {
                    Some(crate::types::Dimension::Px(px)) => GridTrackSize::Px(px),
                    Some(crate::types::Dimension::Bounded(bounds)) => {
                        GridTrackSize::Bounded(bounds)
                    }
                    _ => GridTrackSize::Auto,
                };
            }
            _ => {}
        }
        match length.resolve_parts(font_size, root_font_size) {
            None => GridTrackSize::Auto,
            Some((px, 0.0)) => GridTrackSize::Px(px),
            Some((px, percent)) => GridTrackSize::Calc { px, percent },
        }
    }
}

fn slot_of<'a>(prop: &str, cascade: &'a mut CascadeWinners) -> Option<&'a mut Slot> {
    Some(match prop {
        "grid-template-columns" => &mut cascade.grid_template_columns,
        "grid-template-rows" => &mut cascade.grid_template_rows,
        "grid-auto-columns" => &mut cascade.grid_auto_columns,
        "grid-auto-rows" => &mut cascade.grid_auto_rows,
        _ => return None,
    })
}

/// Applies a declaration of one of these properties. Returns whether it is one.
pub(super) fn apply(
    prop: &str,
    val: &str,
    limits: &ResourceLimits,
    limit_logged: &mut bool,
    priority: Priority,
    cascade: &mut CascadeWinners,
) -> bool {
    let Some(slot) = slot_of(prop, cascade) else {
        return false;
    };
    if let Some(tracks) = parse(val, limits, limit_logged) {
        set_slot_winner(slot, priority, GridTracksValue::Tracks(tracks));
    }
    true
}

/// Applies `inherit` or `initial` to one of these properties. Returns whether it is one.
pub(super) fn apply_keyword(
    prop: &str,
    keyword: CascadedValue,
    priority: Priority,
    cascade: &mut CascadeWinners,
) -> bool {
    let Some(slot) = slot_of(prop, cascade) else {
        return false;
    };
    let value = if matches!(keyword, CascadedValue::Inherit) {
        GridTracksValue::Inherit
    } else {
        GridTracksValue::Tracks(Tracks::default())
    };
    set_slot_winner(slot, priority, value);
    true
}

pub(super) fn resolve(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    cascade: &CascadeWinners,
    font_size: f32,
    root_font_size: f32,
) {
    let sizes = |tracks: &Tracks| resolve_sizes(tracks, font_size, root_font_size);
    match &cascade.grid_template_columns {
        Some((_, GridTracksValue::Inherit)) => {
            style
                .grid_template_columns
                .clone_from(&parent.grid_template_columns);
            style.grid_auto_repeat.clone_from(&parent.grid_auto_repeat);
            style
                .grid_column_names
                .clone_from(&parent.grid_column_names);
        }
        Some((_, GridTracksValue::Tracks(tracks))) => {
            style.grid_template_columns = sizes(tracks);
            style.grid_auto_repeat = tracks.repeat.clone().map(std::sync::Arc::new);
            style.grid_column_names = line_names(tracks);
        }
        None => {}
    }
    match &cascade.grid_template_rows {
        Some((_, GridTracksValue::Inherit)) => {
            style
                .grid_template_rows
                .clone_from(&parent.grid_template_rows);
            style.grid_row_names.clone_from(&parent.grid_row_names);
        }
        Some((_, GridTracksValue::Tracks(tracks))) => {
            style.grid_template_rows = sizes(tracks);
            style.grid_row_names = line_names(tracks);
        }
        None => {}
    }
    let automatic = |slot: &Slot, inherited: &Vec<GridTrack>| match slot {
        Some((_, GridTracksValue::Inherit)) => inherited.clone(),
        Some((_, GridTracksValue::Tracks(tracks))) => sizes(tracks),
        None => Vec::new(),
    };
    style.grid_auto_columns = automatic(&cascade.grid_auto_columns, &parent.grid_auto_columns);
    style.grid_auto_rows = automatic(&cascade.grid_auto_rows, &parent.grid_auto_rows);
}

fn resolve_sizes(tracks: &Tracks, font_size: f32, root_font_size: f32) -> Vec<GridTrack> {
    let size = |size: Size| size.resolve(font_size, root_font_size);
    tracks
        .specs
        .iter()
        .map(|spec| GridTrack {
            least: size(spec.least),
            most: size(spec.most),
        })
        .collect()
}

fn line_names(tracks: &Tracks) -> GridLineNames {
    (!tracks.names.is_empty()).then(|| Arc::from(tracks.names.as_slice()))
}

/// The size of one track. `fit-content()` is sized like `auto`.
fn parse_size(text: &str) -> Option<Size> {
    let lower = text.trim().to_ascii_lowercase();
    match lower.as_str() {
        "auto" => return Some(Size::Auto),
        "min-content" => return Some(Size::MinContent),
        "max-content" => return Some(Size::MaxContent),
        _ if lower.starts_with("fit-content(") && lower.ends_with(')') => {
            return Some(Size::Auto);
        }
        _ => {}
    }
    if let Some(share) = lower.strip_suffix("fr") {
        return parse_non_negative_number(share).map(Size::Fr);
    }
    parse_non_negative_length(&lower, false).map(Size::Length)
}

fn parse_spec(text: &str) -> Option<Spec> {
    let Some(inner) = arguments(text, "minmax") else {
        return parse_size(text).map(|size| Spec {
            least: match size {
                Size::Fr(_) => Size::Auto,
                other => other,
            },
            most: size,
        });
    };
    let [least, most] = split_top_level_commas(inner)[..] else {
        return None;
    };
    let least = parse_size(least).filter(|size| !matches!(size, Size::Fr(_)))?;
    let most = parse_size(most)?;
    Some(Spec { least, most })
}

/// What is in the parentheses of `name(…)`.
fn arguments<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let (head, rest) = text.trim().split_once('(')?;
    if !head.trim().eq_ignore_ascii_case(name) {
        return None;
    }
    rest.strip_suffix(')')
}

enum Count {
    Times(usize),
    Auto { fit: bool },
}

fn parse_count(text: &str) -> Option<Count> {
    let text = text.trim();
    if text.eq_ignore_ascii_case("auto-fill") {
        return Some(Count::Auto { fit: false });
    }
    if text.eq_ignore_ascii_case("auto-fit") {
        return Some(Count::Auto { fit: true });
    }
    let digits = text.strip_prefix('+').unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    match digits.parse::<usize>() {
        Ok(0) => None,
        Ok(count) => Some(Count::Times(count)),
        Err(_) => Some(Count::Times(usize::MAX)),
    }
}

/// A piece of a list of tracks: `[names]` or a size.
enum Part<'a> {
    Names(Vec<Arc<str>>),
    Track(&'a str),
}

fn parts(text: &str) -> Option<Vec<Part<'_>>> {
    let mut result = Vec::new();
    for mut token in split_top_level_whitespace(text) {
        // Names may touch what is around them: `[a]1fr[b]`.
        while !token.is_empty() {
            if let Some(rest) = token.strip_prefix('[') {
                let (names, rest) = rest.split_once(']')?;
                let names: Vec<&str> = names.split_whitespace().collect();
                if !names.iter().all(|name| grid_lines::is_name(name)) {
                    return None;
                }
                let names = names.into_iter().map(Arc::from).collect();
                result.push(Part::Names(names));
                token = rest;
                continue;
            }
            // A track ends at a `[` or right after a function closes: minified sheets write
            // `minmax(0,1fr)max(340px,30%)`.
            let mut depth = 0usize;
            let mut end = token.len();
            for (index, c) in token.char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' if depth == 1 => {
                        end = index + 1;
                        break;
                    }
                    ')' => depth = depth.saturating_sub(1),
                    '[' if depth == 0 => {
                        end = index;
                        break;
                    }
                    _ => {}
                }
            }
            if end == 0 {
                return None;
            }
            let (track, rest) = token.split_at(end);
            result.push(Part::Track(track));
            token = rest;
        }
    }
    Some(result)
}

/// A part of the list in `repeat()`.
enum Repeated {
    Names(Vec<Arc<str>>),
    Track(Spec),
}

impl Tracks {
    fn name_line(&mut self, names: &[Arc<str>], max: usize) {
        let room = (max * MAX_NAMES_PER_TRACK).saturating_sub(self.names.len());
        let line = self.specs.len();
        let names = names.iter().take(room);
        self.names.extend(names.map(|name| (name.clone(), line)));
    }
}

fn parse(val: &str, limits: &ResourceLimits, limit_logged: &mut bool) -> Option<Tracks> {
    if val.trim().eq_ignore_ascii_case("none") {
        return Some(Tracks::default());
    }
    let max = limits.max_grid_tracks;
    let mut result = Tracks::default();
    let mut attempted = 0usize;
    for part in parts(val)? {
        let token = match part {
            Part::Names(names) => {
                result.name_line(&names, max);
                continue;
            }
            Part::Track(token) => token,
        };
        let Some(inner) = arguments(token, "repeat") else {
            let spec = parse_spec(token)?;
            attempted = attempted.saturating_add(1);
            if result.specs.len() < max {
                result.specs.push(spec);
            }
            continue;
        };
        let (count, pattern) = inner.split_once(',')?;
        let mut specs: Vec<Spec> = Vec::new();
        let mut pattern_parts = Vec::new();
        for part in parts(pattern)? {
            pattern_parts.push(match part {
                Part::Names(names) => Repeated::Names(names),
                Part::Track(track) => {
                    let spec = parse_spec(track)?;
                    specs.push(spec);
                    Repeated::Track(spec)
                }
            });
        }
        if specs.is_empty() {
            return None;
        }
        let times = match parse_count(count)? {
            Count::Times(times) => times,
            Count::Auto { fit } => {
                // Only one such list, of tracks with a length, can be counted.
                if result.repeat.is_some() || !specs.iter().all(|spec| spec.has_length()) {
                    return None;
                }
                let start = result.specs.len();
                let tracks: Range<usize> = start..start + specs.len();
                if tracks.end <= max {
                    result.repeat = Some(GridAutoRepeat { tracks, fit });
                }
                1
            }
        };
        attempted = attempted.saturating_add(times.saturating_mul(specs.len()));
        for _ in 0..times {
            if result.specs.len() >= max {
                break;
            }
            for part in &pattern_parts {
                match part {
                    Repeated::Track(spec) if result.specs.len() < max => result.specs.push(*spec),
                    Repeated::Track(_) => {}
                    Repeated::Names(names) => result.name_line(names, max),
                }
            }
        }
    }
    if attempted == 0 {
        return None;
    }
    if attempted > max && !*limit_logged {
        *limit_logged = true;
        let violation = LimitViolation {
            kind: LimitKind::GridTracks,
            limit: max,
            attempted,
        };
        let _ = lumen_error::record(
            ErrorTier::Medium,
            Subsystem::Css,
            violation.kind.as_str(),
            violation.to_string(),
        );
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(text: &str) -> Option<Tracks> {
        parse(text, &ResourceLimits::strict_for_tests(), &mut false)
    }

    fn sizes(text: &str) -> Vec<GridTrack> {
        resolve_sizes(&parsed(text).unwrap(), 16.0, 16.0)
    }

    #[test]
    fn minified_lists_split_after_each_function() {
        let track = |least, most| GridTrack { least, most };
        let tracks = sizes("minmax(0,1fr)max(340px,calc(33.33% - (24px/2)))[end]100px");
        assert_eq!(tracks.len(), 3);
        assert_eq!(
            tracks[0],
            track(GridTrackSize::Px(0.0), GridTrackSize::Fr(1.0))
        );
        let GridTrackSize::Bounded(bounds) = tracks[1].most else {
            panic!("max() of a percentage is kept: {:?}", tracks[1]);
        };
        assert!((bounds.resolve(1216.0) - 393.3).abs() < 0.1);
        assert!((bounds.resolve(600.0) - 340.0).abs() < 0.01);
        assert_eq!(
            tracks[2],
            track(GridTrackSize::Px(100.0), GridTrackSize::Px(100.0))
        );
        assert_eq!(
            sizes("max(10px,2em)"),
            [track(GridTrackSize::Px(32.0), GridTrackSize::Px(32.0))]
        );
        assert!(parsed("minmax(0,1fr)(").is_none());
    }

    #[test]
    fn tracks_have_a_least_and_a_largest_size() {
        use GridTrackSize::{Auto, Calc, Fr, MaxContent, MinContent, Percent, Px};
        let track = |least, most| GridTrack { least, most };
        assert_eq!(
            sizes("minmax(0, 1fr) minmax(10px, 20%) 2fr"),
            [
                track(Px(0.0), Fr(1.0)),
                track(Px(10.0), Percent(20.0)),
                track(Auto, Fr(2.0))
            ]
        );
        let calc = |px, percent| Calc { px, percent };
        assert_eq!(
            sizes("min-content max-content fit-content(50%) calc(50% + 1em) calc(25% - 36px)"),
            [
                MinContent,
                MaxContent,
                Auto,
                calc(16.0, 50.0),
                calc(-36.0, 25.0)
            ]
        );
    }

    #[test]
    fn lines_have_names() {
        let tracks = parsed("[full]1fr[main start] repeat(2, [col] 1em) [end]").unwrap();
        let names: Vec<(&str, usize)> = tracks
            .names
            .iter()
            .map(|(name, line)| (&**name, *line))
            .collect();
        assert_eq!(
            names,
            [
                ("full", 0),
                ("main", 1),
                ("start", 1),
                ("col", 1),
                ("col", 2),
                ("end", 3)
            ]
        );
    }

    #[test]
    fn names_are_limited_like_tracks() {
        let many = format!("repeat(1000, [{}] 1px)", "a ".repeat(100));
        let max = ResourceLimits::strict_for_tests().max_grid_tracks;
        assert_eq!(
            parsed(&many).unwrap().names.len(),
            max * MAX_NAMES_PER_TRACK
        );
    }

    #[test]
    fn automatic_repetition_is_held_once() {
        let tracks = parsed("50px repeat(auto-fit, [x] minmax(200px, 1fr))").unwrap();
        assert_eq!(tracks.specs.len(), 2);
        let repeat = tracks.repeat.unwrap();
        assert_eq!(repeat.tracks, 1..2);
        assert!(repeat.fit);
    }

    #[test]
    fn malformed_tracks_are_not_valid() {
        for text in [
            "",
            "[a]",
            "[a 1fr",
            "[1] 1fr",
            "minmax(1fr, 10px)",
            "minmax(10px)",
            "repeat(auto-fill, 1fr)",
            "repeat(0, 1fr)",
            "repeat(2)",
            "repeat(2, )",
            "repeat(auto-fill, 10px) repeat(auto-fill, 10px)",
            "1fr wide",
            "-1fr",
        ] {
            assert!(parsed(text).is_none(), "{text}");
        }
    }
}
