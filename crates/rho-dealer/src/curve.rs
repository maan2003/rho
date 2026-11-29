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
/// A project mail addressed to the user: an ask, result, or stop.
pub const AGENT_BLOCKED_HEAD_START: f64 = 1.0;
/// A note's reminder come due: the user asked to be brought it then, so
/// it presses as mail addressed to them does, lighting the lamp at once.
pub const REMINDER_HEAD_START: f64 = 1.0;
/// How many days before a deadline it starts to press, when the user did
/// not say.
pub const DEADLINE_LEAD_DAYS: u32 = 3;
/// An agent's reply this soon after the user's own message reaches them
/// through a snooze: they are in that conversation.
pub const REPLY_BREAKTHROUGH: SignedDuration = SignedDuration::from_hours(1);
/// How long a skipped card stays behind the rest, unless its source moves.
pub const SKIP_HOLD: SignedDuration = SignedDuration::from_mins(30);
/// Half a curve unit is enough to mark the hand visibly dirty without
/// turning every newly-ripe reminder into persistent chrome.
pub const LAMP_THRESHOLD: f64 = 0.5;
/// At 1.2 curve units waiting mail chimes after 24 minutes unnoticed
/// (`AGENT_BLOCKED_HEAD_START` plus the slope), and mail in a thread the
/// user wrote in chimes at once while the recency bonus is above 0.2, the
/// first 38 minutes after they wrote. Sound therefore marks pressure, not
/// every new card.
pub const CHIME_THRESHOLD: f64 = 1.2;
/// The thread the user just wrote in gains 1.5 curve units: as much as
/// three hours of waiting, so the answer to active work deals ahead of
/// mail that has waited less. On its own it stays above the 1.2 chime
/// threshold for about 6 minutes and above the 0.5 lamp threshold for
/// about 25.
pub const AGENT_RECENCY_BONUS: f64 = 1.5;
/// The nudge is gone within the hour and falls steeply from the start
/// (quadratic: 0.375 left at 30 minutes), so "just spoke to" means minutes,
/// not a hidden hour-long preference.
pub const AGENT_RECENCY_WINDOW: SignedDuration = SignedDuration::from_hours(1);

fn days(from: Timestamp, to: Timestamp) -> f64 {
    to.duration_since(from).as_secs_f64() / 86_400.0
}

/// How a card's pressure moves with time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Curve {
    /// Someone waits on the user: rises from a head start by
    /// [`WAITING_SLOPE_PER_DAY`] for every day since `since`.
    Waiting { head_start: f64, since: Timestamp },
    /// Due at `by`: shows `lead_days` before, rises to it, and jumps over
    /// everything once it has passed.
    Deadline { by: Timestamp, lead_days: u32 },
}

impl Curve {
    pub fn priority(&self, now: Timestamp) -> f64 {
        match *self {
            Self::Waiting { head_start, since } => {
                head_start + WAITING_SLOPE_PER_DAY * days(since, now).max(0.0)
            }
            Self::Deadline { by, lead_days } => {
                let late = days(by, now);
                let lead = f64::from(lead_days.max(1));
                match late {
                    late if late < -lead => f64::NEG_INFINITY,
                    late if late <= 0.0 => late / lead,
                    late => 1_000_000.0 + late,
                }
            }
        }
    }

    /// The words for where the curve stands: `reason` with its `{age}`
    /// filled in, or the curve's own words for a deadline.
    pub fn label(&self, reason: &str, now: Timestamp) -> String {
        match *self {
            Self::Waiting { since, .. } => reason.replace("{age}", &age(since, now)),
            Self::Deadline { by, .. } => match days(by, now) {
                late if late > 0.0 => format!("deadline · {}d late", late.floor() as u64),
                late => format!("deadline · {}d", (-late).ceil() as u64),
            },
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
            Self::Deadline { by, .. } => {
                let day = |days: f64| SignedDuration::from_secs(days as i64 * 86_400);
                match days(by, now) {
                    late if late > 0.0 => after(day(late.floor() + 1.0), by),
                    // Due today only for the moment it is due.
                    0.0 => after(SignedDuration::from_nanos(1), by),
                    late => after(-day((-late).ceil() - 1.0), by),
                }
            }
        }
    }

    /// The curve as if the time the window slept through had not passed:
    /// waiting starts later by what `slept` says was slept through since
    /// it began. The chime hears waiting the user could have noticed, so a
    /// night asleep does not ring the moment the window wakes; a deadline
    /// is a time on the clock, sleep or not.
    pub fn awake(self, slept: impl FnOnce(Timestamp) -> SignedDuration) -> Self {
        match self {
            Self::Waiting { head_start, since } => Self::Waiting {
                head_start,
                since: since + slept(since).max(SignedDuration::ZERO),
            },
            deadline @ Self::Deadline { .. } => deadline,
        }
    }

    /// The moments at which this curve jumps rather than slides: a
    /// deadline coming into view or passing.
    pub(crate) fn steps(&self) -> Vec<Timestamp> {
        match *self {
            Self::Waiting { .. } => Vec::new(),
            Self::Deadline { by, lead_days } => vec![
                by - SignedDuration::from_hours(24 * i64::from(lead_days.max(1))),
                by,
            ],
        }
    }
}

/// What the user having just written to an agent adds to its card.
pub fn recency_bonus(last: Timestamp, now: Timestamp) -> f64 {
    fading(last, now, AGENT_RECENCY_WINDOW, AGENT_RECENCY_BONUS)
}

