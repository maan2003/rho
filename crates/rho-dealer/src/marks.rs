//! What each node comes to: the user's entries ([`crate::facts`]) folded
//! in time order.
//!
//! Attention facts are kept per node for [`crate::facts::Facts`] to read.
//! What a note is about settles on the last one said. A note is its newest
//! revision, and so is a bookmark. A retracted entry counts for nothing,
//! whenever the retract arrives. The label, deadline and name facts older
//! builds wrote are about no node ([`Fact::node`]), so nothing here reads
//! them.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

use jiff::{SignedDuration, Timestamp, Zoned};

use crate::address::Address;
use crate::facts::{Entry, EntryId, Fact, Facts};

/// Everything the user said about one node. Which fields mean anything
/// depends on the node: only a note has a body.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NodeMarks {
    /// Its attention facts, oldest first, none retracted.
    pub facts: Vec<Entry>,
    /// A note's text; its first line is its title.
    pub body: Option<String>,
    /// When the note's newest revision was written.
    pub written_ms: Option<i64>,
    pub created_ms: Option<i64>,
    /// A note the user deleted.
    pub deleted: bool,
    /// What a note is about.
    pub about: Option<Address>,
    /// A bookmark's page, until it is removed.
    pub bookmark: Option<Bookmark>,
}

/// A page the user keeps by name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bookmark {
    pub title: String,
    pub url: String,
}

static EMPTY: NodeMarks = NodeMarks {
    facts: Vec::new(),
    body: None,
    written_ms: None,
    created_ms: None,
    deleted: false,
    about: None,
    bookmark: None,
};

impl NodeMarks {
    pub fn facts(&self) -> Facts<'_> {
        Facts(&self.facts)
    }

    /// A note's title: the first line of its body.
    pub fn title(&self) -> &str {
        self.body
            .as_deref()
            .and_then(|body| body.lines().next())
            .unwrap_or("")
            .trim()
    }
}

/// Every entry this device holds, folded by node.
pub struct Marks {
    entries: BTreeMap<EntryId, Entry>,
    retracted: HashSet<EntryId>,
    by_node: HashMap<Address, BTreeSet<EntryId>>,
    nodes: HashMap<Address, NodeMarks>,
    /// The nodes that are notes ([`is_note`]): a few among every thread
    /// and card the user marked, read on every rank.
    notes: BTreeSet<Address>,
    /// The nodes the user muted or snoozed ([`is_minded`]): a few among
    /// every thread and card the user marked, read as `Places` opens.
    minded: BTreeSet<Address>,
    /// The newest instant any entry or revision here was said at.
    newest: Option<Timestamp>,
    /// Which `Marks` this is, so a revision of another is told apart.
    identity: u64,
    /// The nodes each apply moved, in the order it did.
    moves: Vec<Address>,
}

impl Default for Marks {
    fn default() -> Self {
        static MADE: AtomicU64 = AtomicU64::new(0);
        Self {
            entries: BTreeMap::new(),
            retracted: HashSet::new(),
            by_node: HashMap::new(),
            nodes: HashMap::new(),
            notes: BTreeSet::new(),
            minded: BTreeSet::new(),
            newest: None,
            identity: MADE.fetch_add(1, Ordering::Relaxed),
            moves: Vec::new(),
        }
    }
}

/// Whether `node` is a note with text that is not deleted.
fn is_note(node: &Address, marks: &NodeMarks) -> bool {
    node.as_note().is_some()
        && marks.body.as_ref().is_some_and(|body| !body.is_empty())
        && !marks.deleted
}

/// Whether the user muted the node, or snoozed it, the snooze over or not.
fn is_minded(marks: &NodeMarks) -> bool {
    let facts = marks.facts();
    facts.muted() || facts.snooze().is_some()
}

/// Where a [`Marks`] stood: [`Marks::moved_since`] says which nodes moved
/// after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarksRevision {
    identity: u64,
    moves: usize,
}

/// A copy of a [`Marks`] as it stood at [`Self::revision`], to read on
/// another thread while the original moves on: what moved in the original
/// since is [`Marks::moved_since`] that revision.
pub struct Snapshot {
    marks: Marks,
    revision: MarksRevision,
}

impl Snapshot {
    pub fn marks(&self) -> &Marks {
        &self.marks
    }

