//! `🔒` local threads (`product/notes.md`, `concept Local thread`): the
//! user's own memory, as their ledger holds it, apart from any window.
//!
//! A local thread is a node of the user's sealed ledger, never a host's:
//! it syncs sealed between the user's devices with the rest of the ledger,
//! so no host and no agent reads or writes it, and no host-bound call
//! takes a [`LocalThreadId`]. The machine never writes an entry's text:
//! every revision said here is a text the user sent.
//!
//! Its entries are notes. The thread is its root note, whose own revisions
//! are its first entry; every later entry is a note of its own, said to be
//! about the root (`Fact::About`), so two devices adding entries at once
//! each keep theirs, and each entry is the newest revision said of it,
//! whichever device said it. Every note older builds wrote is a local
//! thread of one entry, with every fact said on it still its own: its
//! reminder, done and mute. An old private reply, a note about a message,
//! is its own local thread, which remembers what it was about.
//!
//! A snooze the user says on a local thread is a reminder: once due, the
//! thread claims an ordinary card ([`LocalThreads::claims`]) until done or
//! snoozed again. Its name and tags are the user's, sealed too
//! (`Fact::Named`, `Fact::Tagged`).
//!
//! Addresses are `note:<id>`
//! ([SPEC-local-thread-addresses](../specs/SPEC-local-thread-addresses.md)).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use jiff::Timestamp;
use rho_agent_types::LabelName;
use rho_dealer::curve::{Curve, REMINDER_HEAD_START};
use rho_dealer::facts::Fact;
use rho_dealer::marks::NodeMarks;
use rho_dealer::rank::CardKind;
use rho_dealer::{Address, Addressed, Claim, Marks, MarksRevision, Moved};
use rho_ledger::attention::Write;
use rho_places::TextIndex;

/// What a local thread is called when neither the user nor its first line
/// names it.
pub const UNTITLED: &str = "untitled";

/// What marks a local thread wherever it is named, before its title: on
/// its title row, its row in `Places` and its card on the Desk.
pub const SEALED: &str = "🔒";

/// A sealed `🔒` local thread, by its root note. Its text form is the one
/// notes always had, `note:<uuid>` in the UUID's simple form and only that
/// form, so every fact said on a note before local threads (its text, its
/// reminder, done) is said on the local thread it is now. A thread's zone
/// is in its identity: no host-bound call takes a `LocalThreadId`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LocalThreadId(pub uuid::Uuid);

impl Addressed for LocalThreadId {
    const KIND: &'static str = Address::NOTE;

    fn rest(&self) -> String {
        self.0.simple().to_string()
    }

    /// A UUID in its simple form, and only that, so one thread has one
    /// address.
    fn from_rest(rest: &str) -> Option<Self> {
        let id = uuid::Uuid::try_parse(rest).ok()?;
        (id.simple().to_string() == rest).then_some(Self(id))
    }
}

/// An entry of a local thread, by the note it is: its address is the
/// note's, `note:<uuid>`, and the root's first entry is the root itself,
/// so its id is the thread's. [`entry_of`] says which thread an entry is
/// in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntryId(pub uuid::Uuid);

impl Addressed for EntryId {
    const KIND: &'static str = Address::NOTE;

    fn rest(&self) -> String {
        self.0.simple().to_string()
    }

    fn from_rest(rest: &str) -> Option<Self> {
        LocalThreadId::from_rest(rest).map(|thread| Self(thread.0))
    }
}

/// A local thread as it reads now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalThread {
    pub id: LocalThreadId,
    /// What the user named it, else the first line of its oldest entry.
    pub title: String,
    /// Newest first, as a thread reads; never empty.
    pub entries: Vec<Entry>,
    pub tags: Vec<LabelName>,
    /// What the thread is about, for the screen to quote quietly: the
    /// message an old private reply was written under, or the entry a
    /// fork was forked from ([`forked`]). `None` for every other thread.
    pub about: Option<Address>,
}

/// One entry, as its newest revision says it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: EntryId,
    pub text: String,
    /// When its newest revision was said.
    pub written: Timestamp,
}

/// The thread the note at `note` is an entry of, by what it is said to
/// be about: the thread it was added to, else its own. A note about
/// anything else, a message, is a thread of its own.
fn root_of(note: uuid::Uuid, held: &NodeMarks) -> LocalThreadId {
    held.about
        .as_ref()
        .and_then(LocalThreadId::from_address)
        .unwrap_or(LocalThreadId(note))
}

