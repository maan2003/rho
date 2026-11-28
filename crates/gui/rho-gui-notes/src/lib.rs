//! Notes in rho-gui (`product/notes.md`): the user's own text, which no
//! agent sees. The system owns `note:<id>`, each opening a [`NoteScreen`],
//! and `notes:all`, the [`NotesScreen`] that lists and finds them. It
//! offers `new note` and `list notes` everywhere, and `snooze note` and
//! `unsnooze note` on a note; a note's reminder is a claim the desk deals
//! once it comes due.
//!
//! A note's text is its newest revision in the user's ledger
//! ([`rho_notes::note`]), which the frame holds and syncs sealed between
//! the user's devices. What the user types is the window's one
//! [`Typing`], published at the root as a `Signal<Typing>` for every
//! screen that edits a note, until it is written, under a second after they
//! stop and at once when they leave the note, so a revision from another device
//! never replaces text being typed.

mod clock;
mod list;
mod model;
mod note;

use std::rc::Rc;

use dioxus_native::prelude::{Component, ReadableExt as _, Signal};
pub use list::NotesScreen;
pub use model::Notes;
pub use note::NoteScreen;
use rho_dealer::{Address, Addressed as _, Claim, Marks};
use rho_gui_frame::{Command, Found, Frame, ScreenProps, Spelling, System};
use rho_notes::note::{NOTES, NoteId, Typing, notes_address, placed, reminder_claims};

pub static NEW_NOTE: Spelling = Spelling {
    name: "new note",
    aliases: &[
        ("note", 8),
        ("write note", 8),
        ("jot", 6),
        ("memo", 6),
        ("remember", 4),
    ],
    argument: None,
};

pub static LIST_NOTES: Spelling = Spelling {
    name: "list notes",
    aliases: &[("notes", 9), ("my notes", 7), ("find note", 5)],
    argument: None,
};

/// Every command the notes system spells, for a test that ranks all systems'
/// together.
pub static SPELLINGS: &[&Spelling] = &[
    &NEW_NOTE,
    &LIST_NOTES,
    &note::SNOOZE_NOTE,
    &note::UNSNOOZE_NOTE,
];

/// Makes the notes system, for [`rho_gui_frame::Start::systems`].
pub fn make(frame: Frame) -> Rc<dyn System> {
    // Every screen that edits a note, a private reply in its thread too,
    // types through the one `Typing`.
    let typing = Signal::new(Typing::default());
    frame.publish(typing);
    let notes = Notes::new(frame, typing);
    // The screens of this system read it from the root.
    frame.publish(notes);
    Rc::new(NotesSystem { frame, notes })
}

struct NotesSystem {
    frame: Frame,
    notes: Notes,
}

impl System for NotesSystem {
    fn kinds(&self) -> &'static [&'static str] {
        &[Address::NOTE, NOTES]
    }

    fn screen(&self, address: &Address) -> Option<Component<ScreenProps>> {
        if *address == notes_address() {
            return Some(NotesScreen);
        }
        NoteId::from_address(address).map(|_| NoteScreen as Component<ScreenProps>)
    }

    fn css(&self) -> &'static str {
        note::CSS
    }

    fn title(&self, address: &Address) -> Option<String> {
        if *address == notes_address() {
            return Some(NOTES.to_owned());
        }
        let note = NoteId::from_address(address)?;
        Some(self.notes.title(&self.frame.attention().peek().marks, note))
    }

    fn commands(&self, _frame: Frame) -> Vec<Command> {
        let notes = self.notes;
        vec![
            Command::new(&NEW_NOTE, move |_, _, _| notes.start(String::new())),
            Command::new(&LIST_NOTES, |frame, _, _| frame.open(notes_address())),
        ]
    }

    /// `notes` itself, and every note: a private reply as one, a note
    /// about nothing as a note, each as new as its last revision.
    fn find(&self) -> Vec<Found> {
        let attention = self.frame.attention();
        let marks = &attention.peek().marks;
        let list = Found {
            address: notes_address(),
            title: NOTES.to_owned(),
            description: "every note".to_owned(),
            thread: None,
            recency: 0,
            also: vec![LIST_NOTES.name.to_owned()],
        };
        let notes = placed(marks, |note| self.notes.title(marks, note))
            .into_iter()
            .map(|placed| Found {
                address: placed.note.address(),
                title: placed.title,
                description: placed.description.to_owned(),
                thread: None,
                recency: placed.recency,
                also: Vec::new(),
            });
        std::iter::once(list).chain(notes).collect()
    }

    fn claims(&self, marks: &Marks, _now: jiff::Timestamp) -> Vec<Claim> {
        reminder_claims(marks, |note| self.notes.title(marks, note))
    }
}
