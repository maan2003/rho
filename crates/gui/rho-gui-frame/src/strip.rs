//! A sideways swipe along a place's strip (`chat.Thread.pan
//! horizontally`): a trackpad gesture moving mostly sideways slides one
//! pane, as `alt-h` or `alt-l` does, and never chains into a second
//! however far it goes or however long its momentum carries on. A column
//! strip of a long message takes its own sideways gesture, so the window
//! hears only what no strip under the pointer scrolled.

use std::time::{Duration, Instant};

use dioxus_native::{BlitzWheelPhase, BlitzWheelSource};

/// Which way a swipe slides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Toward {
    Left,
    Right,
}

/// One gesture's sideways and up-down travel so far, and whether it slid.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Swipe {
    travel: (f64, f64),
    slid: bool,
    last: Option<Instant>,
}

impl Swipe {
    /// How far sideways, in pixels, a gesture goes before it slides: past
    /// what a hand resting on the trackpad drifts.
    const ACROSS: f64 = 120.0;
    /// A gesture slides only while it goes at least this many times as far
    /// sideways as up or down, so a vertical scroll never pans.
    const RATIO: f64 = 2.0;
    /// Wheel events further apart than this are two gestures, for devices
    /// that report no phases (a mouse's sideways wheel).
    const APART: Duration = Duration::from_millis(300);
    /// The pixels a wheel line moves, as Blitz counts one.
    pub(crate) const LINE: f64 = 20.0;

    /// Hears one wheel event, `x` and `y` in pixels as Blitz gives them (a
    /// negative `x` scrolls towards the right); says where it slides, once
    /// a gesture.
    pub(crate) fn heard(
        &mut self,
        (x, y): (f64, f64),
        phase: BlitzWheelPhase,
        source: BlitzWheelSource,
        now: Instant,
    ) -> Option<Toward> {
        // Momentum carries on the gesture its fingers began: it never
        // starts one of its own.
        let begins = (source == BlitzWheelSource::Finger && phase == BlitzWheelPhase::Started)
            || self
                .last
                .is_none_or(|last| now.duration_since(last) > Self::APART);
        if begins {
            *self = Self::default();
        }
        self.last = Some(now);
        self.travel.0 += x;
        self.travel.1 += y.abs();
        if self.slid
            || self.travel.0.abs() < Self::ACROSS
            || self.travel.0.abs() < self.travel.1 * Self::RATIO
        {
            return None;
        }
        self.slid = true;
        Some(match self.travel.0 < 0.0 {
            true => Toward::Right,
            false => Toward::Left,
        })
    }
}

#[cfg(test)]
mod tests {
    use BlitzWheelPhase::{Ended, Moved, Started};
    use BlitzWheelSource::{Finger, Momentum, Wheel};

    use super::*;

    fn ms(at: u64) -> Duration {
        Duration::from_millis(at)
    }

    /// A long sideways swipe with its momentum slides once, and the next
    /// gesture slides again; the way it scrolls is the way it slides.
    #[test]
    fn a_swipe_slides_once_however_far_it_carries() {
        let start = Instant::now();
        let mut swipe = Swipe::default();
        let mut slides = Vec::new();
        let mut at = 0;
        let mut hear = |x, phase, source| {
            at += 8;
            swipe.heard((x, 2.0), phase, source, start + ms(at))
        };
        slides.extend(hear(-10.0, Started, Finger));
        for _ in 0..40 {
            slides.extend(hear(-30.0, Moved, Finger));
        }
        slides.extend(hear(0.0, Ended, Finger));
        slides.extend(hear(-40.0, Started, Momentum));
        for _ in 0..40 {
            slides.extend(hear(-40.0, Moved, Momentum));
        }
        slides.extend(hear(0.0, Ended, Momentum));
        assert_eq!(slides, [Toward::Right], "one gesture, one slide");
        slides.extend(hear(15.0, Started, Finger));
        for _ in 0..10 {
            slides.extend(hear(20.0, Moved, Finger));
        }
        assert_eq!(slides, [Toward::Right, Toward::Left]);
    }

    /// Short of the distance, or as much up and down as sideways, nothing
    /// slides: a diagonal scroll through a thread stays in the thread.
    #[test]
    fn a_short_or_diagonal_gesture_does_not_slide() {
        let start = Instant::now();
        let mut swipe = Swipe::default();
        assert_eq!(swipe.heard((-60.0, 0.0), Started, Finger, start), None);
        assert_eq!(
            swipe.heard((-59.0, 0.0), Moved, Finger, start + ms(8)),
            None
        );
        let mut swipe = Swipe::default();
        for step in 0..20 {
            let heard = swipe.heard((-30.0, 20.0), Moved, Finger, start + ms(step * 8));
            assert_eq!(heard, None, "step {step}");
        }
    }

    /// A mouse's sideways wheel has no phases: notches close together are
    /// one gesture, and a pause starts another.
    #[test]
    fn wheel_notches_apart_are_two_gestures() {
        let start = Instant::now();
        let mut swipe = Swipe::default();
        let notch = |swipe: &mut Swipe, at| {
            swipe.heard((-3.0 * Swipe::LINE, 0.0), Moved, Wheel, start + ms(at))
        };
        assert_eq!(notch(&mut swipe, 0), None);
        assert_eq!(notch(&mut swipe, 50), Some(Toward::Right));
        assert_eq!(notch(&mut swipe, 100), None);
        assert_eq!(notch(&mut swipe, 500), None);
        assert_eq!(notch(&mut swipe, 550), Some(Toward::Right));
    }
}
