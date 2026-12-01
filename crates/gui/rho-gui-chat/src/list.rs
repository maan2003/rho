//! `threads:`: every thread, newest first, one row each. A model's cause
//! card (`stuck:gpt/key`, [`ModelCause`]) is the same list of only the
//! threads it holds, and the card itself while it waits.
//!
//! The cursor is on a thread, not a row: when a reply moves a thread to
//! the top, the cursor goes with it.
//!
//! Only the rows in the window are in the document. The list keeps the
//! first row shown and the cursor, and draws the rows from one to the
//! other, so `j` and `k` change two rows and moving past the edge swaps
//! one row in and one out: a key costs the same on a list of ten thousand
//! threads as on ten.

use dioxus_native::prelude::dioxus_html::input_data::keyboard_types::NamedKey;
use dioxus_native::prelude::*;
use rho_chat::ThreadId;
use rho_chat::cards::ModelCause;
use rho_dealer::Addressed as _;
use rho_gui_frame::{
    Behaviour, CardHere, Keyed, Mode, ScreenProps, use_frame, use_screen, use_shown_memo,
};

use crate::use_mailbox;
use crate::view::{self, ThreadRow};

/// One row's height: the rho line.
const ROW: f64 = 24.0;

/// The `threads:` screen, or a cause's.
#[allow(non_snake_case)]
pub fn Threads(props: ScreenProps) -> Element {
    let frame = use_frame();
    let mailbox = use_mailbox();
    let cause = use_hook(|| ModelCause::from_address(&props.address));
    let held = cause.clone();
    let rows = use_shown_memo(move || {
        let mailbox = mailbox.read();
        mailbox.is_read().then(|| {
            let mut rows = view::threads(&mailbox);
            if let Some(cause) = &held {
                rows.retain(|row| row.work.as_ref().is_some_and(|work| cause.holds(work)));
            }
            rows
        })
    });
    let notice = cause.as_ref().map(|_| props.address.clone());
    // The thread the cursor is on; the first one until a key moves it.
    let selected = use_signal(|| None::<ThreadId>);
    // Its row now, or the first row when it has none.
    let cursor = move || {
        let selected = selected();
        rows.read()
            .as_ref()
            .and_then(|rows| rows.iter().position(|row| Some(row.id) == selected))
            .unwrap_or(0)
    };
    let mut top = use_signal(|| 0usize);
    let mut height = use_signal(|| 0.0f64);
    let shown = move || ((height() / ROW).floor() as usize).max(1);
    use_screen(move || {
        let notice = notice.clone();
        let card = match notice {
            Some(_) => CardHere::Notice,
            None => CardHere::None,
        };
        Behaviour::new()
            .card(move || card)
            .point(move || notice.clone())
            .keys(move |key, mode| {
                let (mut selected, mut top) = (selected, top);
                if mode == Mode::Insert {
                    return Keyed::Passed;
                }
                let count = rows.peek().as_ref().map_or(0, Vec::len);
                let page = (shown() / 2).max(1) as isize;
                let ctrl = key.modifiers().contains(Modifiers::CONTROL);
                let step = match key.key() {
                    Key::Character(c) if c == "j" && !ctrl => Move::By(1),
                    Key::Character(c) if c == "k" && !ctrl => Move::By(-1),
                    Key::Named(NamedKey::ArrowDown) => Move::By(1),
                    Key::Named(NamedKey::ArrowUp) => Move::By(-1),
                    Key::Character(c) if c == "d" && ctrl => Move::By(page),
                    Key::Character(c) if c == "u" && ctrl => Move::By(-page),
                    Key::Character(c) if c == "g" && !ctrl => Move::First,
                    Key::Character(c) if c == "G" => Move::Last,
                    Key::Named(NamedKey::Home) => Move::First,
                    Key::Named(NamedKey::End) => Move::Last,
                    Key::Named(NamedKey::Enter) => {
                        let row = rows
                            .peek()
                            .as_ref()
                            .and_then(|rows| rows.get(cursor()).cloned());
                        if let Some(row) = row {
                            frame.open(row.id.address());
                        }
                        return Keyed::Handled;
                    }
                    _ => return Keyed::Passed,
                };
                if let Some(at) = step.apply(cursor(), count) {
                    selected.set(rows.peek().as_ref().map(|rows| rows[at].id));
                    top.set(in_view(top(), at, shown()));
                }
                Keyed::Handled
            })
    });

    let heading = cause
        .as_ref()
        .map_or("threads".to_owned(), ModelCause::title);
    let rows = rows.read();
    let body = match rows.as_ref() {
        None => rsx! { div { class: "quiet waiting", "reading the mail…" } },
        Some(rows) if rows.is_empty() => {
            let empty = match cause {
                Some(_) => "no thread waits on it now",
                None => "no threads yet",
            };
            rsx! { div { class: "quiet waiting", "{empty}" } }
        }
        Some(rows) => {
            let at = cursor();
            // The selected thread may have moved since the view last did.
            let first = in_view(top(), at, shown());
            let last = (first + shown()).min(rows.len());
            rsx! {
                for (index, row) in rows[first..last].iter().enumerate() {
                    Row { key: "{row.id}", row: row.clone(), selected: first + index == at }
                }
            }
        }
    };
    let count = rows.as_ref().map_or(0, Vec::len);
    rsx! {
        div { class: "chat-list",
            div { class: "top-left",
                span { class: "heading", "{heading}" }
                if count > 0 {
                    span { class: "quiet", "  {cursor() + 1}/{count}" }
                }
            }
            div {
                class: "rows",
                onresize: move |event: Event<ResizeData>| {
                    if let Ok(size) = event.get_content_box_size()
                        && size.height > 0.0
                    {
                        height.set(size.height);
                        top.set(in_view(top(), cursor(), shown()));
                    }
                },
                {body}
            }
        }
    }
}

