//! Notes as the user's ledger holds them, apart from any window: what a
//! note is called, what is written when the user leaves its text, the
//! reminder on it and the card it claims once due, and the list `Notes`
//! shows. rho-gui and rho-gui2 both read notes through here.
//!
//! A note is the user's own text, a private message: the ledger keeps a
//! revision per save and the newest is the note. The machine never writes
//! a note's text: every revision said here is a text the user left.
//!
//! Addresses are `note:<id>`
//! ([SPEC-note-addresses](../specs/SPEC-note-addresses.md)), and the list
//! of them is `notes:all`.

use jiff::Timestamp;
use rho_dealer::curve::{Curve, REMINDER_HEAD_START};
use rho_dealer::facts::{Fact, Snooze};
use rho_dealer::rank::CardKind;
use rho_dealer::{Address, Addressed, Claim, Marks};
use rho_ledger::attention::Write;

/// What a note without a first line is called.
pub const UNTITLED: &str = "untitled note";

/// The kind of the one list of every note.
pub const NOTES: &str = "notes";

/// The list of every note.
pub fn notes_address() -> Address {
    Address::new(NOTES, "all")
}

/// A note, by the id it was minted under.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NoteId(pub uuid::Uuid);

impl Addressed for NoteId {
    const KIND: &'static str = Address::NOTE;

    fn rest(&self) -> String {
        self.0.simple().to_string()
    }

    /// A UUID in its simple form, and only that, so one note has one
    /// address.
    fn from_rest(rest: &str) -> Option<Self> {
        let id = uuid::Uuid::try_parse(rest).ok()?;
        (id.simple().to_string() == rest).then_some(Self(id))
    }
}

/// The current text; a deletion leaves older revisions in the ledger,
/// but presents an empty editor until the user restores or writes text.
pub fn revision_of<'a>(marks: &'a Marks, address: &Address) -> &'a str {
    let held = marks.get(address);
    if held.deleted {
        ""
    } else {
        held.body.as_deref().unwrap_or_default()
    }
}

pub fn text_of(marks: &Marks, note: NoteId) -> String {
    revision_of(marks, &note.address()).to_owned()
}

/// What a note with `text` is called: its first line, or [`UNTITLED`].
pub fn title_of(text: &str) -> String {
    match text.lines().next().map(str::trim) {
        None | Some("") => UNTITLED.to_owned(),
        Some(title) => title.to_owned(),
    }
}

/// What a note is called, as written: its first line.
pub fn note_title(marks: &Marks, note: &Address) -> String {
    title_of(revision_of(marks, note))
}

/// The note's new revision, when the text the user left in its buffer
/// is not what the ledger already says.
pub fn write_for(marks: &Marks, note: NoteId, text: String) -> Option<Write> {
    if revision_of(marks, &note.address()) == text {
        return None;
    }
    // Keep the same identity and the older revision. A subsequent editor
    // undo writes the restored text at this address, superseding the deletion.
    let (body, deleted) = if text.is_empty() {
        (None, Some(true))
    } else {
        (Some(text), None)
    };
    Some(Write::Note {
        note: note.0,
        body,
        deleted,
    })
}

/// What a new note says about where it was made: that it is about it. No
/// text: the note has none until the user types it.
pub fn new_note_marks(note: NoteId, about: Option<&Address>) -> Vec<Write> {
    about
        .map(|about| {
            Write::Fact(Fact::About {
                node: note.address(),
                about: Some(about.clone()),
            })
        })
        .into_iter()
        .collect()
}

/// The reminder the user set on `note`, due or not: its last snooze,
/// unless done took it back.
pub fn reminder(marks: &Marks, note: &Address) -> Option<Snooze> {
    marks.get(note).facts().snooze()
}

/// Every note with a reminder, as a card waiting from when it is due:
/// the dealer holds it back until then, as it holds any snoozed card.
/// `title` reads a note's first line.
pub fn reminder_claims(marks: &Marks, title: impl Fn(NoteId) -> String) -> Vec<Claim> {
    marks
        .notes()
        .filter_map(|(address, _)| {
            let note = NoteId::from_address(address)?;
            let snooze = reminder(marks, address)?;
            let mut claim = Claim::new(
                address.clone(),
                Curve::Waiting {
                    head_start: REMINDER_HEAD_START,
                    since: snooze.until,
                },
                CardKind::Due,
                // Snoozed again, it is another reminder: a skip of the
                // last one does not hold it.
                snooze.set.timestamp().to_string(),
            );
            claim.title = title(note);
            Some(claim)
        })
        .collect()
}

/// The mail's words and the thread's title can be different.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReplyContext {
    pub mail: Option<String>,
    pub thread: Option<String>,
}

/// A visible row, derived from the latest ledger revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub note: NoteId,
    pub title: String,
    pub preview: String,
    pub written: Timestamp,
    pub reply: Option<ReplyContext>,
    /// When the reminder on it comes due, or came.
    pub reminder: Option<Timestamp>,
}

/// Match every typed term across the entire body, in any order, without
/// requiring a word to be finished before the list narrows.
pub fn listed(marks: &Marks, query: &str, place: impl Fn(&Address) -> ReplyContext) -> Vec<Listed> {
    let query = query.to_lowercase();
    let mut notes: Vec<_> = marks
        .notes()
        .filter_map(|(address, held)| {
            let note = NoteId::from_address(address)?;
            let body = held.body.as_deref()?;
            if !query.is_empty() {
                let folded = body.to_lowercase();
                if !query.split_whitespace().all(|term| folded.contains(term)) {
                    return None;
                }
            }
            Some(Listed {
                note,
                title: title_of(body),
                preview: excerpt(body.lines().skip(1).flat_map(str::split_whitespace)),
                written: Timestamp::from_millisecond(held.written_ms?).ok()?,
                reply: held.about.as_ref().map(&place),
                reminder: reminder(marks, address).map(|snooze| snooze.until),
            })
        })
        .collect();
    notes.sort_by_key(|listed| (std::cmp::Reverse(listed.written), listed.note.0));
    notes
}

/// Keep just a few words of context, with a bound even for a pasted URL.
pub fn excerpt<'a>(words: impl Iterator<Item = &'a str>) -> String {
    let mut result = String::new();
    const MAX_CHARS: usize = 52;
    for (index, word) in words.enumerate() {
        let used = result.chars().count();
        let separator = usize::from(index != 0);
        if index == 7 || used + separator + word.chars().count() > MAX_CHARS {
            if index == 0 {
                result.extend(word.chars().take(MAX_CHARS - 1));
            } else if used == MAX_CHARS {
                result.pop();
            }
            result.push('…');
            break;
        }
        if index != 0 {
            result.push(' ');
        }
        result.push_str(word);
    }
    result
}