    /// Where the original stood when it was copied.
    pub fn revision(&self) -> MarksRevision {
        self.revision
    }
}

/// What moved in a [`Marks`] since a revision.
#[derive(Debug, PartialEq, Eq)]
pub enum Moved<'a> {
    /// These nodes, each once.
    Nodes(BTreeSet<&'a Address>),
    /// The revision is another `Marks`'s, such as one the ledger replaced
    /// whole: anything may have moved.
    Everything,
}

impl Marks {
    /// Takes in entries from any device, in any order and any number of
    /// times, and says which nodes moved.
    pub fn apply(&mut self, entries: impl IntoIterator<Item = Entry>) -> BTreeSet<Address> {
        let mut touched = BTreeSet::new();
        for entry in entries {
            let id = entry.id();
            if self.entries.contains_key(&id) {
                continue;
            }
            self.saw(id.at);
            match &entry.fact {
                Fact::Retract { of } => {
                    self.retracted.insert(*of);
                    if let Some(node) = self.entries.get(of).and_then(|entry| entry.fact.node()) {
                        touched.insert(node);
                    }
                }
                fact => {
                    if let Some(node) = fact.node() {
                        self.by_node.entry(node.clone()).or_default().insert(id);
                        touched.insert(node);
                    }
                }
            }
            self.entries.insert(id, entry);
        }
        for node in &touched {
            self.refresh(node);
        }
        self.moves.extend(touched.iter().cloned());
        touched
    }

    /// Where these marks stand now.
    pub fn revision(&self) -> MarksRevision {
        MarksRevision {
            identity: self.identity,
            moves: self.moves.len(),
        }
    }

