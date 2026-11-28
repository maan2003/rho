//! The `Notes` screen: `Find or start` at the top, then every note, last
//! written first.

use dioxus_native::prelude::dioxus_html::input_data::keyboard_types::NamedKey;
use dioxus_native::prelude::*;
use jiff::Zoned;
use rho_dealer::Addressed as _;
use rho_dealer::curve::age;
use rho_dealer::when::reminder_said;
use rho_gui2_editor::{Command, EditCommand, Editor, Height, Movement, Options, use_editor};
use rho_gui2_frame::{Behaviour, Keyed, Mode, ScreenProps, use_frame, use_here, use_screen};
use rho_notes::note::{Listed, NoteId, ReplyContext, excerpt, listed};

use crate::Notes;

#[allow(non_snake_case)]
pub fn NotesScreen(_: ScreenProps) -> Element {
    let frame = use_frame();
    let notes: Notes = use_hook(|| {
        frame
            .published()
            .expect("rho_gui2_notes::make publishes it")
    });
    let query = use_editor(|| Options::new("", Height::Line));
    let rows = use_memo(move || {
        let words = query.text();
        let attention = frame.attention();
        let attention = attention.read();
        listed(&attention.marks, &words, |about| ReplyContext {
            // The words of the message, as the system that shows it
            // names it.
            mail: frame.title(about),
            thread: None,
        })
    });
    // The row picked, by its note, so it stays picked as rows move, and
    // the words it was picked under: once they change, the first row is.
    let picked = use_signal(|| None::<(NoteId, u64)>);
    let at = move || {
        let rows = rows.read();
        picked()
            .filter(|(_, words)| *words == query.version())
            .and_then(|(note, _)| rows.iter().position(|row| row.note == note))
            .unwrap_or(0)
    };
    let pick = move |step: isize| {
        let mut picked = picked;
        let rows = rows.read();
        if rows.is_empty() {
            return;
        }
        let to = (at() as isize + step).clamp(0, rows.len() as isize - 1) as usize;
        picked.set(Some((rows[to].note, query.version())));
    };
    let open = move || {
        let note = rows.read().get(at()).map(|row| row.note);
        match note {
            Some(note) => frame.open(note.address()),
            // Nothing matches: the words start a note.
            None => notes.start(query.text()),
        }
    };
    let here = use_here();
    let mode = here.mode;
    let shown = here.shown;
    let find = move || {
        let mut mode = mode;
        mode.set(Mode::Insert);
        query.focus();
    };
    use_screen(move || {
        Behaviour::new().keys(move |event, keys| {
            let ctrl = event.modifiers().contains(Modifiers::CONTROL);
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
                    "/" => find(),
                    "o" => notes.start(String::new()),
                    "i" | "a" if listed_none(&frame) => notes.start(String::new()),
                    "i" | "a" => find(),
                    _ => return Keyed::Passed,
                },
                (Mode::Normal, _) => return Keyed::Passed,
            }
            Keyed::Handled
        })
    });
    // Back from a note: it is picked, among every row again.
    use_effect(move || {
        if !shown() {
            return;
        }
        if let Some(note) = notes.take_left() {
            let (mut query, mut picked) = (query, picked);
            query.set_text("");
            picked.set(Some((note, query.version())));
        }
    });

    let now = Zoned::now();
    let rows = rows.read();
    let at = at();
    let finding = shown() && mode() == Mode::Insert;
    let empty = match (rows.is_empty(), query.text().trim().is_empty()) {
        (false, _) => None,
        (true, true) => Some("no notes yet · i or o to start"),
        (true, false) => Some("no match · enter to start a note"),
    };
    rsx! {
        div { class: "notes",
        div { class: "notes-sheet",
            div { class: "heading", span { class: "title", "notes" } }
            div { class: "find",
                span { class: "question", "find or start: " }
                Editor { editor: query, caret: finding, class: "find-line" }
            }
            div { class: "rows",
                if let Some(empty) = empty {
                    div { class: "empty", "{empty}" }
                }
                for (index, row) in rows.iter().enumerate() {
                    Row { key: "{row.note.0}", row: row.clone(), picked: index == at, now: now.clone() }
                }
            }
        }
        }
    }
}

/// Whether the user holds no notes at all.
fn listed_none(frame: &rho_gui2_frame::Frame) -> bool {
    frame.attention().peek().marks.notes().next().is_none()
}

/// One note: its title and quieter words from the rest, the message a
/// private reply is about, and flush right, when its reminder comes due
/// and how long ago it was written.
#[component]
fn Row(row: Listed, picked: bool, now: Zoned) -> Element {
    let reply = row.reply.as_ref().map(said_about);
    let reminder = row
        .reminder
        .map(|until| reminder_said(&until.to_zoned(now.time_zone().clone()), &now));
    let written = age(row.written, now.timestamp());
    rsx! {
        div { class: if picked { "row picked" } else { "row" },
            span { class: "left",
                span { class: "title", "{row.title}" }
                if !row.preview.is_empty() {
                    span { class: "quiet", "  {row.preview}" }
                }
                if let Some(reply) = reply {
                    span { class: "quiet", "  ↳ {reply}" }
                }
            }
            span { class: "right quiet",
                if let Some(reminder) = reminder {
                    "{reminder}  "
                }
                "{written}"
            }
        }
    }
}

/// What a private reply is about: the message's first words, and the
/// thread's subject when it is another.
fn said_about(reply: &ReplyContext) -> String {
    match (&reply.mail, &reply.thread) {
        (Some(mail), Some(thread)) if mail != thread => format!(
            "{} · {}",
            excerpt(mail.split_whitespace()),
            excerpt(thread.split_whitespace())
        ),
        (Some(name), _) | (_, Some(name)) => excerpt(name.split_whitespace()),
        (None, None) => "private reply".to_owned(),
    }
}
