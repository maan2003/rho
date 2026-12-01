//! The `Notes` screen: `Find or start` at the top, then every note, last
//! written first.

use std::cell::RefCell;
use std::rc::Rc;

use dioxus_native::prelude::dioxus_html::geometry::PixelsVector2D;
use dioxus_native::prelude::dioxus_html::input_data::keyboard_types::NamedKey;
use dioxus_native::prelude::*;
use jiff::Zoned;
use rho_dealer::Addressed as _;
use rho_dealer::curve::age;
use rho_dealer::when::reminder_said;
use rho_gui_editor::{Command, EditCommand, Editor, Height, Movement, Options, use_editor};
use rho_gui_frame::{
    Behaviour, Keyed, Mode, ScreenProps, use_frame, use_here, use_screen, use_shown_memo,
};
use rho_notes::note::{Listed, NoteId, NotesList, ReplyContext};

use crate::Notes;

#[allow(non_snake_case)]
pub fn NotesScreen(_: ScreenProps) -> Element {
    let frame = use_frame();
    let minute = rho_gui_frame::use_minute(frame);
    let notes: Notes = use_hook(|| frame.published().expect("rho_gui_notes::make publishes it"));
    let query = use_editor(|| Options::new("", Height::Line));
    // Hidden, the list stands as it was; in view, it follows the marks,
    // reading again only the notes among the nodes that moved.
    let list = use_hook(|| Rc::new(RefCell::new(NotesList::default())));
    let rows = use_shown_memo(move || {
        let words = query.text();
        let attention = frame.attention();
        let attention = attention.read();
        let mut list = list.borrow_mut();
        list.follow(&attention.marks);
        list.listed(&words, |about| ReplyContext {
            // The words of the message and the name of the thread it is
            // read in, as the systems that show them name them.
            mail: frame.title(about),
            thread: frame
                .shown_in(about)
                .and_then(|thread| frame.title(&thread)),
        })
    });
    // The row picked, by its note, so it stays picked as rows move, and
    // the words it was picked under. Nothing picked, or the words changed
    // since, the first row is: the note last written.
    let picked = use_signal(|| None::<(NoteId, u64)>);
    let at = move || {
        picked()
            .filter(|&(_, words)| words == query.version())
            .and_then(|(note, _)| rows.read().iter().position(|row| row.note == note))
            .unwrap_or(0)
    };
    // Picks the row `to`, held to the rows.
    let pick_row = move |to: isize| {
        let mut picked = picked;
        let rows = rows.read();
        if rows.is_empty() {
            return;
        }
        let to = to.clamp(0, rows.len() as isize - 1) as usize;
        picked.set(Some((rows[to].note, query.version())));
    };
    let pick = move |step: isize| pick_row(at() as isize + step);
    // A `g` waiting for the `g` after it.
    let after_g = use_signal(|| false);
    let open = move || {
        let note = rows.read().get(at()).map(|row| row.note);
        match note {
            Some(note) => frame.open(note.address()),
            // Nothing matches: the words start a note.
            None => notes.start(query.text()),
        }
    };
    // The rows scroll the least that keeps the picked one in view.
    let mut scroller = use_signal(|| None::<Rc<MountedData>>);
    use_effect(move || {
        let (at, count) = (at(), rows.read().len());
        if let Some(scroller) = scroller() {
            spawn(reveal(scroller, at, count));
        }
    });
    let here = use_here();
    let mode = here.mode;
    let find = move || {
        let mut mode = mode;
        mode.set(Mode::Insert);
        query.focus();
    };
    use_screen(move || {
        Behaviour::new().keys(move |event, keys| {
            let ctrl = event.modifiers().contains(Modifiers::CONTROL);
            let shift = matches!(event.key(), Key::Named(NamedKey::Shift));
            let mut after_g = after_g;
            let g = !shift && std::mem::take(&mut *after_g.write());
            let (mut query, mut mode) = (query, mode);
            match (keys, event.key()) {
                (Mode::Insert, Key::Named(NamedKey::ArrowDown)) => pick(1),
                (Mode::Insert, Key::Named(NamedKey::ArrowUp)) => pick(-1),
                (Mode::Insert, Key::Character(c)) if ctrl && c == "n" => pick(1),
                (Mode::Insert, Key::Character(c)) if ctrl && c == "p" => pick(-1),
                (Mode::Insert, Key::Character(c)) if ctrl && c == "u" => {
                    query.run(Command::Edit(EditCommand::DeleteToBeginningOfLine))
                }
                (Mode::Insert, Key::Character(c)) if ctrl && c == "w" => {
                    query.run(Command::Edit(EditCommand::DeleteWordBackward))
                }
                (Mode::Insert, Key::Character(c)) if ctrl && c == "a" => {
                    query.run(Command::Move(Movement::LineStart))
                }
                (Mode::Insert, Key::Named(NamedKey::Enter)) => {
                    mode.set(Mode::Normal);
                    open();
                }
                // Typed on before the find line has the keyboard.
                (Mode::Insert, _) if query.type_ahead(event) => {}
                (Mode::Insert, _) => return Keyed::Passed,
                (Mode::Normal, _) if ctrl => return Keyed::Passed,
                (Mode::Normal, Key::Named(NamedKey::ArrowDown)) => pick(1),
                (Mode::Normal, Key::Named(NamedKey::ArrowUp)) => pick(-1),
                (Mode::Normal, Key::Named(NamedKey::Enter)) => {
                    if !rows.read().is_empty() {
                        open();
                    }
                }
                (Mode::Normal, Key::Character(c)) => match c.as_str() {
                    "j" => pick(1),
                    "k" => pick(-1),
                    "g" if g => pick_row(0),
                    "g" => after_g.set(true),
                    "G" => pick_row(isize::MAX),
                    "/" => find(),
                    "o" | "O" => notes.start(String::new()),
                    "i" | "a" | "I" | "A" if listed_none(&frame) => notes.start(String::new()),
                    "i" | "a" | "I" | "A" => find(),
                    _ => return Keyed::Passed,
                },
                (Mode::Normal, _) => return Keyed::Passed,
                // Only a thread's mock types in `MOCK`.
                (Mode::Mock, _) => return Keyed::Passed,
            }
            Keyed::Handled
        })
    });
    // Back from a note: it is picked, among every row again.
    use_effect(move || {
        if !here.shown() {
            return;
        }
        if let Some(note) = notes.take_viewed() {
            let (mut query, mut picked) = (query, picked);
            query.set_text("");
            picked.set(Some((note, query.version())));
        }
    });

    // Drawn again each minute, and against the time it is drawn: a
    // reminder `unsnooze note` ended is due now, not at the minute.
    minute.read();
    let now = Zoned::now();
    let rows = rows.read();
    let at = at();
    let finding = here.shown() && mode() == Mode::Insert;
    // As rho-gui's list, an editor in `NOR`: the picked row holds a block
    // cursor while the find line does not type.
    let cursor = !finding;
    let empty = match (rows.is_empty(), query.text().trim().is_empty()) {
        (false, _) => None,
        (true, true) => Some("no notes yet · i or o to start"),
        (true, false) => Some("no match · enter to start a note"),
    };
    let asking = query.text().is_empty();
    rsx! {
        div { class: "notes",
        div { class: "notes-sheet",
            div { class: "heading", span { class: "title", "notes" } }
            div { class: "find",
                span { class: "question", onclick: move |_| find(), "find or start: " }
                div { class: "query",
                    if asking {
                        div { class: "placeholder", "words from a note" }
                    }
                    Editor { editor: query, caret: finding, class: "find-line" }
                }
            }
            div { class: "rows", onmounted: move |mounted| scroller.set(Some(mounted.data())),
                if let Some(empty) = empty {
                    div { class: "row picked",
                        Cursored { text: empty.to_owned(), cursor, class: "left" }
                    }
                }
                for (index, row) in rows.iter().enumerate() {
                    Row {
                        key: "{row.note.0}",
                        row: row.clone(),
                        picked: index == at,
                        cursor,
                        now: now.clone(),
                        // A click picks the row, as it puts rho-gui's cursor there.
                        pick: move |_| {
                            let mut mode = mode;
                            mode.set(Mode::Normal);
                            pick_row(index as isize);
                        },
                    }
                }
            }
        }
        }
    }
}

