//! The time the notes' words are said at: ages and reminders move on the
//! minute, as the window stays open.

use dioxus_native::prelude::*;
use jiff::Zoned;
use rho_gui2_frame::Frame;

/// Now, as of the last whole minute: read it, and the screen is drawn
/// again when the next minute starts.
pub(crate) fn use_minute(frame: Frame) -> Signal<Zoned> {
    let now = use_signal(Zoned::now);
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