    /// A copy of these marks as they stand now. The copy is another
    /// `Marks`: its own revisions say nothing of these.
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            marks: Marks {
                entries: self.entries.clone(),
                retracted: self.retracted.clone(),
                by_node: self.by_node.clone(),
                nodes: self.nodes.clone(),
                notes: self.notes.clone(),
                minded: self.minded.clone(),
                newest: self.newest,
                ..Marks::default()
            },
            revision: self.revision(),
        }
    }

    /// The nodes that moved after `revision`.
    pub fn moved_since(&self, revision: MarksRevision) -> Moved<'_> {
        match self.moves.get(revision.moves..) {
            Some(moved) if revision.identity == self.identity => {
                Moved::Nodes(moved.iter().collect())
            }
            _ => Moved::Everything,
        }
    }

    fn saw(&mut self, at: Timestamp) {
        self.newest = Some(self.newest.map_or(at, |newest| newest.max(at)));
    }

    /// When something said `now` is said: never at or before anything
    /// already here, so it sorts after everything this device has seen.
    pub fn next_at(&self, now: &Zoned) -> Zoned {
        match self.newest {
            Some(newest) if newest >= now.timestamp() => {
                (newest + SignedDuration::from_nanos(1)).to_zoned(now.time_zone().clone())
            }
            _ => now.clone(),
        }
    }

    fn refresh(&mut self, node: &Address) {
        let mut marks = NodeMarks::default();
        let ids = self.by_node.get(node);
        for id in ids.into_iter().flatten() {
            if self.retracted.contains(id) {
                continue;
            }
            let entry = &self.entries[id];
            match &entry.fact {
                Fact::Snooze { .. }
                | Fact::Piled { .. }
                | Fact::Todo { .. }
                | Fact::Settled { .. }
                | Fact::Mute { .. }
                | Fact::Unmute { .. }
                | Fact::Read { .. }
                | Fact::Skip { .. }
                | Fact::Remind { .. } => marks.facts.push(entry.clone()),
                Fact::About { about, .. } => marks.about = about.clone(),
                Fact::Wrote { text, created, .. } => {
                    marks.body = Some(text.clone());
                    marks.written_ms = Some(entry.at.timestamp().as_millisecond());
                    marks.created_ms = Some(created.as_millisecond());
                    marks.deleted = false;
                }
                Fact::Deleted { .. } => marks.deleted = true,
                Fact::Bookmarked { title, url, .. } => {
                    marks.bookmark = Some(Bookmark {
                        title: title.clone(),
                        url: url.clone(),
                    });
                }
                Fact::Unbookmarked { .. } => marks.bookmark = None,
                Fact::Deadline { .. }
                | Fact::Named { .. }
                | Fact::Label { .. }
                | Fact::Unlabel { .. }
                | Fact::Repository { .. }
                | Fact::Host { .. }
                | Fact::Labeled { .. }
                | Fact::Retract { .. } => {}
            }
        }
        if is_note(node, &marks) {
            self.notes.insert(node.clone());
        } else {
            self.notes.remove(node);
        }
        if is_minded(&marks) {
            self.minded.insert(node.clone());
        } else {
            self.minded.remove(node);
        }
        if marks == NodeMarks::default() {
            self.nodes.remove(node);
        } else {
            self.nodes.insert(node.clone(), marks);
        }
    }

    /// What was said about a node; nothing, for a node never marked.
    pub fn get(&self, node: &Address) -> &NodeMarks {
        self.nodes.get(node).unwrap_or(&EMPTY)
    }

    pub fn nodes(&self) -> impl Iterator<Item = (&Address, &NodeMarks)> {
        self.nodes.iter()
    }

    /// Whether this device holds nothing at all yet.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Every note that has text and is not deleted.
    pub fn notes(&self) -> impl Iterator<Item = (&Address, &NodeMarks)> {
        self.notes.iter().map(|node| (node, &self.nodes[node]))
    }

    /// Every node the user muted, or snoozed, the snooze over or not.
    pub fn minded(&self) -> impl Iterator<Item = (&Address, &NodeMarks)> {
        self.minded.iter().map(|node| (node, &self.nodes[node]))
    }

    /// The note at `node`, when it has text and is not deleted.
    pub fn note(&self, node: &Address) -> Option<&NodeMarks> {
        self.nodes.get(node).filter(|marks| is_note(node, marks))
    }

    /// Every bookmark the user keeps.
    pub fn bookmarks(&self) -> impl Iterator<Item = (&Address, &Bookmark)> {
        self.nodes
            .iter()
            .filter_map(|(node, marks)| Some((node, marks.bookmark.as_ref()?)))
    }

    /// The user's private replies under `node`: the notes about it, oldest
    /// first. A note made and not yet typed into has no text and is not
    /// a reply yet.
    pub fn replies_to(&self, node: &Address) -> Vec<(&Address, &NodeMarks)> {
        let mut replies: Vec<_> = self
            .notes()
            .filter(|(_, marks)| marks.about.as_ref() == Some(node))
            .collect();
        replies.sort_by_key(|(_, marks)| marks.created_ms);
        replies
    }

    /// Every private reply, by what it is about, as [`Self::replies_to`]
    /// says each node's: one walk of the notes for a page of many nodes.
    pub fn replies(&self) -> HashMap<&Address, Vec<(&Address, &NodeMarks)>> {
        let mut replies: HashMap<&Address, Vec<_>> = HashMap::new();
        for (note, marks) in self.notes() {
            if let Some(about) = &marks.about {
                replies.entry(about).or_default().push((note, marks));
            }
        }
        for under in replies.values_mut() {
            under.sort_by_key(|(_, marks)| marks.created_ms);
        }
        replies
    }
}

#[cfg(test)]
mod tests {
    use jiff::tz::TimeZone;

    use super::*;
    use crate::facts::Device;

    const LAPTOP: Device = Device([1; 16]);
    const PHONE: Device = Device([2; 16]);

    fn agent() -> Address {
        Address::new("agent", "00jvj4xuk96p")
    }

    fn at(minute: i64) -> Zoned {
        Timestamp::from_second(1_800_000_000 + minute * 60)
            .unwrap()
            .to_zoned(TimeZone::UTC)
    }

    fn said(device: Device, minute: i64, fact: Fact) -> Entry {
        Entry {
            device,
            at: at(minute),
            fact,
        }
    }

