//! Whether the user is at the window (`desk.a cold return opens the
//! desk`): away begins when the window loses the keyboard or the device
//! goes idle, and a return says how long it lasted. Times are the wall
//! clock's, which runs on while the machine sleeps: a laptop opened after
//! a night is a cold return.

use std::time::{Duration, SystemTime};

/// Since when the window has been without the keyboard, and since when
/// the device has had no input.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Presence {
    unfocused: Option<SystemTime>,
    idle: Option<SystemTime>,
}

impl Presence {
    /// The window got (`true`) or lost the keyboard at `now`. Once it is
    /// back, how long it was without it.
    pub(crate) fn focused(&mut self, focused: bool, now: SystemTime) -> Option<Duration> {
        if focused {
            return self.unfocused.take().map(|since| away(since, now));
        }
        self.unfocused.get_or_insert(now);
        None
    }

    /// The device has had no input since `since`.
    pub(crate) fn idled(&mut self, since: SystemTime) {
        self.idle.get_or_insert(since);
    }

    /// Input came back at `now`. The window comes back with it only while
    /// it has the keyboard, after how long; else its own return says.
    pub(crate) fn resumed(&mut self, now: SystemTime) -> Option<Duration> {
        let since = self.idle.take()?;
        self.unfocused.is_none().then(|| away(since, now))
    }

    /// Whether the user is at the window: it has the keyboard and the
    /// device is not idle.
    pub(crate) fn attended(&self) -> bool {
        self.unfocused.is_none() && self.idle.is_none()
    }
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
}
