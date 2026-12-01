//! A screen's top-left corner beside the notch (`window.Status line`):
//! its title on the sheet's column, cut with `…` where the band gap before
//! the notch begins, then its quiet words and markers. On a pane beside a
//! thread, `↑ new` follows while a message the thread's column has not
//! shown waits (`agents.attached tools on a thread take its verdicts`).

use dioxus_native::prelude::*;

/// What a screen's heading row says: `title`, then `children` (its quiet
/// tags and markers) after it. Each screen draws its own corner; this is
/// the one they draw it with, so every title starts where the sheet does
/// and gives way first when the row runs into the notch, as rho-gui's
/// left ear did. `class` is the title's own, such as `slanted` while a
/// private reply is open.
#[component]
pub fn Heading(
    title: String,
    #[props(default)] class: String,
    #[props(default)] children: Element,
) -> Element {
    let frame = crate::use_frame();
    let here = use_hook(try_consume_context::<crate::Here>);
    // Only a pane in view is beside its place: the place is in front, and
    // is not this screen.
    let news = here.is_some_and(|here| {
        here.shown()
            && frame
                .here()
                .is_some_and(|place| place != here.address() && frame.unseen(&place))
    });
    rsx! {
        div { class: "frame-heading",
            div { class: "frame-heading-title {class}", "{title}" }
            {children}
            if news {
                span { class: "frame-news", "↑ new" }
            }
        }
    }
}
