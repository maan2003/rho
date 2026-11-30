//! Notes as the user's ledger holds them, apart from any window: what a
//! note is called, what is written when the user leaves its text, the
//! reminder on it and the card it claims once due, and the list `Notes`
//! shows.
//!
//! A note is the user's own text, a private message: the ledger keeps a
//! revision per save and the newest is the note. The machine never writes
//! a note's text: every revision said here is a text the user left.
//!
//! Addresses are `note:<id>`
//! ([SPEC-note-addresses](../specs/SPEC-note-addresses.md)), and the list
//! of them is `notes:all`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use jiff::Timestamp;
use rho_dealer::curve::{Curve, REMINDER_HEAD_START};
use rho_dealer::facts::{Fact, Snooze};
use rho_dealer::marks::NodeMarks;
use rho_dealer::rank::CardKind;
use rho_dealer::{Address, Addressed, Claim, Marks, MarksRevision, Moved};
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

/// The card `address` claims, when it is a note with a reminder: one
/// waiting from when it is due, which the dealer holds back until then, as
/// it holds any snoozed card. `title` reads a note's first line.
fn reminder_claim(marks: &Marks, address: &Address, title: impl Fn(NoteId) -> String) -> Option<Claim> {
    let note = NoteId::from_address(address)?;
    // Only a note with text, not deleted, claims.
    marks.note(address)?;
    let snooze = reminder(marks, address)?;
    let mut claim = Claim::new(
        address.clone(),
        Curve::Waiting {
            head_start: REMINDER_HEAD_START,
            since: snooze.until,
        },
        CardKind::Due,
        // Snoozed again, it is another reminder: a skip of the last one
        // does not hold it.
        snooze.set.timestamp().to_string(),
    );
    claim.title = title(note);
    Some(claim)
}

/// Every note's reminder as a card ([`reminder_claim`]), kept as the marks
/// move: each time it follows them, it reads again only the notes among
/// the nodes that moved since it last did, and those being typed, whose
/// titles move with the typing. A claim that did not move is the same
/// `Arc`.
#[derive(Default)]
pub struct Reminders {
    /// Where the marks stood when it last followed them.
    read: Option<MarksRevision>,
    claims: BTreeMap<Address, Arc<Claim>>,
}

impl Reminders {
    /// The claims as `marks` say them now, with the notes `typed` read
    /// again.
    pub fn claims(
        &mut self,
        marks: &Marks,
        typed: impl IntoIterator<Item = NoteId>,
        title: impl Fn(NoteId) -> String,
    ) -> Vec<Arc<Claim>> {
        let moved = match self.read {
            Some(read) => marks.moved_since(read),
            None => Moved::Everything,
        };
        match moved {
            Moved::Everything => {
                self.claims = marks
                    .notes()
                    .filter_map(|(address, _)| {
                        let claim = reminder_claim(marks, address, &title)?;
                        Some((address.clone(), Arc::new(claim)))
                    })
                    .collect();
            }
            Moved::Nodes(nodes) => {
                for address in nodes {
                    self.claim(marks, address, &title);
                }
            }
        }
        for note in typed {
            self.claim(marks, &note.address(), &title);
        }
        self.read = Some(marks.revision());
        self.claims.values().cloned().collect()
    }

    fn claim(&mut self, marks: &Marks, address: &Address, title: impl Fn(NoteId) -> String) {
        match reminder_claim(marks, address, title) {
            Some(claim) if self.claims.get(address).is_some_and(|kept| **kept == claim) => {}
            Some(claim) => {
                self.claims.insert(address.clone(), Arc::new(claim));
            }
            None => {
                self.claims.remove(address);
            }
        }
    }
}

/// The mail's words and the thread's title can be different.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReplyContext {
    pub mail: Option<String>,
    pub thread: Option<String>,
}

impl ReplyContext {
    /// What a private reply is about, as its row says it: the message's
    /// first words, and the thread's subject when it is another.
    pub fn said(&self) -> String {
        match (&self.mail, &self.thread) {
            (Some(mail), Some(thread)) if mail != thread => format!(
                "{} · {}",
                excerpt(mail.split_whitespace()),
                excerpt(thread.split_whitespace())
            ),
            (Some(name), _) | (_, Some(name)) => excerpt(name.split_whitespace()),
            (None, None) => "private reply".to_owned(),
        }
    }
}

