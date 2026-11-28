//! The desk (`desk.Desk`): a calm canvas that says how much waits by its
//! mass, not by a list. Each waiting card is a slab of the pile, thicker
//! the longer it has waited; a push to approve and a failure carry a
//! quiet colour of their own. Cards passed over wait apart, counted in the
//! title row. `space-j` (or `enter`) deals the top card.

use dioxus_native::prelude::dioxus_html::input_data::keyboard_types::NamedKey;
use dioxus_native::prelude::*;
use rho_gui2_frame::{Behaviour, CardHere, Keyed, Mode, NEW_THREAD, ScreenProps, Via, use_screen};

use crate::deal::{self, Slab, Tone};
use crate::system::Desk;

/// The tallest the pile is drawn; a heavier pile is drawn thinner per
/// card rather than taller, so it never reaches the title row.
const PILE_MAX: f32 = 420.0;
/// Air between slabs.
const GAP: f32 = 3.0;

#[component]
pub(crate) fn DeskScreen(props: ScreenProps) -> Element {
    let _ = props;
    let desk = use_context::<Desk>();
    use_screen(move || {
        Behaviour::new()
            .keys(move |key, mode| keys(desk, key, mode))
            .card(|| CardHere::None)
    });
    let hand = desk.hand.read();
    let pile = deal::pile(&hand, |address| desk.away(address));
    let slabs = drawn(&pile.slabs);
    rsx! {
        style { {CSS} }
        div { class: "desk",
            div { class: "heading",
                span { class: "title", "desk" }
                if pile.skipped > 0 {
                    span { class: "skipped", " · {pile.skipped} skipped" }
                }
            }
            div { class: "canvas",
                div { class: "pile", style: "gap: {slabs.gap}px",
                    for (index, (height, tone)) in slabs.slabs.into_iter().enumerate() {
                        div {
                            key: "{index}",
                            class: "slab {tone}",
                            style: "height: {height}px",
                        }
                    }
                }
            }
        }
    }
}

/// The pile as drawn: the air between slabs, and each slab's height and
/// its tone's class.
#[derive(Debug, PartialEq)]
struct Drawn {
    gap: f32,
    slabs: Vec<(f32, &'static str)>,
}

/// The slabs as drawn, top card on top. A pile too tall is shrunk whole,
/// slabs and air alike, so it keeps its proportions; a slab stays at
/// least a pixel thick.
fn drawn(slabs: &[Slab]) -> Drawn {
    let gaps = slabs.len().saturating_sub(1) as f32 * GAP;
    let total: f32 = slabs.iter().map(|slab| slab.thickness).sum::<f32>() + gaps;
    let scale = if total > PILE_MAX {
        PILE_MAX / total
    } else {
        1.0
    };
    Drawn {
        gap: GAP * scale,
        slabs: slabs
            .iter()
            .map(|slab| {
                let class = match slab.tone {
                    Tone::Waits => "waits",
                    Tone::Approve => "approve",
                    Tone::Failed => "failed",
                    Tone::Away => "away",
                };
                ((slab.thickness * scale).max(1.0), class)
            })
            .collect(),
    }
}

/// `enter` deals, as `space-j` does; `i`, `A` and `o` start a thread.
fn keys(desk: Desk, key: &KeyboardData, mode: Mode) -> Keyed {
    if mode != Mode::Normal {
        return Keyed::Passed;
    }
    let modifiers = key.modifiers();
    if modifiers.ctrl() || modifiers.alt() || modifiers.meta() {
        return Keyed::Passed;
    }
    match key.key() {
        Key::Named(NamedKey::Enter) => desk.pull(),
        Key::Character(c) if c == "i" || c == "A" || c == "o" => {
            let frame = desk.frame;
            match frame
                .commands()
                .into_iter()
                .find(|command| command.spelling.name == NEW_THREAD.name)
            {
                Some(command) => (command.run)(frame, Via::Keys, None),
                None => frame.echo("no system here starts a thread"),
            }
        }
        _ => return Keyed::Passed,
    }
    Keyed::Handled
}

const CSS: &str = r#"
.desk { position: absolute; top: 0; left: 0; right: 0; bottom: 0; background: var(--reading-surface); }
.desk .heading {
  position: absolute; top: 0; height: var(--top-row); line-height: var(--top-row);
  left: max(26px, calc(50% - 64ch)); right: calc(50% + 117px);
  white-space: nowrap; overflow: hidden;
}
.desk .title { color: var(--title); }
.desk .skipped { color: var(--quiet); }
.desk .canvas {
  position: absolute; top: calc(var(--top-row) + 14px); left: 0; right: 0; bottom: 0;
}
.desk .pile {
  position: absolute; left: 50%; width: 40ch; margin-left: -20ch; bottom: 38%;
  display: flex; flex-direction: column-reverse;
}
.desk .slab { flex-shrink: 0; background: oklch(34.0% 0.020 150); }
.desk .slab.approve { background: oklch(52.0% 0.090 78); }
.desk .slab.failed { background: oklch(50.0% 0.090 25); }
.desk .slab.away { background: oklch(29.0% 0.016 150); }
"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn slab(thickness: f32, tone: Tone) -> Slab {
        Slab { thickness, tone }
    }

    #[test]
    fn a_light_pile_is_drawn_as_it_weighs() {
        assert_eq!(
            drawn(&[slab(6.0, Tone::Waits), slab(22.0, Tone::Approve)]),
            Drawn {
                gap: GAP,
                slabs: vec![(6.0, "waits"), (22.0, "approve")],
            }
        );
    }

    /// A pile heavier than the canvas is shrunk whole, air included: drawn,
    /// it is no taller than the most a pile is, and a card that waited
    /// longer still looks thicker by the same ratio.
    #[test]
    fn a_heavy_pile_is_drawn_thinner_not_taller() {
        let slabs: Vec<Slab> = (0..140)
            .map(|index| slab(if index % 2 == 0 { 6.0 } else { 18.0 }, Tone::Waits))
            .collect();
        let drawn = drawn(&slabs);
        let height: f32 = drawn.slabs.iter().map(|(height, _)| height).sum::<f32>()
            + drawn.gap * (slabs.len() - 1) as f32;
        assert!((height - PILE_MAX).abs() < 0.01, "{height}");
        let (thin, thick) = (drawn.slabs[0].0, drawn.slabs[1].0);
        assert!((thick / thin - 3.0).abs() < 0.01, "{thin} {thick}");
        assert!(drawn.gap < GAP);
    }
}