/// The thread `entry` is in, while it has text: what a search hit on it
/// opens.
pub fn entry_of(marks: &Marks, entry: EntryId) -> Option<LocalThreadId> {
    Some(root_of(entry.0, marks.note(&entry.address())?))
}

/// The local thread `id` as the marks say it; `None` while it has no
/// entry with text, so a thread whose every entry was deleted, or that was
/// never sent, is gone. An entry of another thread is no thread.
pub fn thread(marks: &Marks, id: LocalThreadId) -> Option<LocalThread> {
    let address = id.address();
    let root = marks.get(&address);
    if root_of(id.0, root) != id {
        return None;
    }
    let mut entries: Vec<(Timestamp, Entry)> = (marks.note(&address).map(|held| (&address, held)))
        .into_iter()
        .chain(marks.notes_about(&address))
        .filter_map(|(address, held)| {
            let entry = Entry {
                id: EntryId::from_address(address)?,
                text: held.body.clone()?,
                written: held.written?,
            };
            Some((held.created?, entry))
        })
        .collect();
    // In the order they were first sent, which an edit keeps.
    entries.sort_by_key(|(created, entry)| std::cmp::Reverse((*created, entry.id)));
    let oldest = &entries.last()?.1;
    let title = match root.name.as_deref() {
        Some(name) => name.to_owned(),
        None => title_of(&oldest.text),
    };
    Some(LocalThread {
        id,
        title,
        entries: entries.into_iter().map(|(_, entry)| entry).collect(),
        tags: (root.tags.iter())
            .filter_map(|tag| LabelName::kept(tag).ok())
            .collect(),
        about: root.about.clone().or_else(|| root.forked.clone()),
    })
}

/// What a thread whose oldest entry says `text` is called: its first line,
/// or [`UNTITLED`].
fn title_of(text: &str) -> String {
    match text.lines().next().map(str::trim) {
        None | Some("") => UNTITLED.to_owned(),
        Some(title) => title.to_owned(),
    }
}

/// What sending `text` from the thread's Draft says: a new entry, or with
/// `editing`, that entry's text replaced in place, and sent empty, the
/// entry deleted. The first entry of a thread with none is the root note
/// itself; a later one is a note of its own, about the root. Nothing when
/// nothing would change.
pub fn send(
    marks: &Marks,
    thread: LocalThreadId,
    editing: Option<EntryId>,
    text: String,
) -> Vec<Write> {
    if let Some(entry) = editing {
        return revise(marks, entry, text).into_iter().collect();
    }
    if text.is_empty() {
        return Vec::new();
    }
    if self::thread(marks, thread).is_none() {
        return vec![Write::Note {
            note: thread.0,
            body: Some(text),
            deleted: None,
        }];
    }
    let entry = EntryId(uuid::Uuid::new_v4());
    vec![
        Write::Fact(Fact::About {
            node: entry.address(),
            about: Some(thread.address()),
        }),
        Write::Note {
            note: entry.0,
            body: Some(text),
            deleted: None,
        },
    ]
}

/// The entry's new revision, when `text` is not what the ledger already
/// says: empty, its deletion, which keeps the older revisions under the
/// same identity for an undo to say again.
fn revise(marks: &Marks, entry: EntryId, text: String) -> Option<Write> {
    let held = marks.get(&entry.address());
    let now = match held.deleted {
        true => "",
        false => held.body.as_deref().unwrap_or_default(),
    };
    if now == text {
        return None;
    }
    let (body, deleted) = match text.is_empty() {
        true => (None, Some(true)),
        false => (Some(text), None),
    };
    Some(Write::Note {
        note: entry.0,
        body,
        deleted,
    })
}

/// What the user calls the thread from now: `name`, or with nothing but
/// spaces, its first line again.
pub fn rename(thread: LocalThreadId, name: &str) -> Write {
    let name = name.trim();
    Write::Fact(Fact::Named {
        node: thread.address(),
        name: (!name.is_empty()).then(|| name.to_owned()),
    })
}

/// The thread's tags from now: `tags`, each once, sealed with the rest of
/// the thread.
pub fn tag(thread: LocalThreadId, tags: impl IntoIterator<Item = LabelName>) -> Write {
    let tags: BTreeSet<LabelName> = tags.into_iter().collect();
    Write::Fact(Fact::Tagged {
        node: thread.address(),
        tags: tags.iter().map(|tag| tag.as_str().to_owned()).collect(),
    })
}

/// What forking `fork` from `entry` says: the entry it is about, which
/// its screen quotes quietly. Said as the fork opens, as its tags are;
/// a fork never sent is no thread, and this says nothing of one.
pub fn forked(fork: LocalThreadId, entry: EntryId) -> Write {
    Write::Fact(Fact::Forked {
        node: fork.address(),
        from: entry.address(),
    })
}

