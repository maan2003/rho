//! Notes: what a note is, as the user's ledger holds it ([`note`]).
//!
//! A note is the user's own text, a private message: the ledger keeps a
//! revision per save and the newest is the note. The machine never writes a
//! note's text: every revision this crate says is a text the user left.
//!
//! Notes stay off Desk unless a reminder is due. A reminder is a snooze
//! the user said on a note: the same fact a snooze on a card is, synced
//! sealed between their devices with the rest of the ledger, so no host or
//! agent reads it. Once it is due the note claims a card
//! ([`note::reminder_claims`]) until the user says done or snoozes it
//! again.
//!
//! Addresses are `note:<id>`
//! ([SPEC-note-addresses](../specs/SPEC-note-addresses.md)), and the list
//! of them is `notes:all`. The dealer reads nothing of the deadlines older
//! builds wrote on notes.

pub mod note;

pub use note::NoteId;
