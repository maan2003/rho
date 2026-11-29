//! The window as drawn: the screens, the notch mask, the top-right status
//! bar, and the prompt over a dimmed screen.

use dioxus_native::prelude::*;
use rho_agent_hosts::hosts::{Reach, notice};
use rho_ledger::Pairing;

use crate::frame::use_frame;
use crate::pairing::UNPAIRED;
use crate::{Address, DESK, FocusNote, Lamp, Mode};

/// The frame's own rules, in the theme's tokens ([`crate::Theme`]).
pub const CSS: &str = include_str!("frame.css");

/// The whole window; the binary's root component renders it once, under
/// [`crate::use_frame_root`].
#[component]
pub fn FrameView() -> Element {
    let frame = use_frame();
    let kept = frame.kept();
    let asking = frame.asking();
    let class = if asking.is_some() {
        "frame asking"
    } else {
        "frame"
    };
    // A prompt types what it is given, so the mode says INS while one is
    // open, as rho-gui's did.
    let (mode, word) = if asking.is_some() {
        (Mode::Insert, Mode::Insert.word())
    } else {
        (frame.mode(), frame.mode_word())
    };
    let status = match frame.echo_line() {
        Some(echo) => rsx! { span { class: "echo", "{echo}" } },
        None => {
            let needed = frame.host_here();
            let hosts = frame.hosts();
            let needed = hosts
                .iter()
                .find(|host| Some(host.id) == needed)
                .map(|host| host.name.as_str());
            let notices = notice(
                hosts
                    .iter()
                    .map(|host| (host.name.as_str(), Reach::of(&host.status))),
                needed,
            )
            .into_iter()
            .map(|notice| (notice.words, if notice.alarm { "lost" } else { "quiet" }));
            let unpaired = frame.attention().read().pairing() != Pairing::Paired;
            let focus = frame.published::<FocusNote>().and_then(|note| (note.0)());
            rsx! {
                if let Some(focus) = focus {
                    span { class: "quiet", "{focus}" }
                }
                for (words, class) in notices {
                    span { class: "{class}", "{words}" }
                }
                if unpaired {
                    span { class: "quiet", "{UNPAIRED}" }
                }
            }
        }
    };
    // The desk lights the lamp while a card waits elsewhere; on the desk
    // the card is in view already.
    let lit = frame.here().is_none_or(|here| here.kind() != DESK)
        && frame.published::<Lamp>().is_some_and(|lamp| (lamp.0)());
    let css = use_hook(|| frame.css());
    rsx! {
        style { {frame.theme().tokens()} }
        style { {CSS} }
        style { {css} }
        div {
            class,
            tabindex: 0,
            onmounted: move |event| frame.rooted(event.data()),
            onkeydown: move |event| frame.keydown(&event),
            for address in kept {
                ScreenSlot { key: "{address}", address }
            }
            div { class: "notch" }
            div { class: "status",
                {status}
                if lit {
                    span { class: "lamp", "●" }
                }
                span { class: if mode == Mode::Insert { "mode ins" } else { "mode" }, "{word}" }
            }
            if let Some(open) = asking {
                div { class: "dim" }
                div { class: "prompt",
                    {
                        let answers = (open.prompt.answers)(&open.line);
                        let count = answers.len();
                        let at = if count == 0 { 0 } else { open.chosen.min(count - 1) + 1 };
                        // The rows shown keep the chosen one among them.
                        let first = open.chosen.saturating_sub(SHOWN - 1);
                        rsx! {
                            div { class: "line",
                                span { class: "question", "{open.prompt.question}" }
                                span { "{open.line}" }
                                span { class: "caret" }
                                // Only a choice among rows is counted, as in
                                // rho-gui: not a line typed whole.
                                if count > 0 && !open.prompt.completes_last_word {
                                    span { class: "count", "{at}/{count}" }
                                }
                            }
                            for (index, answer) in answers.into_iter().enumerate().skip(first).take(SHOWN) {
                                div { class: if index == open.chosen { "answer chosen" } else { "answer" },
                                    span { class: "text", "{answer.text}" }
                                    span { class: "word", "{answer.word}" }
                                    span { class: "keys", "{answer.keys}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// How many answers the prompt shows at once, as rho-gui does.
const SHOWN: usize = 8;

/// One kept screen: its hold on the frame, and the system's component.
#[component]
fn ScreenSlot(address: Address) -> Element {
    let frame = use_frame();
    let held = address.clone();
    let here = use_context_provider(move || {
        frame
            .here_of(&held)
            .expect("the frame makes a screen's hold when it opens the place")
    });
    // In `NOR` the keys are the window's: whenever the screen in view
    // leaves `INS` (`escape`, or the screen itself after a send), the
    // focus goes back from what typed to the frame.
    use_effect(move || {
        if here.shown() && (here.mode)() == Mode::Normal {
            frame.refocus();
        }
    });
    let screen = frame.screen_of(&address);
    rsx! {
        div { class: if here.shown() { "screen" } else { "screen hidden" },
            match screen {
                Some(Screen) => rsx! { Screen { address: address.clone() } },
                None => rsx! { div { class: "gone", "nothing is at {address}" } },
            }
        }
    }
}

/// Renders the other systems' insets for `address`, at the top of a
/// screen that hosts them.
#[component]
pub fn Insets(address: Address) -> Element {
    let frame = use_frame();
    rsx! {
        for Inset in frame.insets(&address) {
            Inset { address: address.clone() }
        }
    }
}
