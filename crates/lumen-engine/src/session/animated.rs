//! The styles of a frame with its animations and transitions applied, kept from one frame to
//! the next.
//!
//! Animations change the style of few elements, but layout reads one style per node. Copying
//! every base style each frame costs as much as the page is large; instead the animated copy
//! is kept, and each frame restores from the base styles only the entries the last frame
//! changed before applying the new values.

use lumen_css::ComputedStyle;

/// Base styles with the animated values of the current frame (see the module comment).
#[derive(Debug, Default)]
pub(super) struct AnimatedStyles {
    styles: Vec<ComputedStyle>,
    /// Entries that may differ from the base styles, sorted and without repeats.
    touched: Vec<usize>,
    /// Whether every entry outside `touched` equals the base styles.
    synced: bool,
}

/// What [`AnimatedStyles::update`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct AnimatedFrame {
    /// Whether the frame draws [`AnimatedStyles::styles`]; when false no animation or
    /// transition changes a style and the base styles hold.
    pub(super) animated: bool,
    /// Whether the styles to draw may differ from those of the last frame with the same base
    /// styles.
    pub(super) changed: bool,
}

impl AnimatedFrame {
    const fn base(changed: bool) -> Self {
        Self {
            animated: false,
            changed,
        }
    }
}

impl AnimatedStyles {
    /// The base styles changed: the next update copies them again.
    pub(super) fn invalidate(&mut self) {
        self.synced = false;
    }

    /// Releases the copy when nothing is animated.
    fn release(&mut self) {
        self.styles = Vec::new();
        self.touched = Vec::new();
        self.synced = false;
    }

    /// The styles of the last [`update`](Self::update) that returned
    /// [`AnimatedFrame::Animated`].
    pub(super) fn styles(&self) -> &[ComputedStyle] {
        &self.styles
    }

    /// Brings the copy to `base` and calls `apply`, which writes the animated values and pushes
    /// the index of each entry it writes into the given list. Without animations or
    /// transitions (`animating` false), or when `apply` writes nothing, the copy is released.
    pub(super) fn update(
        &mut self,
        base: &[ComputedStyle],
        animating: bool,
        apply: impl FnOnce(&mut [ComputedStyle], &mut Vec<usize>),
    ) -> AnimatedFrame {
        if !animating {
            let was_animated = !self.touched.is_empty();
            self.release();
            return AnimatedFrame::base(was_animated);
        }
        let previous = if self.synced && self.styles.len() == base.len() {
            // Restore what the last frame changed, keeping it to compare.
            let previous: Vec<(usize, ComputedStyle)> = self
                .touched
                .iter()
                .filter_map(|&i| {
                    let restored = base.get(i)?.clone();
                    let old = std::mem::replace(self.styles.get_mut(i)?, restored);
                    Some((i, old))
                })
                .collect();
            Some(previous)
        } else {
            self.styles.clear();
            self.styles.extend_from_slice(base);
            self.synced = true;
            None
        };
        let mut touched = std::mem::take(&mut self.touched);
        touched.clear();
        apply(&mut self.styles, &mut touched);
        touched.retain(|&i| i < self.styles.len());
        touched.sort_unstable();
        touched.dedup();
        // An entry written with its base value is no different from the base.
        touched.retain(|&i| base.get(i) != self.styles.get(i));
        self.touched = touched;
        if self.touched.is_empty() {
            // Without a previous copy the last frame drew the base styles too.
            let was_animated = previous.is_some_and(|p| !p.is_empty());
            self.release();
            return AnimatedFrame::base(was_animated);
        }
        let changed = previous.is_none_or(|previous| {
            previous.len() != self.touched.len()
                || previous
                    .iter()
                    .zip(&self.touched)
                    .any(|((i, old), j)| i != j || self.styles.get(*j) != Some(old))
        });
        AnimatedFrame {
            animated: true,
            changed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANIMATED_CHANGED: AnimatedFrame = AnimatedFrame {
        animated: true,
        changed: true,
    };
    const ANIMATED_SAME: AnimatedFrame = AnimatedFrame {
        animated: true,
        changed: false,
    };

    fn base(n: usize) -> Vec<ComputedStyle> {
        vec![ComputedStyle::default(); n]
    }

    fn set_opacity(index: usize, value: f32) -> impl FnOnce(&mut [ComputedStyle], &mut Vec<usize>) {
        move |styles, touched| {
            styles[index].opacity = value;
            touched.push(index);
        }
    }

    #[test]
    fn only_written_entries_differ_from_the_base() {
        let base = base(4);
        let mut animated = AnimatedStyles::default();
        let frame = animated.update(&base, true, set_opacity(2, 0.5));
        assert_eq!(frame, ANIMATED_CHANGED);
        assert_eq!(animated.styles()[2].opacity, 0.5);

        // The next frame animates another entry: the first one is restored.
        let frame = animated.update(&base, true, set_opacity(1, 0.25));
        assert_eq!(frame, ANIMATED_CHANGED);
        assert_eq!(animated.styles()[2], base[2]);
        assert_eq!(animated.styles()[1].opacity, 0.25);
    }

    #[test]
    fn the_same_values_again_are_not_a_change() {
        let base = base(3);
        let mut animated = AnimatedStyles::default();
        animated.update(&base, true, set_opacity(0, 0.5));
        let frame = animated.update(&base, true, set_opacity(0, 0.5));
        assert_eq!(frame, ANIMATED_SAME);
        let frame = animated.update(&base, true, set_opacity(0, 0.6));
        assert_eq!(frame, ANIMATED_CHANGED);
    }

    #[test]
    fn new_base_styles_are_copied_again() {
        let mut base = base(3);
        let mut animated = AnimatedStyles::default();
        animated.update(&base, true, set_opacity(0, 0.5));
        base[1].opacity = 0.1;
        animated.invalidate();
        let frame = animated.update(&base, true, set_opacity(0, 0.5));
        assert_eq!(frame, ANIMATED_CHANGED);
        assert_eq!(animated.styles()[1].opacity, 0.1);
    }

    #[test]
    fn nothing_animated_releases_the_copy() {
        let base = base(3);
        let mut animated = AnimatedStyles::default();
        animated.update(&base, true, set_opacity(0, 0.5));
        assert_eq!(
            animated.update(&base, false, |_, _| {}),
            AnimatedFrame::base(true),
            "the last frame was animated"
        );
        assert!(animated.styles().is_empty());
        // Writing base values is no animation either.
        let unchanged = base[0].opacity;
        assert_eq!(
            animated.update(&base, true, set_opacity(0, unchanged)),
            AnimatedFrame::base(false)
        );
        assert!(animated.styles().is_empty());
    }

    #[test]
    fn out_of_range_writes_are_ignored() {
        let base = base(2);
        let mut animated = AnimatedStyles::default();
        let frame = animated.update(&base, true, |_, touched| touched.push(99));
        assert_eq!(frame, AnimatedFrame::base(false));
    }
}
