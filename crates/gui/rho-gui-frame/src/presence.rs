//! Whether the user is at the window (`desk.a cold return opens the
//! desk`): away begins when the window loses the keyboard, the device goes
//! idle, or the machine sleeps, and a return says how long it lasted.
//! Times are the wall clock's, which runs on while the machine sleeps: a
//! laptop opened after a night is a cold return. The times away are kept
//! as far back as a due snooze reads them ([`Away`]).

use std::time::{Duration, Instant, SystemTime};

use jiff::Timestamp;
use rho_dealer::Away;

/// A jump of the wall clock past the monotonic one at least this long
/// between two looks at them is the machine waking from sleep: ages move
/// on at once, and the user was away for it.
pub(crate) const SLEPT: Duration = Duration::from_secs(60);

/// How often the window looks at the clocks without input: a wake is
/// seen within this long.
pub(crate) const TICK: Duration = Duration::from_secs(5);

/// Since when the window has been without the keyboard, and since when
/// the device has had no input; and the times the user was away before.
#[derive(Clone, Debug, Default)]
pub(crate) struct Presence {
    unfocused: Option<SystemTime>,
    idle: Option<SystemTime>,
    /// Since when the user has been away, while they are: the first of
    /// the two above.
    left: Option<SystemTime>,
    away: Away,
    /// How often the machine woke from sleep while the window ran.
    woke: u64,
}

impl Presence {
    /// The user at the window as it opens at `now`, away since their last
    /// input to the window before (`last_input`), as no window ran.
    pub(crate) fn opened(last_input: Option<Timestamp>, now: SystemTime) -> Self {
        let mut presence = Self::default();
        if let Some(last_input) = last_input {
            presence.away.was(last_input, timestamp(now));
        }
        presence
    }

    /// The window got (`true`) or lost the keyboard at `now`. Once it is
    /// back, how long it was without it.
    pub(crate) fn focused(&mut self, focused: bool, now: SystemTime) -> Option<Duration> {
        if focused {
            let away = self.unfocused.take().map(|since| away(since, now));
            self.back(now);
            return away;
        }
        self.unfocused.get_or_insert(now);
        self.left.get_or_insert(now);
        None
    }

    /// The device has had no input since `since`.
    pub(crate) fn idled(&mut self, since: SystemTime) {
        self.idle.get_or_insert(since);
        let left = self.left.get_or_insert(since);
        *left = (*left).min(since);
    }

    /// Input came back at `now`. The window comes back with it only while
    /// it has the keyboard, after how long; else its own return says.
    pub(crate) fn resumed(&mut self, now: SystemTime) -> Option<Duration> {
        let since = self.idle.take()?;
        self.back(now);
        self.unfocused.is_none().then(|| away(since, now))
    }

    /// The machine slept from `from` to `now`, by the wall clock, which
    /// jumped past the monotonic one: while the user was at the window,
    /// they were away for it, how long it says; while they were away
    /// already, their time away runs on.
    pub(crate) fn slept(&mut self, from: SystemTime, now: SystemTime) -> Option<Duration> {
        self.woke += 1;
        if !self.attended() {
            return None;
        }
        self.was_away(from, now);
        Some(away(from, now))
    }

    /// Whether the user is at the window: it has the keyboard and the
    /// device is not idle.
    pub(crate) fn attended(&self) -> bool {
        self.unfocused.is_none() && self.idle.is_none()
    }

    /// When the user was away, now too while they are.
    pub(crate) fn away(&self) -> Away {
        self.away.and_now(self.left.map(timestamp))
    }

    /// How often the machine woke from sleep while the window ran.
    pub(crate) fn woke(&self) -> u64 {
        self.woke
    }

    /// The user is at the window again at `now`, once neither holds them
    /// away.
    fn back(&mut self, now: SystemTime) {
        if self.attended()
            && let Some(left) = self.left.take()
        {
            self.was_away(left, now);
        }
    }

    fn was_away(&mut self, from: SystemTime, to: SystemTime) {
        self.away.was(timestamp(from), timestamp(to));
    }
}

/// The two clocks as last looked at: the wall clock runs on while the
/// machine sleeps, the monotonic one does not, so the one jumping past the
/// other says it slept.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Clocks {
    wall: SystemTime,
    monotonic: Instant,
}

impl Clocks {
    pub(crate) fn now() -> Self {
        Self {
            wall: SystemTime::now(),
            monotonic: Instant::now(),
        }
    }

    /// Since when the machine slept, when it slept [`SLEPT`] or longer
    /// between `self` and `now`.
    pub(crate) fn slept_since(&self, now: &Self) -> Option<SystemTime> {
        let wall = now.wall.duration_since(self.wall).unwrap_or_default();
        let monotonic = now.monotonic.saturating_duration_since(self.monotonic);
        (wall.saturating_sub(monotonic) >= SLEPT).then_some(self.wall)
    }
}