/// Scrolls `scroller`, which holds `count` rows of one height, the least
/// that shows row `at`, as `scrollIntoView({block: "nearest"})` would.
async fn reveal(scroller: Rc<MountedData>, at: usize, count: usize) {
    let (Ok(view), Ok(size), Ok(offset)) = (
        scroller.get_client_rect().await,
        scroller.get_scroll_size().await,
        scroller.get_scroll_offset().await,
    ) else {
        return;
    };
    if count == 0 {
        return;
    }
    let row = size.height / count as f64;
    let top = row * at as f64;
    let y = if top < offset.y {
        top
    } else if top + row > offset.y + view.height() {
        top + row - view.height()
    } else {
        return;
    };
    let _ = scroller
        .scroll(PixelsVector2D::new(offset.x, y), ScrollBehavior::Instant)
        .await;
}

/// Whether the user holds no notes at all.
fn listed_none(frame: &rho_gui_frame::Frame) -> bool {
    frame.attention().peek().marks.notes().next().is_none()
}

/// One note: its title and quieter words from the rest, the message a
/// private reply is about, and flush right, when its reminder comes due
/// and how long ago it was written.
#[component]
fn Row(row: Listed, picked: bool, cursor: bool, now: Zoned, pick: EventHandler<()>) -> Element {
    let reply = row.reply.as_ref().map(ReplyContext::said);
    let reminder = row
        .reminder
        .map(|until| reminder_said(&until.to_zoned(now.time_zone().clone()), &now));
    let written = age(row.written, now.timestamp());
    rsx! {
        div { class: if picked { "row picked" } else { "row" }, onclick: move |_| pick.call(()),
            span { class: "left",
                span { class: "title", "{row.title}" }
                if !row.preview.is_empty() {
                    "  {row.preview}"
                }
                if let Some(reply) = reply {
                    "  ↳ {reply}"
                }
            }
            span { class: "right",
                if let Some(reminder) = reminder {
                    "{reminder}  "
                }
                "{written}"
                // As rho-gui's list, an editor in `NOR`: the picked row
                // holds the block cursor at its end. Every row keeps the
                // room, so the times stay in one column.
                span { class: if picked && cursor { "cursor" } else { "end" }, " " }
            }
        }
    }
}

/// `text`, with the block cursor on its first letter when `cursor`.
#[component]
fn Cursored(text: String, cursor: bool, class: &'static str) -> Element {
    let first = text.chars().next().filter(|_| cursor);
    let rest = first.map_or(text.as_str(), |first| &text[first.len_utf8()..]);
    rsx! {
        span { class,
            if let Some(first) = first {
                span { class: "cursor", "{first}" }
            }
            "{rest}"
        }
    }
}