    /// What moved since a revision is what each apply after it touched,
    /// a retract's node included, each once; an entry heard again moves
    /// nothing; another `Marks`'s revision says anything may have moved.
    #[test]
    fn moved_since_says_which_nodes_the_applies_after_it_touched() {
        let about = |minute, node: &str| {
            said(
                LAPTOP,
                minute,
                Fact::About {
                    node: Address::new("note", node),
                    about: None,
                },
            )
        };
        let node = |key: &str| Address::new("note", key);
        let mut marks = Marks::default();
        let first = about(1, "a");
        marks.apply([first.clone(), about(2, "b")]);
        let before = marks.revision();
        assert_eq!(marks.moved_since(before), Moved::Nodes(BTreeSet::new()));

        marks.apply([first.clone(), about(3, "c"), about(4, "c")]);
        marks.apply([said(PHONE, 5, Fact::Retract { of: first.id() })]);
        assert_eq!(
            marks.moved_since(before),
            Moved::Nodes([&node("a"), &node("c")].into_iter().collect())
        );
        assert_eq!(
            Marks::default().moved_since(before),
            Moved::Everything,
            "a revision of other marks"
        );
    }

    /// A snapshot reads as the marks did when it was taken, a retract and
    /// the newest instant included; what the original applies after moves
    /// since the snapshot's revision, and the copy is another `Marks`.
    #[test]
    fn a_snapshot_reads_as_the_marks_did_and_the_original_moves_on_from_it() {
        let about = |minute, node: &str, about| {
            said(
                LAPTOP,
                minute,
                Fact::About {
                    node: Address::new("note", node),
                    about,
                },
            )
        };
        let node = |key: &str| Address::new("note", key);
        let mut marks = Marks::default();
        let first = about(1, "a", Some(agent()));
        marks.apply([first.clone(), about(2, "b", Some(agent()))]);
        marks.apply([said(PHONE, 3, Fact::Retract { of: first.id() })]);
        let snapshot = marks.snapshot();
        marks.apply([about(4, "b", None), about(5, "c", Some(agent()))]);

        assert_eq!(
            marks.moved_since(snapshot.revision()),
            Moved::Nodes([&node("b"), &node("c")].into_iter().collect())
        );
        let copy = snapshot.marks();
        assert_eq!(copy.get(&node("a")).about, None, "retracted before");
        assert_eq!(copy.get(&node("b")).about, Some(agent()));
        assert_eq!(marks.get(&node("b")).about, None);
        assert_eq!(copy.get(&node("c")), &NodeMarks::default());
        assert!(
            copy.next_at(&at(0)) > at(3),
            "what the copy says sorts after what it holds"
        );
        assert_eq!(
            copy.moved_since(snapshot.revision()),
            Moved::Everything,
            "the copy is another `Marks`"
        );
    }

    #[test]
    fn what_a_note_is_about_settles_on_the_last_thing_said_from_any_device() {
        let mut marks = Marks::default();
        let about = |device, minute, key: &str| {
            said(
                device,
                minute,
                Fact::About {
                    node: agent(),
                    about: Some(Address::new("thread", key)),
                },
            )
        };
        let entries = [about(LAPTOP, 0, "eng"), about(PHONE, 1, "fixer")];
        // Arriving in any order, and twice, comes to the same.
        let mut backwards = entries.to_vec();
        backwards.reverse();
        marks.apply(backwards);
        let touched = marks.apply(entries);
        assert!(touched.is_empty(), "entries already held move nothing");
        assert_eq!(
            marks.get(&agent()).about,
            Some(Address::new("thread", "fixer"))
        );
    }

    /// The label, deadline and name facts older builds wrote still decode,
    /// and come to nothing: no node, no move. A deadline left in a log
    /// can never deal a card that no verdict settles.
    #[test]
    fn old_label_deadline_and_name_facts_come_to_nothing() {
        let mut marks = Marks::default();
        let label = uuid::Uuid::new_v4();
        let entries = [
            said(
                LAPTOP,
                0,
                Fact::Label {
                    label,
                    name: "rho".into(),
                    parent: None,
                },
            ),
            said(
                LAPTOP,
                1,
                Fact::Repository {
                    label,
                    url: Some("https://example.com/rho".into()),
                },
            ),
            said(
                LAPTOP,
                2,
                Fact::Host {
                    label,
                    host: Some("local:/run/rho".into()),
                },
            ),
            said(
                PHONE,
                3,
                Fact::Labeled {
                    node: agent(),
                    label,
                    present: true,
                },
            ),
            said(PHONE, 4, Fact::Unlabel { label }),
            said(
                PHONE,
                5,
                Fact::Deadline {
                    node: Address::note(uuid::Uuid::new_v4()),
                    by: crate::until::Until::Day(jiff::civil::date(2026, 1, 1)),
                    lead_days: 3,
                },
            ),
            said(
                LAPTOP,
                6,
                Fact::Named {
                    node: agent(),
                    name: Some("fixer".into()),
                },
            ),
        ];
        let read: Vec<Entry> = entries
            .iter()
            .map(|entry| Entry::decode(&entry.encode()).expect("an old label fact decodes"))
            .collect();
        assert!(marks.apply(read).is_empty());
        assert_eq!(marks.nodes().count(), 0);
        assert!(!marks.is_empty(), "the entries are still held");
    }

