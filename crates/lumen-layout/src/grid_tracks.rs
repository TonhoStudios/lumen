//! The sizes of the columns or the rows of a grid, from their definitions and what is in them.

use std::ops::Range;

use lumen_css::{Dimension, GridTrack, GridTrackSize};

use crate::tree::{resolve_dimension, sanitize_non_neg};

/// What an item asks of the tracks it covers, with its margins.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Request {
    /// The first track, and how many there are.
    pub start: usize,
    pub span: usize,
    /// The size an `auto` track is at least.
    pub automatic: f32,
    /// The sizes of the narrowest and of the widest content.
    pub least: f32,
    pub most: f32,
}

impl Request {
    fn tracks(&self) -> Range<usize> {
        self.start..self.start + self.span
    }
}

/// The size of a track with a length, where percentages are of `reference`.
pub(crate) fn length_of(size: GridTrackSize, reference: Option<f32>) -> Option<f32> {
    let dimension = match size {
        GridTrackSize::Px(px) => Dimension::Px(px),
        GridTrackSize::Percent(percent) => Dimension::Percent(percent),
        GridTrackSize::Calc { px, percent } => Dimension::Calc { px, percent },
        GridTrackSize::Bounded(bounds) => Dimension::Bounded(bounds),
        GridTrackSize::Auto
        | GridTrackSize::MinContent
        | GridTrackSize::MaxContent
        | GridTrackSize::Fr(_) => return None,
    };
    resolve_dimension(dimension, reference).map(sanitize_non_neg)
}

/// Whether the size of `track` depends on what is in it.
pub(crate) fn follows_content(track: GridTrack, reference: Option<f32>) -> bool {
    let has_length = |size| length_of(size, reference).is_some();
    let flexible = reference.is_some() && matches!(track.most, GridTrackSize::Fr(_));
    !(has_length(track.least) && (flexible || has_length(track.most)))
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Fixed(f32),
    Auto,
    MinContent,
    MaxContent,
    Flexible(f32),
}

impl Kind {
    fn new(size: GridTrackSize, reference: Option<f32>) -> Self {
        if let Some(length) = length_of(size, reference) {
            return Self::Fixed(length);
        }
        match size {
            GridTrackSize::MinContent => Self::MinContent,
            GridTrackSize::MaxContent => Self::MaxContent,
            GridTrackSize::Fr(share) => Self::Flexible(sanitize_non_neg(share)),
            _ => Self::Auto,
        }
    }
}

/// A track while its size is being found.
struct Track {
    least: Kind,
    most: Kind,
    size: f32,
    /// How much it may grow before the free space is shared by the flexible tracks.
    limit: f32,
}

impl Track {
    fn share(&self) -> Option<f32> {
        match self.most {
            Kind::Flexible(share) => Some(share),
            _ => None,
        }
    }
}

/// Finds the sizes of `tracks`, which have `gap` between them, in a grid of size `room`, or as
/// large as their contents when it is not known. With `stretch`, `auto` tracks fill what is left.
pub(crate) fn size(
    tracks: &[GridTrack],
    requests: &[Request],
    gap: f32,
    room: Option<f32>,
    stretch: bool,
) -> Vec<f32> {
    let mut sizing = start(tracks, requests, gap, room);
    let gaps = gap * tracks.len().saturating_sub(1) as f32;
    if let Some(room) = room {
        grow_to_limits(&mut sizing, room - gaps);
    } else {
        for track in &mut sizing {
            if track.share().is_none() {
                track.size = track.limit;
            }
        }
    }
    share_out(&mut sizing, requests, gap, room.map(|room| room - gaps));
    if let (Some(room), true) = (room, stretch) {
        let free = room - gaps - total(&sizing);
        let growing = |track: &Track| track.most == Kind::Auto;
        let count = sizing.iter().filter(|track| growing(track)).count();
        if free > 0.0 && count > 0 {
            for track in sizing.iter_mut().filter(|track| growing(track)) {
                track.size += free / count as f32;
            }
        }
    }
    sizing.into_iter().map(|track| track.size).collect()
}

/// The smallest and the largest size of a grid with these tracks, from what is in them.
pub(crate) fn content_sizes(tracks: &[GridTrack], requests: &[Request], gap: f32) -> (f32, f32) {
    let gaps = gap * tracks.len().saturating_sub(1) as f32;
    let least = total(&start(tracks, requests, gap, None)) + gaps;
    let most: f32 = size(tracks, requests, gap, None, false).iter().sum();
    (least, (most + gaps).max(least))
}

fn total(tracks: &[Track]) -> f32 {
    tracks.iter().map(|track| track.size).sum()
}

