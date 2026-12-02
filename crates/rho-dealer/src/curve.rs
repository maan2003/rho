//! How a card's pressure moves with time.
//!
//! These are deliberately all in one place: rho has one user, so policy
//! changes are edits, not a configuration system. A card carries its
//! curve rather than a score, and the curve is read at the moment the hand
//! is ranked, so waiting moves a card without anything being made again.
//! The cases these serve are in `cases.md`.

use jiff::{SignedDuration, Timestamp};

/// Someone waiting on the user rises this much a day: half a unit an
/// hour, so a thread left waiting overtakes a newer one in the end and
/// none starves.
pub const WAITING_SLOPE_PER_DAY: f64 = 12.0;
/// An agent's mail addressed to the user: an ask, result, or stop.
pub const AGENT_BLOCKED_HEAD_START: f64 = 1.0;
/// A card whose thread holds Draft words the user has not sent: it
/// presses as though it had waited half a day longer, so an answer they
/// began comes back before new asks of the same weight, and a backlog
/// that has waited days still comes first.
pub const DRAFT_BOOST: f64 = 6.0;
/// The head start of a card that is only Draft words: nobody else waits
/// on it, and its boost ([`DRAFT_BOOST`]) is what it presses with.
pub const DRAFT_HEAD_START: f64 = 0.0;
/// A `🔒` local thread's reminder come due: the user asked to be brought
/// it then, so it presses as mail addressed to them does.
pub const REMINDER_HEAD_START: f64 = 1.0;
/// How long a card stays live: a thread the user wrote in this recently,
/// or a reminder this soon after it came due, or after the user was back
/// at the window when it came due while they were away
/// ([`crate::Away`]). A live card deals ahead of
/// every card that is not, newest first, and it chimes as it arrives, so
/// `space-j` after a chime deals what chimed (`deal.Card`). Waiting from
/// before, or from a night away, is never live: a backlog does not chime.
pub const LIVE_WINDOW: SignedDuration = SignedDuration::from_hours(1);
/// How long a card had to be in view for skipping it to count as having
/// read it; less is a glance.
pub const READ_DWELL: std::time::Duration = std::time::Duration::from_secs(3);
/// How long a skip after a glance holds the card out of the deal.
pub const GLANCE_SKIP: SignedDuration = SignedDuration::from_mins(5);
/// How long each skip after reading holds the card out of the deal, the
/// first first, while the card says what it said: skipping the same words
/// again holds them longer, up to the last.
pub const READ_SKIPS: [SignedDuration; 4] = [
    SignedDuration::from_mins(20),
    SignedDuration::from_mins(40),
    SignedDuration::from_mins(60),
    SignedDuration::from_mins(120),
];

fn days(from: Timestamp, to: Timestamp) -> f64 {
    to.duration_since(from).as_secs_f64() / 86_400.0
}

/// How a card's pressure moves with time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Curve {
    /// Someone waits on the user: rises from a head start by
    /// [`WAITING_SLOPE_PER_DAY`] for every day since `since`.
    Waiting { head_start: f64, since: Timestamp },
}

impl Curve {
    pub fn priority(&self, now: Timestamp) -> f64 {
        match *self {
            Self::Waiting { head_start, since } => {
                head_start + WAITING_SLOPE_PER_DAY * days(since, now).max(0.0)
            }
        }
    }

    /// The words for where the curve stands: `reason` with its `{age}`
    /// filled in.
    pub fn label(&self, reason: &str, now: Timestamp) -> String {
        match *self {
            Self::Waiting { since, .. } => reason.replace("{age}", &age(since, now)),
        }
    }

    /// Until when the curve's words stay what they say at `now`
    /// ([`Curve::label`]): from then on they say something new.
    pub fn label_until(&self, now: Timestamp) -> Timestamp {
        let after = |duration: SignedDuration, from: Timestamp| {
            from.checked_add(duration).unwrap_or(Timestamp::MAX)
        };
        match *self {
            Self::Waiting { since, .. } => {
                let (count, unit) = age_step(since, now);
                let size = unit.millis();
                let next = match (unit, count) {
                    (AgeUnit::Minute, 0) => size,
                    _ => count * size + size / 2,
                };
                after(SignedDuration::from_millis(next.min(unit.until())), since)
            }
        }
    }
}

/// How long since `since`, in the words every screen says it in: minutes
/// under an hour, then tenths of an hour, then tenths of a day, each the
/// nearest, a whole one without its tenth (`2h`, not `2.0h`). What rounds
/// to the next unit's one is said in it: `1h`, not `60m`, and `1d`, not
/// `24h`. A card's words and an agent's on its thread both say this.
pub fn age(since: Timestamp, now: Timestamp) -> String {
    let (count, unit) = age_step(since, now);
    let tenths = |unit: &str| match count % 10 {
        0 => format!("{}{unit}", count / 10),
        tenth => format!("{}.{tenth}{unit}", count / 10),
    };
    match unit {
        AgeUnit::Minute if count == 0 => "now".to_owned(),
        AgeUnit::Minute => format!("{count}m"),
        AgeUnit::TenthHour => tenths("h"),
        AgeUnit::TenthDay => tenths("d"),
    }
}

