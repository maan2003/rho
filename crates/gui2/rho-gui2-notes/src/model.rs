//! What the user typed into each note and has not been written yet.

use std::collections::HashMap;
use std::time::Duration;

use dioxus_native::prelude::*;
use rho_dealer::{Addressed as _, Marks};
use rho_gui2_frame::Frame;
use rho_notes::note::{NoteId, Typing};

/// How long after the last keystroke a note's text is written.
const SAVE_AFTER: Duration = Duration::from_millis(700);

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
    /// The note the user last left, for `Notes` to pick on return.
    left: Signal<Option<NoteId>>,
}

impl Notes {
    /// The notes, with `typing` as the window's one [`Typing`].
    pub(crate) fn new(frame: Frame, typing: Signal<Typing>) -> Self {
        Self {
            frame,
            typing,
            started: CopyValue::new(HashMap::new()),
            left: Signal::new(None),
        }
    }

    /// The text of `note`: as the user is typing it, else as written.
    pub fn text(&self, marks: &Marks, note: NoteId) -> String {
        self.typing.peek().text(marks, note)
    }

    /// What `note` is called: its first line as the user is typing it,
    /// else as written.
    pub fn title(&self, marks: &Marks, note: NoteId) -> String {
        self.typing.peek().title(marks, note)
    }

    /// Whether the user typed into `note` and it is not written yet.
    pub fn typing(&self, note: NoteId) -> bool {
        self.typing.peek().typing(note)
    }

    /// The user typed: `text` is written once they stop.
    pub(crate) fn edited(&self, note: NoteId, text: String) {
        let mut typing = self.typing;
        let edit = typing.write().typed(note, text);
        let frame = self.frame;
        // The timer is made on the runtime: the window's thread has no reactor.
        let sleep = frame
            .runtime()
            .spawn(async { tokio::time::sleep(SAVE_AFTER).await });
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
