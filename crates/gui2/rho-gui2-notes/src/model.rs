//! What the user typed into each note and has not been written yet.

use std::collections::HashMap;
use std::time::Duration;

use dioxus_native::prelude::*;
use rho_dealer::{Addressed as _, Marks};
use rho_gui2_frame::Frame;
use rho_notes::note::{NoteId, text_of, title_of, write_for};

/// How long after the last keystroke a note's text is written.
const SAVE_AFTER: Duration = Duration::from_millis(700);

/// The notes as the user is writing them, at the window's root. Cheap to
/// copy.
#[derive(Clone, Copy)]
pub struct Notes {
    frame: Frame,
    /// What was typed into a note and is not written yet, with how many
    /// times it was typed into: the newest text of that note, whatever
    /// arrives from another device meanwhile.
    typing: Signal<HashMap<NoteId, (String, u64)>>,
    /// The text a note just started with, for its screen to take into
    /// `INS` as it mounts.
    started: CopyValue<HashMap<NoteId, String>>,
    /// The note the user last left, for `Notes` to pick on return.
    left: Signal<Option<NoteId>>,
}

impl Notes {
    pub(crate) fn new(frame: Frame) -> Self {
        Self {
            frame,
            typing: Signal::new(HashMap::new()),
            started: CopyValue::new(HashMap::new()),
            left: Signal::new(None),
        }
    }

    /// The text of `note`: as the user is typing it, else as written.
    pub fn text(&self, marks: &Marks, note: NoteId) -> String {
        match self.typing.peek().get(&note) {
            Some((text, _)) => text.clone(),
            None => text_of(marks, note),
        }
    }

    /// What `note` is called: its first line as the user is typing it,
    /// else as written.
    pub fn title(&self, marks: &Marks, note: NoteId) -> String {
        title_of(&self.text(marks, note))
    }

    /// Whether the user typed into `note` and it is not written yet.
    pub fn typing(&self, note: NoteId) -> bool {
        self.typing.peek().contains_key(&note)
    }

    /// The user typed: `text` is written once they stop.
    pub(crate) fn edited(&self, note: NoteId, text: String) {
        let mut typing = self.typing;
        let edits = typing.peek().get(&note).map_or(0, |(_, edits)| *edits) + 1;
        typing.write().insert(note, (text, edits));
        let notes = *self;
        let sleep = self.frame.runtime().spawn(tokio::time::sleep(SAVE_AFTER));
        // At the root, so it is written even if the screen is gone by then.
        dioxus_vdom::spawn_forever(async move {
            let _ = sleep.await;
            let still = notes.typing.peek().get(&note).map(|(_, at)| *at) == Some(edits);
            if still {
                notes.save(note);
            }
        });
    }

    /// Writes what was typed into `note`, if anything. It leaves the
    /// typing set only as it is written, so no screen takes another
    /// device's text over it in between.
    pub(crate) fn save(&self, note: NoteId) {
        let mut typing = self.typing;
        if !typing.peek().contains_key(&note) {
            return;
        }
        let Some((text, _)) = typing.write().remove(&note) else {
            return;
        };
        let write = write_for(&self.frame.attention().peek().marks, note, text);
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

    pub(crate) fn leave(&self, note: NoteId) {
        let mut left = self.left;
        left.set(Some(note));
    }

    /// The note the user left last, once; reading it follows the next.
    pub(crate) fn take_left(&self) -> Option<NoteId> {
        let mut left = self.left;
        let note = left();
        if note.is_some() {
            left.set(None);
        }
        note
    }
}