/// The least sizes of the tracks, and how much each may grow.
fn start(tracks: &[GridTrack], requests: &[Request], gap: f32, room: Option<f32>) -> Vec<Track> {
    let mut sizing: Vec<Track> = tracks
        .iter()
        .map(|track| {
            let least = Kind::new(track.least, room);
            let most = Kind::new(track.most, room);
            let length = |kind| match kind {
                Kind::Fixed(length) => length,
                _ => 0.0,
            };
            Track {
                least,
                most,
                size: length(least),
                limit: length(most).max(length(least)),
            }
        })
        .collect();

    for request in requests.iter().filter(|request| request.span == 1) {
        let track = &mut sizing[request.start];
        let needed = match track.least {
            Kind::Fixed(_) | Kind::Flexible(_) => 0.0,
            // What is in an `auto` track does not push it past its largest size.
            Kind::Auto => match track.most {
                Kind::Fixed(length) => request.automatic.min(length),
                _ => request.automatic,
            },
            Kind::MinContent => request.least,
            Kind::MaxContent => request.most,
        };
        track.size = track.size.max(needed);
        let wanted = match track.most {
            Kind::Fixed(_) | Kind::Flexible(_) => 0.0,
            Kind::MinContent => request.least,
            Kind::Auto | Kind::MaxContent => request.most,
        };
        track.limit = track.limit.max(wanted).max(track.size);
    }

    let mut wide: Vec<&Request> = requests.iter().filter(|request| request.span > 1).collect();
    wide.sort_by_key(|request| request.span);
    for request in wide {
        let covered = &mut sizing[request.tracks()];
        if covered.iter().any(|track| track.share().is_some()) {
            // The flexible tracks make room for it.
            continue;
        }
        let gaps = gap * (request.span - 1) as f32;
        let total_of = |covered: &[Track], of: fn(&Track) -> f32| -> f32 {
            covered.iter().map(of).sum::<f32>() + gaps
        };
        let needed = request.automatic.max(
            if covered.iter().any(|track| track.least == Kind::MinContent) {
                request.least
            } else {
                0.0
            },
        );
        let missing = needed - total_of(covered, |track| track.size);
        let grows = |kind: Kind| !matches!(kind, Kind::Fixed(_) | Kind::Flexible(_));
        let count = covered.iter().filter(|track| grows(track.least)).count();
        if missing > 0.0 && count > 0 {
            for track in covered.iter_mut().filter(|track| grows(track.least)) {
                track.size += missing / count as f32;
                track.limit = track.limit.max(track.size);
            }
        }
        let missing = request.most - total_of(covered, |track| track.limit);
        let count = covered.iter().filter(|track| grows(track.most)).count();
        if missing > 0.0 && count > 0 {
            for track in covered.iter_mut().filter(|track| grows(track.most)) {
                track.limit += missing / count as f32;
            }
        }
    }
    sizing
}

/// Shares the free space equally, up to the limit of each track.
fn grow_to_limits(tracks: &mut [Track], room: f32) {
    let mut free = room - total(tracks);
    // Each round at least one track gets to its limit.
    for _ in 0..tracks.len() {
        let growing = |track: &Track| track.share().is_none() && track.limit - track.size > 1e-3;
        let count = tracks.iter().filter(|track| growing(track)).count();
        if count == 0 || free <= 1e-3 {
            return;
        }
        let share = free / count as f32;
        for track in tracks.iter_mut().filter(|track| growing(track)) {
            let grown = share.min(track.limit - track.size);
            track.size += grown;
            free -= grown;
        }
    }
}

/// Gives the flexible tracks their part of `room`, or of what their contents ask for.
fn share_out(tracks: &mut [Track], requests: &[Request], gap: f32, room: Option<f32>) {
    if tracks.iter().all(|track| track.share().is_none()) {
        return;
    }
    let part = if let Some(room) = room {
        part_for(tracks, room)
    } else {
        let alone = tracks.iter().filter_map(|track| {
            let share = track.share()?;
            Some(track.size / share.max(1.0))
        });
        let together = requests.iter().filter_map(|request| {
            let covered = &tracks[request.tracks()];
            let flexible = covered.iter().any(|track| track.share().is_some());
            let room = request.most - gap * request.span.saturating_sub(1) as f32;
            flexible.then(|| part_for(covered, room))
        });
        alone.chain(together).fold(0.0, f32::max)
    };
    for track in tracks {
        if let Some(share) = track.share() {
            track.size = track.size.max(part * share);
        }
    }
}