/// What `fork thread` from `thread` does.
#[derive(Debug)]
pub enum Fork {
    /// Opens the tangent already forked from the entry.
    Tangent(LocalThreadId),
    /// Opens a fresh thread, which these writes give the thread's tags
    /// and, forked from an entry, say is about it. Its Draft starts empty:
    /// its `about ·` line says what it came from, so no quote of the entry
    /// stands in its words to become its subject.
    New {
        fork: LocalThreadId,
        writes: Vec<Write>,
    },
}

/// `fork thread` from `thread`, from the entry under the point, `from`,
/// when there is one: one tangent to an entry.
pub fn fork(marks: &Marks, thread: LocalThreadId, from: Option<EntryId>) -> Fork {
    if let Some(tangent) = from.and_then(|from| tangents(marks).remove(&from)) {
        return Fork::Tangent(tangent);
    }
    let fork = LocalThreadId(uuid::Uuid::new_v4());
    let tags = self::thread(marks, thread).map_or_else(Vec::new, |thread| thread.tags);
    let tagged = (!tags.is_empty()).then(|| tag(fork, tags));
    let writes = tagged
        .into_iter()
        .chain(from.map(|from| forked(fork, from)))
        .collect();
    Fork::New { fork, writes }
}

/// The one tangent each entry has, by the entry: the thread forked from
/// it, while that is a thread. An entry forked twice before forks were
/// one to an entry keeps the fork first by id.
pub fn tangents(marks: &Marks) -> BTreeMap<EntryId, LocalThreadId> {
    let mut tangents = BTreeMap::new();
    for fork in threads(marks) {
        let from = marks.get(&fork.address()).forked.as_ref();
        if let Some(from) = from.and_then(EntryId::from_address) {
            tangents.entry(from).or_insert(fork);
        }
    }
    tangents
}

/// Every local thread with an entry with text.
fn threads(marks: &Marks) -> BTreeSet<LocalThreadId> {
    marks
        .notes()
        .filter_map(|(address, held)| Some(root_of(address.as_note()?, held)))
        .collect()
}

/// The thread a move of `node` moved, when it is a note: the one it is,
/// or the one it is an entry of. What a note is about is said as it is
/// begun and never again, so a note never moves between threads.
fn moved_thread(marks: &Marks, node: &Address) -> Option<LocalThreadId> {
    Some(root_of(node.as_note()?, marks.get(node)))
}

/// The card `thread` claims once the reminder on it is due: an ordinary
/// wait from then, pressing as mail addressed to the user does. The
/// dealer holds it back until then, as it holds any snoozed card, and
/// makes it live for the hour after, so it chimes as it comes; done takes
/// the snooze back, and an unsnooze clears it.
fn claim(marks: &Marks, id: LocalThreadId) -> Option<Claim> {
    let thread = thread(marks, id)?;
    let snooze = marks.get(&id.address()).facts().snooze()?;
    let mut claim = Claim::new(
        id.address(),
        Curve::Waiting {
            head_start: REMINDER_HEAD_START,
            since: snooze.until,
        },
        CardKind::Waits,
        // Snoozed again, it is another reminder.
        snooze.set.timestamp().to_string(),
    );
    claim.title = format!("{SEALED} {}", thread.title);
    claim.labels = thread.tags.iter().map(ToString::to_string).collect();
    Some(claim)
}

/// Every local thread's reminder as a card, kept as the marks move: each
/// time it follows them, it reads again only the threads among the nodes
/// that moved since it last did. A claim that did not move is the same
/// `Arc`.
#[derive(Default)]
pub struct LocalThreads {
    /// Where the marks stood when it last followed them.
    read: Option<MarksRevision>,
    claims: BTreeMap<LocalThreadId, Arc<Claim>>,
}

impl LocalThreads {
    /// The claims as `marks` say them now.
    pub fn claims(&mut self, marks: &Marks) -> Vec<Arc<Claim>> {
        let moved = match self.read {
            Some(read) => marks.moved_since(read),
            None => Moved::Everything,
        };
        match moved {
            Moved::Everything => {
                self.claims = threads(marks)
                    .into_iter()
                    .filter_map(|id| Some((id, Arc::new(claim(marks, id)?))))
                    .collect();
            }
            Moved::Nodes(nodes) => {
                let moved: BTreeSet<LocalThreadId> = (nodes.into_iter())
                    .filter_map(|node| moved_thread(marks, node))
                    .collect();
                for id in moved {
                    match claim(marks, id) {
                        Some(claim) if self.claims.get(&id).is_some_and(|kept| **kept == claim) => {
                        }
                        Some(claim) => {
                            self.claims.insert(id, Arc::new(claim));
                        }
                        None => {
                            self.claims.remove(&id);
                        }
                    }
                }
            }
        }
        self.read = Some(marks.revision());
        self.claims.values().cloned().collect()
    }
}