#[component]
fn Row(row: ThreadRow, selected: bool) -> Element {
    let work = row
        .work
        .map(|work| format!(" · {}", work.words()))
        .unwrap_or_default();
    rsx! {
        div { class: if selected { "row selected" } else { "row" },
            span { class: "name", "{row.name}" }
            span { class: "quiet", "{row.project}{work}" }
        }
    }
}

/// The first row to show so that `at` is among the `shown` rows, moving
/// the view no more than it must.
fn in_view(top: usize, at: usize, shown: usize) -> usize {
    if at < top {
        at
    } else if at >= top + shown {
        at + 1 - shown
    } else {
        top
    }
}

/// A cursor move the keys ask for.
enum Move {
    By(isize),
    First,
    Last,
}

impl Move {
    /// Where the cursor goes among `len` rows from `at`; `None` when there
    /// is nothing to move among.
    fn apply(&self, at: usize, len: usize) -> Option<usize> {
        let last = len.checked_sub(1)?;
        let at = at.min(last);
        Some(match self {
            Self::By(step) => at.saturating_add_signed(*step).min(last),
            Self::First => 0,
            Self::Last => last,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_view_moves_only_when_the_cursor_leaves_it() {
        // Ten rows fit; the cursor walks inside without moving the view.
        assert_eq!(in_view(0, 9, 10), 0);
        // One past the bottom brings one row in.
        assert_eq!(in_view(0, 10, 10), 1);
        // Above the top, the cursor's row is the first.
        assert_eq!(in_view(5, 3, 10), 3);
        // A jump to the end shows the last rows, not the end alone.
        assert_eq!(in_view(0, 99, 10), 90);
    }

    #[test]
    fn the_cursor_stays_among_the_rows() {
        assert_eq!(Move::By(1).apply(2, 3), Some(2), "not past the last");
        assert_eq!(Move::By(-1).apply(0, 3), Some(0), "not before the first");
        assert_eq!(Move::By(12).apply(0, 100), Some(12));
        assert_eq!(Move::Last.apply(0, 3), Some(2));
        assert_eq!(Move::By(1).apply(0, 0), None, "nothing to move among");
    }
}