/// The private reply the user keeps on `about`, if any: the newest, the
/// one `reply privately` edits again.
pub fn private_reply(marks: &Marks, about: &Address) -> Option<NoteId> {
    marks
        .replies_to(about)
        .into_iter()
        .rev()
        .find_map(|(address, _)| NoteId::from_address(address))
}

/// A note as `Places` lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placed {
    pub note: NoteId,
    pub title: String,
    /// `note`, or `private reply` for a note about something.
    pub description: &'static str,
    /// When it was last written, in milliseconds.
    pub recency: u64,
}

/// The notes `Places` lists, by the first line `title` reads: a private
/// reply as one, a note about nothing as a note, each as new as its last
/// revision.
#[derive(Debug, PartialEq, Eq)]
pub enum PlacedNotes {
    /// Every note.
    Every(Vec<Placed>),
    /// Since it last took them: these as they are now, and these no longer
    /// notes.
    Moved {
        placed: Vec<Placed>,
        gone: Vec<NoteId>,
    },
}

/// The notes `Places` takes again since `listed`, where the marks stood
/// when it last took them: only those among the nodes that moved and
/// those in `typed`, whose titles move with the typing. Every note when
/// it never took them, or took them from another `Marks`.
pub fn placed(
    marks: &Marks,
    listed: Option<MarksRevision>,
    typed: impl IntoIterator<Item = NoteId>,
    title: impl Fn(NoteId) -> String,
) -> PlacedNotes {
    let moved = match listed {
        Some(listed) => marks.moved_since(listed),
        None => Moved::Everything,
    };
    let nodes = match moved {
        Moved::Everything => {
            return PlacedNotes::Every(
                marks
                    .notes()
                    .filter_map(|(address, held)| {
                        Some(place(NoteId::from_address(address)?, held, &title))
                    })
                    .collect(),
            );
        }
        Moved::Nodes(nodes) => nodes,
    };
    let notes: BTreeSet<NoteId> = nodes
        .into_iter()
        .filter_map(NoteId::from_address)
        .chain(typed)
        .collect();
    let (mut placed, mut gone) = (Vec::new(), Vec::new());
    for note in notes {
        match marks.note(&note.address()) {
            Some(held) => placed.push(place(note, held, &title)),
            None => gone.push(note),
        }
    }
    PlacedNotes::Moved { placed, gone }
}

fn place(note: NoteId, held: &NodeMarks, title: impl Fn(NoteId) -> String) -> Placed {
    Placed {
        note,
        title: title(note),
        description: match held.about {
            Some(_) => "private reply",
            None => "note",
        },
        recency: held.written_ms.or(held.created_ms).unwrap_or(0).max(0) as u64,
    }
}

/// How long after the last keystroke what was typed into a note is
/// written: [`Typing::write_after`] that pause.
pub const WRITE_AFTER: std::time::Duration = std::time::Duration::from_millis(700);

/// What the user typed into notes and is not written yet. Each note's
/// typed text is its newest, whatever revision arrives from another
/// device meanwhile, until it is written: every surface that edits a note
/// reads and writes it through the one `Typing`.
#[derive(Clone, Debug, Default)]
pub struct Typing {
    typed: HashMap<NoteId, (String, Edit)>,
    edits: u64,
}

/// One keystroke's worth of typing into a note, to write once nothing is
/// typed after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edit(u64);

impl Typing {
    /// The text of `note`: as the user is typing it, else as written.
    pub fn text<'a>(&'a self, marks: &'a Marks, note: NoteId) -> &'a str {
        match self.typed.get(&note) {
            Some((text, _)) => text,
            None => revision_of(marks, &note.address()),
        }
    }

    /// What `note` is called: its first line as the user is typing it,
    /// else as written.
    pub fn title(&self, marks: &Marks, note: NoteId) -> String {
        title_of(self.text(marks, note))
    }

    /// Counts what was typed into every note: what a note is called moves
    /// only when this or the marks do.
    pub fn edits(&self) -> u64 {
        self.edits
    }

