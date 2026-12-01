//! When the user was away from the window, as far back as a due snooze
//! still reads it. A snooze that came due while they were away is not yet
//! brought them: it is live from when they are back
//! ([`crate::curve::LIVE_WINDOW`]), so after a night with the lid shut it
//! still deals first and chimes.

use jiff::Timestamp;

use crate::curve::LIVE_WINDOW;

/// Each time the user was away from the window, by the wall clock, the
/// oldest first: the window without the keyboard, the device idle or
/// asleep, or no window at all between two runs. The last may run on:
/// they are away now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Away {
    spans: Vec<Span>,
    /// Since when they have been away, while they are.
    now: Option<Timestamp>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    from: Timestamp,
    to: Timestamp,
}

impl Away {
    /// The user was away from `from` until `to`, when they came back. A
    /// time away that ended a [`LIVE_WINDOW`] before is forgotten: what
    /// came due in it was live and is no longer either way.
    pub fn was(&mut self, from: Timestamp, to: Timestamp) {
        if from < to {
            self.spans.push(Span { from, to });
        }
        let forgotten = to.checked_sub(LIVE_WINDOW).unwrap_or(Timestamp::MIN);
        self.spans.retain(|span| span.to > forgotten);
    }

    /// The same, with the user away since `since`, now.
    pub fn and_now(&self, since: Option<Timestamp>) -> Self {
        Self {
            spans: self.spans.clone(),
            now: since,
        }
    }

    /// When the user was first at the window at or after `at`: `at` itself
    /// when they were there, the end of the time away it fell in, or
    /// `None` while they are away still.
    pub fn back_at(&self, at: Timestamp) -> Option<Timestamp> {
        let mut back = at;
        // Times away may meet or overlap: each moves the return on.
        while let Some(span) = self
            .spans
            .iter()
            .find(|span| span.from <= back && back < span.to)
        {
            back = span.to;
        }
        match self.now {
            Some(since) if since <= back => None,
            _ => Some(back),
        }
    }
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::*;

    fn at(minute: i64) -> Timestamp {
        Timestamp::UNIX_EPOCH + SignedDuration::from_mins(10_000 + minute)
    }

    /// At the window, the user is back at once; away, at the end of the
    /// time away, through times away that meet; away now, not yet.
    #[test]
    fn the_user_is_back_at_the_end_of_the_time_away() {
        let mut away = Away::default();
        away.was(at(10), at(20));
        away.was(at(20), at(30));
        away.was(at(50), at(55));
        assert_eq!(away.back_at(at(5)), Some(at(5)), "at the window");
        assert_eq!(away.back_at(at(10)), Some(at(30)), "through both");
        assert_eq!(away.back_at(at(25)), Some(at(30)));
        assert_eq!(away.back_at(at(30)), Some(at(30)), "back then");
        assert_eq!(away.back_at(at(40)), Some(at(40)));
        let now = away.and_now(Some(at(60)));
        assert_eq!(now.back_at(at(52)), Some(at(55)));
        assert_eq!(now.back_at(at(58)), Some(at(58)), "before they left");
        assert_eq!(now.back_at(at(61)), None, "away still");
        assert_eq!(now.back_at(at(60)), None);
    }

    /// A time away that ended an hour before the last is forgotten, and
    /// what came due in it is as if the user were there.
    #[test]
    fn a_time_away_long_over_is_forgotten() {
        let mut away = Away::default();
        away.was(at(0), at(10));
        away.was(at(100), at(110));
        assert_eq!(away.back_at(at(5)), Some(at(5)));
        assert_eq!(away.back_at(at(105)), Some(at(110)));
    }
}