    #[test]
    fn a_retract_takes_an_entry_back_whenever_it_arrives() {
        let mut marks = Marks::default();
        let about = |device, minute, key: &str| {
            said(
                device,
                minute,
                Fact::About {
                    node: agent(),
                    about: Some(Address::new("thread", key)),
                },
            )
        };
        let moved = about(PHONE, 1, "new");
        let retract = said(PHONE, 2, Fact::Retract { of: moved.id() });
        marks.apply([about(LAPTOP, 0, "old"), retract]);
        marks.apply([moved]);
        assert_eq!(
            marks.get(&agent()).about,
            Some(Address::new("thread", "old"))
        );
    }

    #[test]
    fn a_note_is_its_newest_revision_from_any_device() {
        let mut marks = Marks::default();
        let id = uuid::Uuid::new_v4();
        let wrote = |device, minute, text: &str| {
            said(
                device,
                minute,
                Fact::Wrote {
                    note: id,
                    text: text.into(),
                    created: at(0).timestamp(),
                },
            )
        };
        marks.apply([wrote(PHONE, 2, "buy milk"), wrote(LAPTOP, 1, "buy")]);
        let note = marks.get(&Address::note(id));
        assert_eq!(note.title(), "buy milk");
        assert_eq!(note.created_ms, Some(at(0).timestamp().as_millisecond()));
        assert_eq!(note.written_ms, Some(at(2).timestamp().as_millisecond()));
        assert_eq!(marks.notes().count(), 1);
    }

    /// A deletion is a fact in order with the revisions: one said after the
    /// newest revision removes the note, and a revision said after it, or
    /// a retract of it, brings the note back; that revision taken back,
    /// the note is gone again.
    #[test]
    fn a_deleted_note_comes_back_with_a_later_revision_or_a_retract() {
        let mut marks = Marks::default();
        let id = uuid::Uuid::new_v4();
        let wrote = |minute, text: &str| {
            said(
                LAPTOP,
                minute,
                Fact::Wrote {
                    note: id,
                    text: text.into(),
                    created: at(0).timestamp(),
                },
            )
        };
        let deleted = said(PHONE, 2, Fact::Deleted { note: id });
        marks.apply([wrote(1, "milk"), deleted.clone()]);
        assert_eq!(marks.notes().count(), 0);
        assert!(marks.get(&Address::note(id)).deleted);
        let again = wrote(3, "milk and eggs");
        marks.apply([again.clone()]);
        assert_eq!(marks.get(&Address::note(id)).title(), "milk and eggs");
        assert!(!marks.get(&Address::note(id)).deleted);
        assert_eq!(marks.notes().count(), 1);
        // Its last revision taken back, it is deleted again.
        marks.apply([said(PHONE, 4, Fact::Retract { of: again.id() })]);
        assert_eq!(marks.notes().count(), 0);

        let mut marks = Marks::default();
        marks.apply([
            wrote(1, "milk"),
            deleted.clone(),
            said(PHONE, 3, Fact::Retract { of: deleted.id() }),
        ]);
        assert_eq!(marks.notes().count(), 1);
    }