#[derive(Clone, Copy)]
enum AgeUnit {
    Minute,
    TenthHour,
    TenthDay,
}

impl AgeUnit {
    fn millis(self) -> i64 {
        match self {
            Self::Minute => 60_000,
            Self::TenthHour => 360_000,
            Self::TenthDay => 8_640_000,
        }
    }

    /// Where the next unit takes over: where this one's nearest count
    /// would come to the next one's one, `60m` or `24.0h`.
    fn until(self) -> i64 {
        match self {
            Self::Minute => 3_570_000,
            Self::TenthHour => 86_220_000,
            Self::TenthDay => i64::MAX,
        }
    }
}

/// The nearest count of the unit `now - since` is said in. In whole
/// milliseconds, so the moment the words change is exact.
fn age_step(since: Timestamp, now: Timestamp) -> (i64, AgeUnit) {
    let elapsed = now
        .duration_since(since)
        .as_millis()
        .clamp(0, i128::from(i64::MAX / 2)) as i64;
    let unit = [AgeUnit::Minute, AgeUnit::TenthHour, AgeUnit::TenthDay]
        .into_iter()
        .find(|unit| elapsed < unit.until())
        .expect("the last unit has no end");
    let size = unit.millis();
    let count = if matches!(unit, AgeUnit::Minute) && elapsed < size {
        0
    } else {
        (elapsed + size / 2) / size
    };
    (count, unit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noon() -> Timestamp {
        "2026-08-23T12:00:00Z".parse().unwrap()
    }

    fn ago(days: f64) -> Timestamp {
        noon() - SignedDuration::from_secs_f64(days * 86_400.0)
    }

    /// A curve's words stay what they say until the time it says they
    /// hold until, and say something new from then: across each change of
    /// unit.
    #[test]
    fn the_words_hold_until_they_say_something_new() {
        let hours = |hours: i64| hours * 3_600;
        let curve = Curve::Waiting {
            head_start: 1.0,
            since: noon(),
        };
        let words = |at: Timestamp| curve.label("waits · {age}", at);
        for (from, to) in [
            (-60, hours(3)),
            (hours(23), hours(25)),
            (hours(34), hours(62)),
        ] {
            for at in (from..to)
                .step_by(7)
                .map(|secs| noon() + SignedDuration::from_secs(secs))
            {
                let until = curve.label_until(at);
                let said = words(at);
                assert!(until > at, "at {at}");
                let last = until - SignedDuration::from_nanos(1);
                assert_eq!(words(last), said, "from {at} to {last}");
                let between = at + last.duration_since(at) / 2;
                assert_eq!(words(between), said, "at {between}");
                assert_ne!(words(until), said, "at {until}, from {at}");
            }
        }
    }

    #[test]
    fn someone_waiting_rises_half_a_unit_an_hour() {
        let waiting = Curve::Waiting {
            head_start: AGENT_BLOCKED_HEAD_START,
            since: ago(2.0),
        };
        assert_eq!(
            waiting.priority(noon()),
            AGENT_BLOCKED_HEAD_START + 2.0 * WAITING_SLOPE_PER_DAY
        );
        assert_eq!(
            waiting.label("needs reply · {age}", noon()),
            "needs reply · 2d"
        );
        let hour_ago = Curve::Waiting {
            head_start: AGENT_BLOCKED_HEAD_START,
            since: ago(1.0 / 24.0),
        };
        assert!((hour_ago.priority(noon()) - (AGENT_BLOCKED_HEAD_START + 0.5)).abs() < 1e-9);
    }

    #[test]
    fn an_age_says_the_nearest_count_and_changes_halfway_to_the_next() {
        let since = noon();
        let at = |millis: i64| since + SignedDuration::from_millis(millis);
        let minute = 60_000;
        let hour = 60 * minute;
        let day = 24 * hour;
        for (elapsed, words, changes) in [
            (0, "now", minute),
            (30_000, "now", minute),
            (59_999, "now", minute),
            (60_000, "1m", 90_000),
            (59 * minute + 29_999, "59m", 59 * minute + 30_000),
            (59 * minute + 30_000, "1h", hour + 3 * minute),
            (hour, "1h", hour + 3 * minute),
            (hour + 3 * minute, "1.1h", hour + 9 * minute),
            (2 * hour, "2h", 2 * hour + 3 * minute),
            (23 * hour + 56 * minute, "23.9h", 23 * hour + 57 * minute),
            (23 * hour + 57 * minute, "1d", day + day / 20),
            (day, "1d", day + day / 20),
            (day + day / 20, "1.1d", day + 3 * day / 20),
            (48 * day + 10 * hour, "48.4d", 48 * day + day * 45 / 100),
        ] {
            assert_eq!(age(since, at(elapsed)), words, "at {elapsed}ms");
            let next = at(changes);
            assert_ne!(age(since, next), words, "it changes at {next}");
            let before = next - SignedDuration::from_millis(1);
            assert_eq!(age(since, before), words, "not before {next}");
        }
        // A clock behind the host's says no age yet, and moves on with it.
        assert_eq!(age(since, at(-5_000)), "now");
    }
}
