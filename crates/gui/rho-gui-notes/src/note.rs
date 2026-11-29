//! The `Note` screen: one note's title and whole text, to write in.

use std::rc::Rc;

use dioxus_native::prelude::*;
use jiff::Zoned;
use rho_dealer::facts::{Fact, Seen};
use rho_dealer::when::{CLEAR_SNOOZE, read_snooze, reminder_said, snooze_said};
use rho_dealer::{Address, Addressed as _};
use rho_gui_editor::{Editor, Height, NormalKey, Options, use_editor};
use rho_gui_frame::{
    Behaviour, CardHere, Command, Frame, Keyed, Mode, Prompt, ScreenProps, SearchPoint, Spelling,
    Target, use_frame, use_here, use_screen,
};
use rho_ledger::attention::{Said, Write};
use rho_notes::note::{NoteId, reminder, revision_of, title_of};

use crate::Notes;

/// What may follow `snooze note`.
const HOW_LONG: &str = "how long, such as 3h, tomorrow, mon 9am, or clear";

pub static SNOOZE_NOTE: Spelling = Spelling {
    name: "snooze note",
    aliases: &[
        ("snooze", 8),
        ("reminder", 8),
        ("remind me", 5),
        ("later", 6),
        ("defer", 6),
    ],
    argument: Some(HOW_LONG),
};

pub static UNSNOOZE_NOTE: Spelling = Spelling {
    name: "unsnooze note",
    aliases: &[
        ("unsnooze", 8),
        ("clear reminder", 9),
        ("remove reminder", 7),
        ("wake", 7),
    ],
    argument: None,
};

/// What an empty note reads.
const PLACEHOLDER: &str = "a note · its first line is its title";

/// The rules of both screens, which the frame puts in the document.
pub(crate) const CSS: &str = include_str!("notes.css");

#[allow(non_snake_case)]
pub fn NoteScreen(ScreenProps { address }: ScreenProps) -> Element {
    let frame = use_frame();
    let notes: Notes = use_hook(|| frame.published().expect("rho_gui_notes::make publishes it"));
    let note = NoteId::from_address(&address).expect("the notes system opens only notes");
    // Shared, not copied, as the screen is drawn again on every key.
    let started = use_hook(|| notes.take_started(note).map(Rc::<str>::from));
    let first = use_hook(|| match &started {
        Some(text) => text.clone(),
        None => notes.text(&frame.attention().peek().marks, note).into(),
    });
    let editor = use_editor(|| Options::new(first.to_string(), Height::Fill));
    // The version of the editor's text the ledger or the model last agreed
    // with; none for a note started from the user's words, which are
    // written as typed. A version, not the text, so a key copies the
    // text once, to hand the model.
    let mut synced = use_signal(|| started.is_none().then(|| editor.version()));
    let here = use_here();
    let mut mode = here.mode;
    use_screen(move || {
        Behaviour::new()
            .keys(move |event, keys| match keys {
                // Typed on before the editor has the keyboard, as straight
                // after `o`: it goes in all the same.
                Mode::Insert => {
                    let mut editor = editor;
                    match editor.type_ahead(event) {
                        true => Keyed::Handled,
                        false => Keyed::Passed,
                    }
                }
                Mode::Normal => {
                    let (mut editor, mut mode) = (editor, mode);
                    match editor.normal_key(event) {
                        NormalKey::Handled => Keyed::Handled,
                        NormalKey::Insert => {
                            mode.set(Mode::Insert);
                            editor.focus();
                            Keyed::Handled
                        }
                        NormalKey::Passed => Keyed::Passed,
                        NormalKey::Select => {
                            frame.ask(Prompt::select_within(move |text| {
                                let mut editor = editor;
                                editor.select_within(text)
                            }));
                            Keyed::Handled
                        }
                    }
                }
            })
            .commands(move || commands(frame, notes, note))
            .selecting(move || editor.extending())
            .card(|| CardHere::Reminder)
    });
    // A note opens with the point after its last word, as rho-gui's
    // did; only one just started opens in `INS`.
    use_hook(move || {
        let mut editor = editor;
        editor.select(first.len(), first.len());
        if started.is_some() {
            mode.set(Mode::Insert);
            editor.focus();
        }
    });
    // Opened on a line `Places` found in the note: the caret lands on it.
    use_effect(move || {
        let mut at = here.at;
        let Some(point) = at() else {
            return;
        };
        at.set(None);
        if let SearchPoint::Line(row) = point {
            let start = line_start(&editor.text(), row);
            let mut editor = editor;
            editor.select(start, start);
        }
    });
    // The user typed: the model holds it until it is written.
    use_effect(move || {
        let version = editor.version();
        if *synced.peek() != Some(version) {
            synced.set(Some(version));
            notes.edited(note, editor.text());
        }
    });
    // Another device wrote: its text shows unless the user is typing, or
    // typed what the effect above has not handed the model yet.
    let held = address.clone();
    use_effect(move || {
        let attention = frame.attention();
        let attention = attention.read();
        if notes.typing(note) || *synced.peek() != Some(editor.version()) {
            return;
        }
        let mut editor = editor;
        editor.set_text(revision_of(&attention.marks, &held));
        synced.set(Some(editor.version()));
    });
    // Leaving the note, for `NOR` or another screen, writes it at once.
    // Shown, it is the note `Notes` picks next: a note made in the
    // background, as the window restores its places, was not viewed.
    use_effect(move || {
        let shown = here.shown();
        if !shown || mode() == Mode::Normal {
            notes.save(note);
        }
        if shown {
            notes.viewed(note);
        }
    });
    // Closed (`q`), it is gone before it is hidden.
    use_drop(move || notes.save(note));

    let minute = rho_gui_frame::use_minute(frame);
    // The first line is enough for the title, and is empty only when the
    // whole text is.
    let first_line = editor.first_line();
    let title = title_of(&first_line);
    let attention = frame.attention();
    // Drawn again each minute, so a reminder says when it is due, but
    // against the time it is drawn: `unsnooze note` makes it due now, not
    // at the minute.
    minute.read();
    let now = Zoned::now();
    let reminder = reminder(&attention.read().marks, &address)
        .map(|snooze| reminder_said(&snooze.until.to_zoned(now.time_zone().clone()), &now));
    rsx! {
        div { class: "notes",
        div { class: "notes-sheet",
            div { class: "heading",
                span { class: "title", "{title}" }
                if let Some(reminder) = reminder {
                    span { class: "marker", "{reminder}" }
                }
            }
            div { class: "note-text",
                Editor { editor, caret: true, class: "note-editor" }
                if first_line.is_empty() {
                    div { class: "placeholder", "{PLACEHOLDER}" }
                }
            }
        }
        }
    }
}