/// `size` at `from`, falling quadratically to nothing over `window`.
pub(crate) fn fading(from: Timestamp, now: Timestamp, window: SignedDuration, size: f64) -> f64 {
    let elapsed = now.duration_since(from).clamp(SignedDuration::ZERO, window);
    let remaining = 1.0 - elapsed.as_secs_f64() / window.as_secs_f64();
    size * remaining * remaining
}

/// How long since `since`, in the words every screen says it in: minutes
/// under an hour, then tenths of an hour, then tenths of a day, each the
/// nearest. A card's words and an agent's on its thread both say this.
pub fn age(since: Timestamp, now: Timestamp) -> String {
    let (count, unit) = age_step(since, now);
    match unit {
        AgeUnit::Minute if count == 0 => "now".to_owned(),
        AgeUnit::Minute => format!("{count}m"),
        AgeUnit::TenthHour => format!("{}.{}h", count / 10, count % 10),
        AgeUnit::TenthDay => format!("{}.{}d", count / 10, count % 10),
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

    /// Where the next unit takes over.
    fn until(self) -> i64 {
        match self {
            Self::Minute => 3_600_000,
            Self::TenthHour => 86_400_000,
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
    /// unit, a day less to go, a deadline passing and a day late.
    #[test]
    fn the_words_hold_until_they_say_something_new() {
        let hours = |hours: i64| hours * 3_600;
        let waiting = Curve::Waiting {
            head_start: 1.0,
            since: noon(),
        };
        let by = noon() + SignedDuration::from_hours(26);
        let deadline = Curve::Deadline { by, lead_days: 3 };
        let curves = [
            (
                waiting,
                [
                    (-60, hours(3)),
                    (hours(23), hours(25)),
                    (hours(34), hours(62)),
                ],
            ),
            (
                deadline,
                [
                    (0, hours(3)),
                    (hours(25), hours(27)),
                    (hours(49), hours(51)),
                ],
            ),
        ];
        let words = |curve: Curve, at: Timestamp| curve.label("waits · {age}", at);
        let mut checked = vec![by, by - SignedDuration::from_secs(1)];
        for (curve, spans) in curves {
            for (from, to) in spans {
                checked.clear();
                checked.extend(
                    (from..to)
                        .step_by(7)
                        .map(|secs| noon() + SignedDuration::from_secs(secs)),
                );
                if curve == deadline {
                    checked.extend([by, by - SignedDuration::from_secs(1)]);
                }
                for &at in &checked {
                    let until = curve.label_until(at);
                    let said = words(curve, at);
                    assert!(until > at, "{curve:?} at {at}");
                    let last = until - SignedDuration::from_nanos(1);
                    assert_eq!(words(curve, last), said, "{curve:?} from {at} to {last}");
                    let between = at + last.duration_since(at) / 2;
                    assert_eq!(words(curve, between), said, "{curve:?} at {between}");
                    assert_ne!(words(curve, until), said, "{curve:?} at {until}, from {at}");
                }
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
            "needs reply · 2.0d"
        );
        let hour_ago = Curve::Waiting {
            head_start: AGENT_BLOCKED_HEAD_START,
            since: ago(1.0 / 24.0),
        };
        assert!((hour_ago.priority(noon()) - (AGENT_BLOCKED_HEAD_START + 0.5)).abs() < 1e-9);
    }

    /// Time slept through does not press: an ask that waited an hour, half
    /// of it with the window asleep, presses as half an hour awake does.
    /// What the window was asleep for is asked from when the wait began,
    /// and a deadline keeps its clock.
    #[test]
    fn waiting_slept_through_does_not_press() {
        let waiting = Curve::Waiting {
            head_start: AGENT_BLOCKED_HEAD_START,
            since: ago(1.0 / 24.0),
        };
        let asked = std::cell::Cell::new(None);
        let awake = waiting.awake(|since| {
            asked.set(Some(since));
            SignedDuration::from_mins(30)
        });
        assert_eq!(asked.get(), Some(ago(1.0 / 24.0)));
        let half_hour = AGENT_BLOCKED_HEAD_START + WAITING_SLOPE_PER_DAY / 48.0;
        assert!((awake.priority(noon()) - half_hour).abs() < 1e-9);
        assert_eq!(
            waiting.awake(|_| SignedDuration::from_mins(-5)),
            waiting,
            "a clock set back sleeps no time"
        );
        let deadline = Curve::Deadline {
            by: ago(-1.0),
            lead_days: 3,
        };
        assert_eq!(deadline.awake(|_| SignedDuration::from_hours(9)), deadline);
    }

    #[test]
    fn a_deadline_shows_its_lead_ahead_and_jumps_once_late() {
        let deadline = |days: f64, lead_days| Curve::Deadline {
            by: ago(-days),
            lead_days,
        };
        assert_eq!(deadline(5.0, 3).priority(noon()), f64::NEG_INFINITY);
        assert_eq!(deadline(2.0, 4).priority(noon()), -0.5);
        assert_eq!(deadline(-1.0, 4).priority(noon()), 1_000_001.0);
        assert_eq!(deadline(2.0, 4).label("", noon()), "deadline · 2d");
        assert_eq!(deadline(-1.0, 4).label("", noon()), "deadline · 1d late");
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
            (59 * minute + 30_000, "60m", hour),
            (hour, "1.0h", hour + 3 * minute),
            (hour + 3 * minute, "1.1h", hour + 9 * minute),
            (day - 1, "24.0h", day),
            (day, "1.0d", day + day / 20),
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
