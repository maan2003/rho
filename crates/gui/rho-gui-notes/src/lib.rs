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

mod list;
mod model;
mod note;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use dioxus_native::prelude::{Component, CopyValue, ReadableExt as _, Signal, WritableExt as _};
pub use list::NotesScreen;
pub use model::Notes;
pub use note::NoteScreen;
use rho_dealer::{Address, Addressed as _, Claim, Marks, MarksRevision};
use rho_gui_frame::{
    Command, Finds, Found, FoundText, Frame, ScreenProps, SearchPoint, Spelling, System, TextIndex,
    TextKind, TextPresenter, TextSearch, TextTarget,
};
use rho_notes::note::{
    NOTES, NoteId, Placed, PlacedNotes, Reminders, Typing, notes_address, placed, title_of,
};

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
    Rc::new(NotesSystem {
        frame,
        notes,
        index: CopyValue::new(TextIndex::default()),
        listed: Cell::new(None),
        indexed: Cell::new(None),
        reminders: RefCell::default(),
    })
}

struct NotesSystem {
    frame: Frame,
    notes: Notes,
    /// Every note's words for `Places`, brought up to date with the notes
    /// as each search starts. Kept between searches: a search that types
    /// on narrows the last one's hits, and a hit is shown only if its
    /// note's words are the ones it was found in.
    index: CopyValue<TextIndex<NoteId>>,
    /// Where the marks and the typing stood when `Places` last took the
    /// notes, which it keeps until either moves.
    listed: Cell<Option<(MarksRevision, u64)>>,
    /// Where the marks and the typing stood when `index` was brought up
    /// to them.
    indexed: Cell<Option<(MarksRevision, u64)>>,
    /// Every note's reminder as a card, kept as the marks move.
    reminders: RefCell<Reminders>,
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
    /// about nothing as a note, each as new as its last revision. Once
    /// listed, only the notes that moved with the marks or the typing.
    fn find(&self) -> Finds {
        let attention = self.frame.attention();
        let marks = &attention.peek().marks;
        let now = (marks.revision(), self.notes.edits());
        let listed = self.listed.replace(Some(now));
        if listed == Some(now) {
            return Finds::Moved {
                listed: Vec::new(),
                gone: Vec::new(),
            };
        }
        let title = |note| self.notes.title(marks, note);
        let found = |placed: Placed| {
            Rc::new(Found {
                address: placed.note.address(),
                title: placed.title,
                description: placed.description.to_owned(),
                thread: None,
                recency: placed.recency,
                also: Vec::new(),
            })
        };
        match placed(
            marks,
            listed.map(|(revision, _)| revision),
            self.notes.typed(),
            title,
        ) {
            PlacedNotes::Every(notes) => {
                let list = Rc::new(Found {
                    address: notes_address(),
                    title: NOTES.to_owned(),
                    description: "every note".to_owned(),
                    thread: None,
                    recency: 0,
                    also: vec![LIST_NOTES.name.to_owned()],
                });
                Finds::Every(
                    std::iter::once(list)
                        .chain(notes.into_iter().map(found))
                        .collect(),
                )
            }
            PlacedNotes::Moved { placed, gone } => Finds::Moved {
                listed: placed.into_iter().map(found).collect(),
                gone: gone.iter().map(NoteId::address).collect(),
            },
        }
    }

    fn claims(&self, marks: &Marks) -> Vec<Arc<Claim>> {
        self.reminders
            .borrow_mut()
            .claims(marks, self.notes.typed(), |note| {
                self.notes.title(marks, note)
            })
    }

    /// The words of every note, as the user is typing them.
    fn text_sources(&self, search: &mut TextSearch, _current: Option<&Address>) {
        if !search.includes(TextKind::Note) {
            return;
        }
        let attention = self.frame.attention();
        let marks = &attention.peek().marks;
        let mut index = self.index;
        let mut index = index.write();
        // The index moves only with the marks and the typing.
        let now = (marks.revision(), self.notes.edits());
        if self.indexed.replace(Some(now)) != Some(now) {
            self.notes.index(marks, &mut index);
        }
        search.add(index.clone(), |note| TextTarget::Note(note.address()));
    }

    /// A note's words are found in the note, on their line.
    fn text_presenter(&self) -> Option<TextPresenter<'_>> {
        let index = self.index.peek().clone();
        Some(Box::new(move |hit| {
            let TextTarget::Note(address) = &hit.target else {
                return None;
            };
            let note = NoteId::from_address(address)?;
            hit.is_from(&index, &note).then(|| FoundText {
                address: address.clone(),
                title: format!("Note · {}", title_of(hit.body())),
                line: hit.line().to_owned(),
                point: SearchPoint::Line(hit.row),
            })
        }))
    }
}