/// A local thread as `Places` lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placed {
    pub thread: LocalThreadId,
    pub title: String,
    /// The first words of its newest entry.
    pub status: String,
    /// When it was last written, in milliseconds.
    pub recency: u64,
}

/// The local threads `Places` lists.
#[derive(Debug, PartialEq, Eq)]
pub enum PlacedThreads {
    /// Every one.
    Every(Vec<Placed>),
    /// Since it last took them: these as they are now, and these no longer
    /// threads.
    Moved {
        placed: Vec<Placed>,
        gone: Vec<LocalThreadId>,
    },
}

fn place(thread: LocalThread) -> Placed {
    let newest = &thread.entries[0];
    // Its row shows its title already: an entry led by it says what
    // follows, and words that mark code read without their backticks.
    let words = match newest.text.trim_start().split_once('\n') {
        Some((first, rest)) if first.trim() == thread.title => rest,
        None if newest.text.trim() == thread.title => "",
        _ => &newest.text,
    };
    Placed {
        thread: thread.id,
        title: thread.title,
        status: excerpt(rho_places::snippet::unticked(words).split_whitespace()),
        recency: (thread.entries.iter())
            .map(|entry| entry.written.as_millisecond())
            .max()
            .unwrap_or(0)
            .max(0) as u64,
    }
}

/// The local threads `Places` takes again since `listed`, where the marks
/// stood when it last took them: only those among the nodes that moved.
/// Every thread when it never took them, or took them from another
/// `Marks`.
pub fn placed(marks: &Marks, listed: Option<MarksRevision>) -> PlacedThreads {
    let moved = match listed {
        Some(listed) => marks.moved_since(listed),
        None => Moved::Everything,
    };
    let nodes = match moved {
        Moved::Everything => {
            return PlacedThreads::Every(
                threads(marks)
                    .into_iter()
                    .filter_map(|id| Some(place(thread(marks, id)?)))
                    .collect(),
            );
        }
        Moved::Nodes(nodes) => nodes,
    };
    let moved: BTreeSet<LocalThreadId> = (nodes.into_iter())
        .filter_map(|node| moved_thread(marks, node))
        .collect();
    let (mut placed, mut gone) = (Vec::new(), Vec::new());
    for id in moved {
        match thread(marks, id) {
            Some(thread) => placed.push(place(thread)),
            None => gone.push(id),
        }
    }
    PlacedThreads::Moved { placed, gone }
}

/// Brings `index` to the words of every entry with text, each as new as
/// its last revision, from where the marks stood when it was last brought
/// up, `indexed`: only the entries that moved since, or every one when it
/// never was, or was from another `Marks`.
pub fn index(marks: &Marks, indexed: Option<MarksRevision>, index: &mut TextIndex<EntryId>) {
    let moved = match indexed {
        Some(indexed) => marks.moved_since(indexed),
        None => Moved::Everything,
    };
    let entry = |address: &Address| EntryId::from_address(address);
    let words = |held: &NodeMarks| {
        let time = held
            .written
            .map_or(0, |at| at.as_millisecond().max(0) as u64);
        (held.body.clone().unwrap_or_default(), time)
    };
    match moved {
        Moved::Everything => {
            let live: BTreeMap<EntryId, &NodeMarks> = (marks.notes())
                .filter_map(|(address, held)| Some((entry(address)?, held)))
                .collect();
            index.retain(|entry| live.contains_key(entry));
            for (entry, held) in live {
                let (text, time) = words(held);
                index.update(entry, text, time);
            }
        }
        Moved::Nodes(nodes) => {
            for address in nodes {
                let Some(entry) = entry(address) else {
                    continue;
                };
                match marks.note(address) {
                    Some(held) => {
                        let (text, time) = words(held);
                        index.update(entry, text, time);
                    }
                    None => index.remove(&entry),
                }
            }
        }
    }
}

/// What the echo line calls `entry`: the first words of its newest
/// revision, deleted or not, as `delete entry` and its undo name it.
pub fn entry_words(marks: &Marks, entry: EntryId) -> Option<String> {
    let body = marks.get(&entry.address()).body.as_deref()?;
    Some(excerpt(body.split_whitespace()))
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
