//! Notes: the model of them ([`note`]), and with the `ui` feature, notes
//! as rho-gui's frame shows them.
//!
//! A note is the user's own text, a private message: the ledger keeps a
//! revision per save and the newest is the note. It is the user's marks,
//! which the frame holds ([`Frame::marks`]), so [`NoteSystem`] keeps
//! no disk copy of it: it reads the marks and says what the user typed
//! through [`Frame::write_marks`]. `Places`' in-memory projection
//! follows those marks and the text not yet written. The machine never writes a
//! note's text: every revision this crate says is a buffer's text as the user
//! left it.
//!
//! Notes stay off Desk unless a reminder is due. A reminder is a snooze
//! the user said on a note (`space s` on it): the same fact a snooze on a
//! card is, synced sealed between their devices with the rest of the
//! ledger, so no host or agent reads it. Once it is due the note claims a
//! card ([`reminder_claims`]) until the user says done or snoozes it
//! again. The `list notes` command opens [`NotesView`], where the user can
//! find or start a note without sending their words anywhere.
//!
//! Addresses are `note:<id>`
//! ([SPEC-note-addresses](../specs/SPEC-note-addresses.md)), and the list
//! of them is `notes:all`. The dealer reads nothing of the deadlines older
//! builds wrote on notes.

pub mod note;

pub use note::NoteId;

#[cfg(feature = "ui")]
pub mod sheet;
#[cfg(feature = "ui")]
mod ui;

#[cfg(feature = "ui")]
pub use ui::*;