fn timestamp(at: SystemTime) -> Timestamp {
    Timestamp::try_from(at).unwrap_or(Timestamp::UNIX_EPOCH)
}

/// How long from `since` to `now`; a clock set back is no time at all.
fn away(since: SystemTime, now: SystemTime) -> Duration {
    now.duration_since(since).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);

    #[test]
    fn away_runs_from_the_first_loss_of_the_keyboard_to_its_return() {
        let start = SystemTime::now();
        let mut presence = Presence::default();
        assert_eq!(
            presence.focused(true, start),
            None,
            "the first focus is no return"
        );
        assert_eq!(presence.focused(false, start + MINUTE), None);
        assert!(!presence.attended());
        assert_eq!(presence.focused(false, start + 2 * MINUTE), None);
        assert_eq!(
            presence.focused(true, start + 12 * MINUTE),
            Some(11 * MINUTE),
            "from the first loss"
        );
        assert!(presence.attended());
        assert_eq!(
            presence.focused(true, start + 13 * MINUTE),
            None,
            "back once"
        );
    }

    /// Idle runs from the last input the device had to the next, by the
    /// wall clock: eight hours asleep after a minute idle are eight hours
    /// and a minute away, which a monotonic clock that stops in suspend
    /// counted as one minute. The window returns with the device only
    /// while it has the keyboard.
    #[test]
    fn idle_runs_from_the_last_input_to_the_next() {
        let last_input = SystemTime::now();
        let mut presence = Presence::default();
        assert_eq!(presence.resumed(last_input), None, "never idle");
        presence.idled(last_input);
        assert!(!presence.attended());
        let woke = last_input + MINUTE + 8 * 60 * MINUTE;
        assert_eq!(presence.resumed(woke), Some(8 * 60 * MINUTE + MINUTE));
        assert!(presence.attended());
        assert_eq!(presence.resumed(woke), None, "back once");

        presence.focused(false, woke);
        presence.idled(woke);
        assert_eq!(presence.resumed(woke + 20 * MINUTE), None);
        assert!(!presence.attended(), "still without the keyboard");
        assert_eq!(
            presence.focused(true, woke + 21 * MINUTE),
            Some(21 * MINUTE)
        );
    }

    /// The lid shut a few seconds after the last key, before the device
    /// counted as idle: the user was at the window as the machine slept,
    /// and away for all of it. Asleep while idle already, the time away
    /// runs on from the idle, and the return says it.
    #[test]
    fn a_sleep_at_the_window_is_time_away() {
        let shut = SystemTime::now();
        let opened = shut + 8 * 60 * MINUTE;
        let mut presence = Presence::default();
        assert_eq!(presence.slept(shut, opened), Some(8 * 60 * MINUTE));
        assert!(presence.attended());
        assert_eq!(presence.woke(), 1);
        let back = |presence: &Presence, at: SystemTime| {
            presence.away().back_at(Timestamp::try_from(at).unwrap())
        };
        assert_eq!(
            back(&presence, shut + MINUTE),
            Some(Timestamp::try_from(opened).unwrap()),
            "a reminder due in the night is brought as the lid opens"
        );

        let idle = opened + MINUTE;
        presence.idled(idle);
        assert_eq!(back(&presence, idle + MINUTE), None, "away now");
        let woke = idle + 60 * MINUTE;
        assert_eq!(presence.slept(idle + 2 * MINUTE, woke), None);
        assert_eq!(presence.woke(), 2);
        assert_eq!(presence.resumed(woke + MINUTE), Some(61 * MINUTE));
        assert_eq!(
            back(&presence, idle + MINUTE),
            Some(Timestamp::try_from(woke + MINUTE).unwrap())
        );
    }

    /// A window opens with the user away since their last input to the
    /// window before.
    #[test]
    fn a_window_opens_after_time_away() {
        let now = SystemTime::now();
        let last = Timestamp::try_from(now - 30 * MINUTE).unwrap();
        let presence = Presence::opened(Some(last), now);
        assert_eq!(
            presence.away().back_at(last),
            Some(Timestamp::try_from(now).unwrap())
        );
    }

    /// The wall clock running past the monotonic one by a minute or more
    /// is a sleep; a few seconds is a clock set right.
    #[test]
    fn a_wall_clock_jump_is_a_sleep() {
        let before = Clocks::now();
        let at = |wall: Duration, monotonic: Duration| Clocks {
            wall: before.wall + wall,
            monotonic: before.monotonic + monotonic,
        };
        let secs = Duration::from_secs;
        assert_eq!(before.slept_since(&at(secs(5), secs(5))), None);
        assert_eq!(before.slept_since(&at(secs(50), secs(5))), None);
        assert_eq!(
            before.slept_since(&at(secs(65), secs(5))),
            Some(before.wall)
        );
    }
}
