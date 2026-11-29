//! A screen's top-left corner beside the notch (`window.Status line`):
//! its title on the sheet's column, cut at a word with `…` where the band
//! gap before the notch begins, then its quiet words and markers.

use dioxus_native::prelude::*;

/// What a screen's heading row says: `title`, then `children` (its quiet
/// tags and markers) after it. Each screen draws its own corner; this is
/// the one they draw it with, so every title starts where the sheet does
/// and stops short of the notch, as rho-gui's left ear did. `class` is the
/// title's own, such as `slanted` while a private reply is open.
///
/// Blitz draws no `text-overflow`, so the heading measures its title: a
/// copy no one sees lays out each run of the title on its own, and the
/// title shows as many words as the row leaves it room for after what
/// follows it.
#[component]
pub fn Heading(
    title: String,
    #[props(default)] class: String,
    #[props(default)] children: Element,
) -> Element {
    let pieces = pieces(&title);
    let count = pieces.len();
    let mut widths = use_signal(Vec::<Option<f64>>::new);
    let mut ellipsis = use_signal(|| None::<f64>);
    let mut row = use_signal(|| None::<f64>);
    let mut after = use_signal(|| None::<f64>);
    // A run measured for a longer title before stays past `count`.
    let measured: Option<Vec<f64>> = widths.read().iter().take(count).copied().collect();
    let room = row().zip(after()).map(|(row, after)| row - after - GAP);
    let shown = match (
        measured.filter(|widths| widths.len() == count),
        ellipsis(),
        room,
    ) {
        (Some(widths), Some(ellipsis), Some(room)) => cut(&pieces, &widths, ellipsis, room),
        _ => title.clone(),
    };
    rsx! {
        div {
            class: "frame-heading",
            onresize: move |event: Event<ResizeData>| {
                if let Ok(size) = event.get_content_box_size() {
                    row.set(Some(size.width));
                }
            },
            div { class: "frame-heading-title {class}",
                span { class: "frame-heading-runs",
                    for (at, piece) in pieces.iter().enumerate() {
                        span {
                            key: "{at}",
                            onresize: move |event: Event<ResizeData>| {
                                if let Ok(size) = event.get_border_box_size() {
                                    let mut widths = widths.write();
                                    if widths.len() <= at {
                                        widths.resize(at + 1, None);
                                    }
                                    widths[at] = Some(size.width);
                                }
                            },
                            "{piece}"
                        }
                    }
                    span {
                        onresize: move |event: Event<ResizeData>| {
                            if let Ok(size) = event.get_border_box_size() {
                                ellipsis.set(Some(size.width));
                            }
                        },
                        "{ELLIPSIS}"
                    }
                }
                "{shown}"
            }
            div {
                class: "frame-heading-after",
                onresize: move |event: Event<ResizeData>| {
                    if let Ok(size) = event.get_border_box_size() {
                        after.set(Some(size.width));
                    }
                },
                {children}
            }
        }
    }
}

/// The air between the title and what follows it (`same band gap`), as
/// `frame.css` sets it.
const GAP: f64 = 12.0;

const ELLIPSIS: &str = "…";

/// `title` in runs a cut may fall between: spaces, the separators a cut
/// drops before its ellipsis (`/`, `·`), and the words between them.
fn pieces(title: &str) -> Vec<&str> {
    fn class(character: char) -> u8 {
        match character {
            _ if character.is_whitespace() => 0,
            '/' | '·' => 1,
            _ => 2,
        }
    }
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut last = None;
    for (at, character) in title.char_indices() {
        let now = class(character);
        if last.is_some_and(|last| last != now) {
            pieces.push(&title[start..at]);
            start = at;
        }
        last = Some(now);
    }
    if start < title.len() {
        pieces.push(&title[start..]);
    }
    pieces
}

/// The title as `room` shows it, from its `pieces` and how wide each is
/// drawn: all of it when it fits, else cut before a space at the last
/// word that leaves room for an ellipsis, without the separators before
/// the cut (rho-gui's `cut_at_word`); only the ellipsis when not even the
/// first word fits, and nothing when the ellipsis does not either.
fn cut(pieces: &[&str], widths: &[f64], ellipsis: f64, room: f64) -> String {
    // What the layout and the runs measured apart round differently.
    const SLACK: f64 = 0.5;
    if widths.iter().sum::<f64>() <= room + SLACK {
        return pieces.concat();
    }
    let separator = |piece: &str| {
        piece
            .chars()
            .all(|c| c.is_whitespace() || c == '/' || c == '·')
    };
    let mut kept = None;
    for (at, piece) in pieces.iter().enumerate() {
        if at == 0 || !piece.chars().all(char::is_whitespace) {
            continue;
        }
        let mut end = at;
        while end > 0 && separator(pieces[end - 1]) {
            end -= 1;
        }
        if widths[..end].iter().sum::<f64>() + ellipsis > room + SLACK {
            break;
        }
        kept = Some(end);
    }
    match kept {
        Some(end) if end > 0 => format!("{}{ELLIPSIS}", pieces[..end].concat()),
        _ if ellipsis <= room + SLACK => ELLIPSIS.to_owned(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each character one unit wide, as rho-gui's tests measured.
    fn fit(title: &str, room: f64) -> String {
        let pieces = pieces(title);
        let widths: Vec<f64> = pieces
            .iter()
            .map(|piece| piece.chars().count() as f64)
            .collect();
        cut(&pieces, &widths, 1.0, room)
    }

    #[test]
    fn a_title_is_cut_at_the_last_word_that_leaves_room_for_the_ellipsis() {
        let title = "Réparer le chronomètre";
        assert_eq!(fit(title, 22.0), title);
        // One short of the whole title: the last word goes, not a letter.
        assert_eq!(fit(title, 21.0), "Réparer le…");
        assert_eq!(fit(title, 11.0), "Réparer le…");
        assert_eq!(fit(title, 10.0), "Réparer…");
        assert_eq!(fit(title, 3.0), "…");
        assert_eq!(fit(title, 0.0), "");
    }

    #[test]
    fn a_cut_drops_the_separators_before_its_ellipsis() {
        // A terminal's heading: its agent, then what the terminal says.
        let title = "nightly · Run the nightly checks";
        assert_eq!(fit(title, 14.0), "nightly · Run…");
        assert_eq!(fit(title, 13.0), "nightly…");
        assert_eq!(fit("~/src/ main", 8.0), "~/src…");
        // A path is one word: no cut inside it.
        assert_eq!(fit("open src/frame/view.rs now", 22.0), "open…");
        assert_eq!(
            fit("open src/frame/view.rs now", 23.0),
            "open src/frame/view.rs…"
        );
    }
}