/// How large `1fr` is for `tracks` to fill `room`.
fn part_for(tracks: &[Track], room: f32) -> f32 {
    // Tracks whose contents are larger than their part keep their size.
    let mut kept = vec![false; tracks.len()];
    loop {
        let mut left = room;
        let mut shares = 0.0_f32;
        for (track, kept) in tracks.iter().zip(&kept) {
            match track.share() {
                Some(share) if !kept => shares += share,
                _ => left -= track.size,
            }
        }
        let part = left.max(0.0) / shares.max(1.0);
        let mut changed = false;
        for (track, kept) in tracks.iter().zip(&mut kept) {
            if let Some(share) = track.share() {
                if !*kept && track.size > part * share + 1e-3 {
                    *kept = true;
                    changed = true;
                }
            }
        }
        if !changed {
            return part;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use GridTrackSize::{Auto, Fr, MaxContent, MinContent, Percent, Px};

    fn tracks<const N: usize>(sizes: [GridTrackSize; N]) -> Vec<GridTrack> {
        sizes.into_iter().map(GridTrack::from).collect()
    }

    fn request(start: usize, span: usize, least: f32, most: f32) -> Request {
        Request {
            start,
            span,
            automatic: least,
            least,
            most,
        }
    }

    #[test]
    fn automatic_tracks_grow_up_to_their_content_then_stretch() {
        let tracks = tracks([Auto, Auto]);
        let items = [request(0, 1, 20.0, 50.0), request(1, 1, 30.0, 200.0)];
        let sizes = |room, stretch| size(&tracks, &items, 10.0, Some(room), stretch);
        assert_eq!(sizes(60.0, true), [20.0, 30.0]);
        assert_eq!(sizes(110.0, true), [45.0, 55.0]);
        assert_eq!(sizes(200.0, true), [50.0, 140.0]);
        assert_eq!(sizes(300.0, true), [70.0, 220.0]);
        assert_eq!(sizes(300.0, false), [50.0, 200.0]);
        assert_eq!(size(&tracks, &items, 10.0, None, true), [50.0, 200.0]);
        assert_eq!(content_sizes(&tracks, &items, 10.0), (60.0, 260.0));
    }

    #[test]
    fn flexible_tracks_are_not_smaller_than_their_content() {
        let items = [request(0, 1, 70.0, 90.0), request(1, 1, 10.0, 10.0)];
        let sizes = |tracks: &[GridTrack]| size(tracks, &items, 0.0, Some(100.0), true);
        assert_eq!(sizes(&tracks([Fr(1.0), Fr(1.0)])), [70.0, 30.0]);
        let from_zero = GridTrack {
            least: Px(0.0),
            most: Fr(1.0),
        };
        assert_eq!(sizes(&[from_zero, from_zero]), [50.0, 50.0]);
        assert!(!follows_content(from_zero, Some(100.0)));
        assert!(follows_content(from_zero, None));
    }

    #[test]
    fn content_keywords_choose_the_size() {
        let items = [
            request(0, 1, 10.0, 40.0),
            request(1, 1, 10.0, 40.0),
            request(2, 1, 10.0, 40.0),
        ];
        let tracks = tracks([MinContent, MaxContent, Fr(1.0)]);
        assert_eq!(
            size(&tracks, &items, 5.0, Some(200.0), true),
            [10.0, 40.0, 140.0]
        );
    }

    #[test]
    fn fractions_below_one_leave_space() {
        let sizes = size(&tracks([Fr(0.25), Fr(0.25)]), &[], 0.0, Some(100.0), true);
        assert_eq!(sizes, [25.0, 25.0]);
    }

    #[test]
    fn items_over_many_tracks_add_what_is_missing() {
        let items = [request(0, 1, 10.0, 10.0), request(0, 2, 50.0, 50.0)];
        assert_eq!(
            size(&tracks([Auto, Auto]), &items, 10.0, None, true),
            [25.0, 15.0]
        );
        // Those over a flexible track leave it as it is.
        assert_eq!(
            size(&tracks([Auto, Fr(1.0)]), &items, 0.0, Some(30.0), true),
            [10.0, 20.0]
        );
        assert_eq!(
            size(&tracks([Auto, Fr(1.0)]), &items, 0.0, None, true),
            [10.0, 40.0]
        );
    }

    #[test]
    fn percentages_need_the_size_of_the_grid() {
        let tracks = tracks([Percent(50.0)]);
        let items = [request(0, 1, 5.0, 30.0)];
        assert_eq!(size(&tracks, &items, 0.0, Some(100.0), true), [50.0]);
        assert_eq!(size(&tracks, &items, 0.0, None, true), [30.0]);
    }

    #[test]
    fn values_out_of_range_give_finite_sizes() {
        let tracks = tracks([Px(f32::INFINITY), Fr(f32::NAN), Fr(0.0), Percent(-5.0)]);
        let sizes = size(&tracks, &[], 0.0, Some(100.0), true);
        assert!(sizes.iter().all(|size| size.is_finite() && *size >= 0.0));
    }
}