/// `snooze note` and `unsnooze note` on the note in view.
/// Where line `row` of `text` starts, as a byte offset; the end of the
/// text past its last line.
fn line_start(text: &str, row: u32) -> usize {
    text.split_inclusive('\n')
        .take(row as usize)
        .map(str::len)
        .sum()
}

fn commands(frame: Frame, notes: Notes, note: NoteId) -> Vec<Command> {
    let attention = frame.attention();
    let marks = &attention.peek().marks;
    let title = notes.title(marks, note);
    let reminded = reminder(marks, &note.address()).is_some();
    vec![
        Command::new(&SNOOZE_NOTE, move |frame, _, typed| {
            snooze(frame, notes, note, typed)
        })
        .keys("space s")
        .target(Target::Shown(title.clone()))
        .here(),
        Command::new(&UNSNOOZE_NOTE, move |frame, _, _| {
            unsnooze(frame, notes, note)
        })
        .target(Target::Shown(match reminded {
            true => title,
            false => "no reminder here".to_owned(),
        }))
        .here(),
    ]
}

/// Sets the note's reminder at the time `typed` says, asking for one when
/// it says none.
fn snooze(frame: Frame, notes: Notes, note: NoteId, typed: Option<String>) {
    let Some(typed) = typed.filter(|typed| !typed.trim().is_empty()) else {
        return frame.commands_prompt(&format!("{} ", SNOOZE_NOTE.name));
    };
    if typed.trim().eq_ignore_ascii_case(CLEAR_SNOOZE) {
        return unsnooze(frame, notes, note);
    }
    let now = Zoned::now();
    let until = match read_snooze(&typed, &now) {
        Ok(until) => until,
        Err(reason) => {
            // The line comes back as it was, for the user to fix.
            frame.commands_prompt(&format!("{} {typed}", SNOOZE_NOTE.name));
            return frame.echo(format!("{}: {reason}", SNOOZE_NOTE.name));
        }
    };
    // What is being typed is the note the reminder brings back.
    notes.save(note);
    let address = note.address();
    let title = notes.title(&frame.attention().peek().marks, note);
    if revision_of(&frame.attention().peek().marks, &address).is_empty() {
        return frame.echo(format!("{}: the note is empty", SNOOZE_NOTE.name));
    }
    let said = snooze_said(&until.resolve(&now).to_zoned(now.time_zone().clone()), &now);
    let fact = Fact::Snooze {
        node: address.clone(),
        until,
    };
    remember(frame, &SNOOZE_NOTE, address, fact);
    frame.echo(format!("{said}: {title}"));
}

/// Takes the note's reminder back: done clears it.
fn unsnooze(frame: Frame, notes: Notes, note: NoteId) {
    let address = note.address();
    let (reminded, title) = {
        let attention = frame.attention();
        let marks = &attention.peek().marks;
        (
            reminder(marks, &address).is_some(),
            notes.title(marks, note),
        )
    };
    if !reminded {
        return frame.echo(format!("{}: nothing snoozed here", UNSNOOZE_NOTE.name));
    }
    let fact = Fact::Settled {
        node: address.clone(),
        seen: Seen::Whole,
    };
    remember(frame, &UNSNOOZE_NOTE, address, fact);
    frame.echo(format!("reminder cleared: {title}"));
}

/// Says `fact` in the ledger, for `undo` to take back.
fn remember(frame: Frame, spelling: &Spelling, address: Address, fact: Fact) {
    let taken = frame.say(vec![Write::Fact(fact)]);
    frame
        .attention()
        .write()
        .said
        .push(Said::facts(spelling.name, address, taken));
}

#[cfg(test)]
mod tests {
    use super::line_start;

    #[test]
    fn a_row_starts_after_the_newlines_before_it() {
        let text = "title\n\nthird é line\nlast";
        assert_eq!(line_start(text, 0), 0);
        assert_eq!(line_start(text, 1), 6);
        assert_eq!(line_start(text, 2), 7);
        assert_eq!(line_start(text, 3), 21);
        assert_eq!(&text[line_start(text, 3)..], "last");
        assert_eq!(line_start(text, 9), text.len());
    }
}