    /// A note about a message is a private reply under it, in the order
    /// the notes were made, whatever order they were last written in. A
    /// deleted one, and one with no text yet, are not replies.
    #[test]
    fn notes_about_a_message_are_its_private_replies_oldest_first() {
        let mut marks = Marks::default();
        let (first, second, empty, gone) = (
            uuid::Uuid::new_v4(),
            uuid::Uuid::new_v4(),
            uuid::Uuid::new_v4(),
            uuid::Uuid::new_v4(),
        );
        let about = |minute, note| {
            said(
                LAPTOP,
                minute,
                Fact::About {
                    node: Address::note(note),
                    about: Some(agent()),
                },
            )
        };
        let wrote = |minute, note, text: &str, created| {
            said(
                PHONE,
                minute,
                Fact::Wrote {
                    note,
                    text: text.into(),
                    created: at(created).timestamp(),
                },
            )
        };
        marks.apply([
            about(0, first),
            about(1, second),
            about(2, empty),
            about(3, gone),
            wrote(9, first, "first, edited last", 0),
            wrote(5, second, "second", 1),
            wrote(6, gone, "gone", 3),
            said(PHONE, 7, Fact::Deleted { note: gone }),
        ]);
        let replies: Vec<&str> = marks
            .replies_to(&agent())
            .into_iter()
            .map(|(_, marks)| marks.title())
            .collect();
        assert_eq!(replies, ["first, edited last", "second"]);
        assert!(marks.replies_to(&Address::note(first)).is_empty());
        // All at once, the same.
        let all = marks.replies();
        assert_eq!(all.len(), 1);
        assert_eq!(all[&agent()], marks.replies_to(&agent()));
    }

    #[test]
    fn what_is_said_next_sorts_after_everything_seen() {
        let mut marks = Marks::default();
        marks.apply([said(PHONE, 10, Fact::Mute { node: agent() })]);
        // This device's clock is behind the phone's.
        let next = marks.next_at(&at(5));
        assert!(next.timestamp() > at(10).timestamp());
        assert_eq!(marks.next_at(&at(20)), at(20));
    }

    /// A bookmark is what was said last about it from any device: a
    /// removal said after it takes it away whatever order they arrive in,
    /// and saying it again, or taking the removal back, brings it back.
    #[test]
    fn a_bookmark_is_the_last_thing_said_about_it() {
        let page = Address::new("bookmark", "slack");
        let kept = |device, minute, title: &str| {
            said(
                device,
                minute,
                Fact::Bookmarked {
                    node: page.clone(),
                    title: title.into(),
                    url: "https://example.slack.com/".into(),
                },
            )
        };
        let removed = said(PHONE, 2, Fact::Unbookmarked { node: page.clone() });
        let mut marks = Marks::default();
        marks.apply([removed.clone(), kept(LAPTOP, 1, "slack")]);
        assert_eq!(marks.bookmarks().count(), 0, "removed after it was kept");
        assert!(marks.nodes().all(|(node, _)| *node != page));

        marks.apply([kept(LAPTOP, 3, "work slack")]);
        let held: Vec<_> = marks.bookmarks().collect();
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].1.title, "work slack");

        let mut undone = Marks::default();
        undone.apply([
            kept(LAPTOP, 1, "slack"),
            removed.clone(),
            said(PHONE, 4, Fact::Retract { of: removed.id() }),
        ]);
        assert_eq!(undone.bookmarks().count(), 1, "a retracted removal");
    }

    /// The nodes said to be muted or snoozed are those whose facts say so,
    /// whatever order the mutes, snoozes, dones and retracts come in.
    #[test]
    fn the_minded_nodes_are_those_whose_facts_mute_or_snooze_them() {
        let mut seed = 3u64;
        let mut next = move |below: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize % below
        };
        let mut marks = Marks::default();
        let mut sent: Vec<Entry> = Vec::new();
        for round in 0..300 {
            let node = Address::new("thread", format!("{}", next(6)));
            let fact = match next(5) {
                0 => Fact::Mute { node },
                1 => Fact::Unmute { node },
                2 => Fact::Snooze {
                    node,
                    until: crate::Until::In(SignedDuration::from_hours(1)),
                },
                3 => Fact::Settled {
                    node,
                    seen: crate::facts::Seen::Topic(1),
                },
                _ => match sent.get(next(sent.len().max(1))) {
                    Some(entry) => Fact::Retract { of: entry.id() },
                    None => Fact::Mute { node },
                },
            };
            let entry = said([LAPTOP, PHONE][next(2)], next(400) as i64, fact);
            sent.push(entry.clone());
            marks.apply([entry]);
            let minded: BTreeSet<&Address> = marks.minded().map(|(node, _)| node).collect();
            let facts_say: BTreeSet<&Address> = (marks.nodes())
                .filter(|(_, held)| held.facts().muted() || held.facts().snooze().is_some())
                .map(|(node, _)| node)
                .collect();
            assert_eq!(minded, facts_say, "round {round}");
        }
        assert!(marks.minded().count() > 0);
    }
}