    /// Whether the user typed into `note` and it is not written yet.
    pub fn typing(&self, note: NoteId) -> bool {
        self.typed.contains_key(&note)
    }

    /// Every note the user typed into and is not written yet.
    pub fn notes(&self) -> impl Iterator<Item = NoteId> + '_ {
        self.typed.keys().copied()
    }

    /// The user typed: `text` is the note now.
    pub fn typed(&mut self, note: NoteId, text: String) -> Edit {
        self.edits += 1;
        let edit = Edit(self.edits);
        self.typed.insert(note, (text, edit));
        edit
    }

    /// The revision to say for what was typed into `note`, which is then
    /// no longer being typed; `None` when nothing was, or it says what the
    /// ledger does.
    pub fn write(&mut self, marks: &Marks, note: NoteId) -> Option<Write> {
        let (text, _) = self.typed.remove(&note)?;
        write_for(marks, note, text)
    }

    /// [`Typing::write`], when `edit` is still the last thing typed into
    /// `note`: the pause after it.
    pub fn write_after(&mut self, marks: &Marks, note: NoteId, edit: Edit) -> Option<Write> {
        match self.typed.get(&note) {
            Some((_, last)) if *last == edit => self.write(marks, note),
            _ => None,
        }
    }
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

/// Every note as the `Notes` list shows it, kept as the marks move: each
/// time it follows them, it reads again only the notes among the nodes
/// that moved since it last did, not every node the user ever marked.
#[derive(Default)]
pub struct NotesList {
    /// Where the marks stood when it last followed them.
    read: Option<MarksRevision>,
    rows: HashMap<NoteId, Row>,
}

/// A note as its row shows it, but for what a reply is about, which other
/// systems name.
struct Row {
    /// Its body lowercased, for the words typed to be found in.
    folded: String,
    title: String,
    preview: String,
    written: Timestamp,
    about: Option<Address>,
    reminder: Option<Timestamp>,
}

impl Row {
    fn of(marks: &Marks, address: &Address, held: &NodeMarks) -> Option<Self> {
        let body = held.body.as_deref()?;
        Some(Row {
            folded: body.to_lowercase(),
            title: title_of(body),
            preview: excerpt(body.lines().skip(1).flat_map(str::split_whitespace)),
            written: Timestamp::from_millisecond(held.written_ms?).ok()?,
            about: held.about.clone(),
            reminder: reminder(marks, address).map(|snooze| snooze.until),
        })
    }
}

impl NotesList {
    /// Brings the rows to `marks`.
    pub fn follow(&mut self, marks: &Marks) {
        let moved = match self.read {
            Some(read) => marks.moved_since(read),
            None => Moved::Everything,
        };
        match moved {
            Moved::Everything => {
                self.rows = marks
                    .notes()
                    .filter_map(|(address, held)| {
                        Some((
                            NoteId::from_address(address)?,
                            Row::of(marks, address, held)?,
                        ))
                    })
                    .collect();
            }
            Moved::Nodes(nodes) => {
                for address in nodes {
                    let Some(note) = NoteId::from_address(address) else {
                        continue;
                    };
                    match marks
                        .note(address)
                        .and_then(|held| Row::of(marks, address, held))
                    {
                        Some(row) => self.rows.insert(note, row),
                        None => self.rows.remove(&note),
                    };
                }
            }
        }
        self.read = Some(marks.revision());
    }

    /// The notes with every typed term somewhere in the body, in any
    /// order, without requiring a word to be finished before the list
    /// narrows; the last written first.
    pub fn listed(&self, query: &str, place: impl Fn(&Address) -> ReplyContext) -> Vec<Listed> {
        let query = query.to_lowercase();
        let mut notes: Vec<_> = self
            .rows
            .iter()
            .filter(|(_, row)| {
                query
                    .split_whitespace()
                    .all(|term| row.folded.contains(term))
            })
            .map(|(note, row)| Listed {
                note: *note,
                title: row.title.clone(),
                preview: row.preview.clone(),
                written: row.written,
                reply: row.about.as_ref().map(&place),
                reminder: row.reminder,
            })
            .collect();
        notes.sort_by_key(|listed| (std::cmp::Reverse(listed.written), listed.note.0));
        notes
    }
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

#[cfg(test)]
mod tests;
