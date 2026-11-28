//! The window as drawn: the screens, the notch mask, the top-right status
//! bar, and the prompt over a dimmed screen.

use dioxus_native::prelude::*;
use rho_agent_hosts::hosts::HostStatus;

use crate::frame::use_frame;
use crate::{Address, Behaviour, Here, Mode};

/// The design tokens (`product/design.md`) as CSS custom properties. A
/// screen styles itself with `var(--quiet)` and the rest, and an island
/// (rho-gui2-content) starts from them too, so the tokens have one home.
pub const TOKENS: &str = include_str!("tokens.css");

/// The frame's own rules, in the [`TOKENS`].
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
    let mode = frame.mode();
    let status = match frame.echo_line() {
        Some(echo) => rsx! { span { class: "echo", "{echo}" } },
        None => {
            let notices = frame
                .hosts()
                .into_iter()
                .filter_map(|host| match host.status {
                    HostStatus::Recovering(_) | HostStatus::Disconnected(_) => {
                        Some((format!("{} away", host.name), "quiet"))
                    }
                    HostStatus::Unenrolled(_) => Some((format!("{} needs you", host.name), "lost")),
                    HostStatus::Online | HostStatus::Connecting => None,
                });
            rsx! {
                for (words, class) in notices {
                    span { class: "{class}", "{words}" }
                }
            }
        }
    };
    let css = use_hook(|| frame.css());
    rsx! {
        style { {TOKENS} }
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
                span { class: if mode == Mode::Insert { "mode ins" } else { "mode" }, "{mode.word()}" }
            }
            if let Some(open) = asking {
                div { class: "dim" }
                div { class: "prompt",
                    div { class: "line",
                        span { class: "question", "{open.prompt.question} " }
                        span { "{open.line}" }
                        span { class: "caret" }
                    }
                    for (index, answer) in (open.prompt.answers)(&open.line).into_iter().enumerate() {
                        div { class: if index == open.chosen { "answer chosen" } else { "answer" },
                            span { "{answer.text}" }
                            span { class: "word", "{answer.word}" }
                        }
                    }
                }
            }
        }
    }
}

/// One kept screen: its hold on the frame, and the system's component.
#[component]
fn ScreenSlot(address: Address) -> Element {
    let frame = use_frame();
    let held = address.clone();
    let shown = use_memo(move || frame.recent_first() == Some(held.clone()));
    let here = use_context_provider(|| Here {
        address: CopyValue::new(address.clone()),
        mode: Signal::new(Mode::Normal),
        behaviour: CopyValue::new(Behaviour::default()),
        shown: shown.into(),
    });
    // After the first render, so the frame's view that reads the screen
    // in view is not written to while it draws.
    use_effect(move || frame.mounted(here));
    let gone = address.clone();
    use_drop(move || frame.unmounted(&gone));
    // In `NOR` the keys are the window's: whenever the screen in view
    // leaves `INS` (`escape`, or the screen itself after a send), the
    // focus goes back from what typed to the frame.
    use_effect(move || {
        if shown() && (here.mode)() == Mode::Normal {
            frame.refocus();
        }
    });
    let screen = frame.screen_of(&address);
    rsx! {
        div { class: if shown() { "screen" } else { "screen hidden" },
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
