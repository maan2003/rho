//! What the user typed into each note and has not been written yet.

use std::collections::HashMap;

use dioxus_native::prelude::*;
use rho_dealer::marks::NodeMarks;
use rho_dealer::{Addressed as _, Marks};
use rho_gui_frame::{Frame, TextIndex};
use rho_notes::note::{NoteId, Typing, WRITE_AFTER};

/// The notes as the user is writing them, at the window's root. Cheap to
/// copy.
#[derive(Clone, Copy)]
pub struct Notes {
    frame: Frame,
    /// What was typed into notes and is not written yet, shared with
    /// every screen that edits a note (a private reply in its thread).
    typing: Signal<Typing>,
    /// The text a note just started with, for its screen to take into
    /// `INS` as it mounts.
    started: CopyValue<HashMap<NoteId, String>>,
    /// The note the user viewed last, for `Notes` to pick on return.
    viewed: Signal<Option<NoteId>>,
}

impl Notes {
    /// The notes, with `typing` as the window's one [`Typing`].
    pub(crate) fn new(frame: Frame, typing: Signal<Typing>) -> Self {
        Self {
            frame,
            typing,
            started: CopyValue::new(HashMap::new()),
            viewed: Signal::new(None),
        }
    }

    /// The text of `note`: as the user is typing it, else as written.
    pub fn text(&self, marks: &Marks, note: NoteId) -> String {
        self.typing.peek().text(marks, note).to_owned()
    }

    /// Counts what was typed into every note ([`Typing::edits`]).
    pub(crate) fn edits(&self) -> u64 {
        self.typing.peek().edits()
    }

    /// What `note` is called: its first line as the user is typing it,
    /// else as written.
    pub fn title(&self, marks: &Marks, note: NoteId) -> String {
        self.typing.peek().title(marks, note)
    }

    /// Brings `index` up to every note's text as it is now: as the user
    /// is typing it, else as written, each as new as its last revision.
    pub(crate) fn index(&self, marks: &Marks, index: &mut TextIndex<NoteId>) {
        let typing = self.typing.peek();
        let notes: HashMap<NoteId, &NodeMarks> = marks
            .notes()
            .filter_map(|(address, held)| Some((NoteId::from_address(address)?, held)))
            .collect();
        index.retain(|note| notes.contains_key(note));
        for (note, held) in notes {
            let text = typing.text(marks, note);
            if index.body(&note) != Some(text) {
                let time = held.written_ms.or(held.created_ms).unwrap_or(0).max(0) as u64;
                index.update(note, text.to_owned(), time);
            }
        }
    }

    /// Whether the user typed into `note` and it is not written yet.
    pub fn typing(&self, note: NoteId) -> bool {
        self.typing.peek().typing(note)
    }

    /// Every note the user typed into and is not written yet.
    pub fn typed(&self) -> Vec<NoteId> {
        self.typing.peek().notes().collect()
    }

    /// The user typed: `text` is written once they stop.
    pub(crate) fn edited(&self, note: NoteId, text: String) {
        let mut typing = self.typing;
        let edit = typing.write().typed(note, text);
        let frame = self.frame;
        // The timer is made on the runtime: the window's thread has no reactor.
        let sleep = frame
            .runtime()
            .spawn(async { tokio::time::sleep(WRITE_AFTER).await });
        // At the root, so it is written even if the screen is gone by then.
        dioxus_vdom::spawn_forever(async move {
            let _ = sleep.await;
            let attention = frame.attention();
            let write = typing
                .write()
                .write_after(&attention.peek().marks, note, edit);
            if let Some(write) = write {
                frame.say(vec![write]);
            }
        });
    }

    /// Writes what was typed into `note`, if anything. It leaves the
    /// typing set only as it is written, so no screen takes another
    /// device's text over it in between.
    pub(crate) fn save(&self, note: NoteId) {
        let mut typing = self.typing;
        if !typing.peek().typing(note) {
            return;
        }
        let attention = self.frame.attention();
        let write = typing.write().write(&attention.peek().marks, note);
        if let Some(write) = write {
            self.frame.say(vec![write]);
        }
    }

    /// Opens a new note, ready to type in. `text` is what the user typed
    /// to start it, or nothing.
    pub(crate) fn start(&self, text: String) {
        let note = NoteId(uuid::Uuid::new_v4());
        let mut started = self.started;
        started.write().insert(note, text);
        self.frame.open(note.address());
    }

    /// The text `note` started with, once, when it was just started here.
    pub(crate) fn take_started(&self, note: NoteId) -> Option<String> {
        let mut started = self.started;
        started.write().remove(&note)
    }

    pub(crate) fn viewed(&self, note: NoteId) {
        let mut viewed = self.viewed;
        viewed.set(Some(note));
    }

    /// The note the user viewed last, once; reading it follows the next.
    pub(crate) fn take_viewed(&self) -> Option<NoteId> {
        let mut viewed = self.viewed;
        let note = viewed();
        if note.is_some() {
            viewed.set(None);
        }
        note
    }
}
