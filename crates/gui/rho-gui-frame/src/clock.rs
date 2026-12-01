//! The time a screen's words are said at: ages, reminders and snoozes
//! move on the minute, as the window stays open, and at once as the
//! machine wakes from sleep.

use dioxus_native::prelude::*;
use jiff::Zoned;

use crate::Frame;

/// Now, as of the last whole minute: read it, and the screen is drawn
/// again when the next minute starts.
pub fn use_minute(frame: Frame) -> Signal<Zoned> {
    let now = use_signal(Zoned::now);
    // The minute's timer stood still while the machine slept: a wake says
    // the time at once.
    let woke = use_memo(move || frame.woke());
    use_effect(move || {
        if woke() > 0 {
            let mut now = now;
            now.set(Zoned::now());
        }
    });
    use_hook(move || {
        spawn(async move {
            let mut now = now;
            loop {
                let second = Zoned::now().timestamp().as_millisecond().rem_euclid(60_000);
                let left = std::time::Duration::from_millis((60_000 - second) as u64);
                // The timer is made on the runtime: the window's thread has
                // no reactor.
                let tick = frame
                    .runtime()
                    .spawn(async move { tokio::time::sleep(left).await });
                if tick.await.is_err() {
                    return;
                }
                now.set(Zoned::now());
            }
        });
    });
    now
}
