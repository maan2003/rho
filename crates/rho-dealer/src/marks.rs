//! What each node comes to: the user's entries ([`crate::facts`]) folded
//! in time order.
//!
//! Attention facts are kept per node for [`crate::facts::Facts`] to read.
//! What a note is about settles on the last one said, and so do a node's
//! name and tags. A note is its newest revision, and so is a bookmark. A
//! retracted entry counts for nothing, whenever the retract arrives. The
//! label and deadline facts older builds wrote are about no node
//! ([`Fact::node`]), so nothing here reads them.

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
    /// When the note's newest revision was said.
    pub written: Option<Timestamp>,
    /// When its first revision was said, the same on every revision: the
    /// order notes were begun in, to the instant.
    pub created: Option<Timestamp>,
    /// A note the user deleted.
    pub deleted: bool,
    /// What a note is about.
    pub about: Option<Address>,
    /// The entry a `🔒` local thread was forked from.
    pub forked: Option<Address>,
    /// What the user called the node, when they did.
    pub name: Option<String>,
    /// The tags the user put on the node.
    pub tags: Vec<String>,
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
    written: None,
    created: None,
    deleted: false,
    about: None,
    forked: None,
    name: None,
    tags: Vec::new(),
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
    /// The notes among them by what each is about, for a node's notes to
    /// be read without walking every note.
    notes_about: HashMap<Address, BTreeSet<Address>>,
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
            notes_about: HashMap::new(),
            minded: BTreeSet::new(),
            newest: None,
            identity: MADE.fetch_add(1, Ordering::Relaxed),
            moves: Vec::new(),
        }
    }
}

/// The most a device's clock may run ahead for this one's entries to
/// follow it ([`Marks::next_at`]): a clock this far off is wrong, and an
/// entry it stamped sorts ahead of what is said here until the time comes.
const CLOCK_LEAD: SignedDuration = SignedDuration::from_mins(5);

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
                notes_about: self.notes_about.clone(),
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
    /// already here, so it sorts after everything this device has seen;
    /// but never past [`CLOCK_LEAD`] ahead of `now`. A device whose clock
    /// runs fast would otherwise carry every later entry with it, and a
    /// snooze or skip said for an hour, which counts from when it is
    /// said, would hold the hour and the lead.
    pub fn next_at(&self, now: &Zoned) -> Zoned {
        match self.newest {
            Some(newest) if newest >= now.timestamp() && newest <= now.timestamp() + CLOCK_LEAD => {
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
                    marks.written = Some(entry.at.timestamp());
                    marks.created = Some(*created);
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
                Fact::Named { name, .. } => marks.name = name.clone(),
                Fact::Tagged { tags, .. } => marks.tags = tags.clone(),
                Fact::Forked { from, .. } => marks.forked = Some(from.clone()),
                Fact::Deadline { .. }
                | Fact::Label { .. }
                | Fact::Unlabel { .. }
                | Fact::Repository { .. }
                | Fact::Host { .. }
                | Fact::Labeled { .. }
                | Fact::Retract { .. } => {}
            }
        }
        if let Some(about) = self.nodes.get(node).and_then(|was| was.about.as_ref())
            && let Some(notes) = self.notes_about.get_mut(about)
        {
            notes.remove(node);
            if notes.is_empty() {
                self.notes_about.remove(about);
            }
        }
        if is_note(node, &marks) {
            self.notes.insert(node.clone());
            if let Some(about) = &marks.about {
                (self.notes_about.entry(about.clone()).or_default()).insert(node.clone());
            }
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

    /// The notes about `node`, that have text and are not deleted: the
    /// entries of a `🔒` local thread, or the private replies older builds
    /// kept under a message. In no order.
    pub fn notes_about(&self, node: &Address) -> impl Iterator<Item = (&Address, &NodeMarks)> {
        (self.notes_about.get(node).into_iter().flatten()).map(|note| (note, &self.nodes[note]))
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

    /// The label and deadline facts older builds wrote still decode, and
    /// come to nothing: no node, no move. A deadline left in a log can
    /// never deal a card that no verdict settles.
    #[test]
    fn old_label_and_deadline_facts_come_to_nothing() {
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
        ];
        let read: Vec<Entry> = entries
            .iter()
            .map(|entry| Entry::decode(&entry.encode()).expect("an old label fact decodes"))
            .collect();
        assert!(marks.apply(read).is_empty());
        assert_eq!(marks.nodes().count(), 0);
        assert!(!marks.is_empty(), "the entries are still held");
    }

    /// A node's name and tags are the last said of each, from any device,
    /// apart from each other: a retract of the last brings back the one
    /// before, and `None` takes the name back.
    #[test]
    fn a_name_and_tags_are_the_last_said_of_each() {
        let node = Address::note(uuid::Uuid::new_v4());
        let named = |device, minute, name: Option<&str>| {
            said(
                device,
                minute,
                Fact::Named {
                    node: node.clone(),
                    name: name.map(str::to_owned),
                },
            )
        };
        let tagged = |device, minute, tags: &[&str]| {
            said(
                device,
                minute,
                Fact::Tagged {
                    node: node.clone(),
                    tags: tags.iter().map(|tag| tag.to_string()).collect(),
                },
            )
        };
        let renamed = named(PHONE, 3, Some("groceries"));
        let mut marks = Marks::default();
        marks.apply([
            renamed.clone(),
            tagged(LAPTOP, 4, &["home"]),
            named(LAPTOP, 1, Some("shopping")),
            tagged(PHONE, 2, &["home", "errands"]),
        ]);
        let held = marks.get(&node);
        assert_eq!(held.name.as_deref(), Some("groceries"));
        assert_eq!(held.tags, ["home"]);
        marks.apply([said(LAPTOP, 5, Fact::Retract { of: renamed.id() })]);
        assert_eq!(marks.get(&node).name.as_deref(), Some("shopping"));
        marks.apply([named(LAPTOP, 6, None), tagged(PHONE, 7, &[])]);
        assert_eq!(marks.get(&node), &NodeMarks::default());
        // What an older build called an agent still decodes, as its name.
        let fixer = said(
            LAPTOP,
            8,
            Fact::Named {
                node: agent(),
                name: Some("fixer".into()),
            },
        );
        marks.apply([Entry::decode(&fixer.encode()).unwrap()]);
        assert_eq!(marks.get(&agent()).name.as_deref(), Some("fixer"));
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
        assert_eq!(note.created, Some(at(0).timestamp()));
        assert_eq!(note.written, Some(at(2).timestamp()));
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

    /// The notes about a node are those whose last `About` names it, with
    /// text and not deleted, whatever order the revisions, deletions,
    /// moves to another node and retracts come in: the index says what a
    /// walk of every note does.
    #[test]
    fn the_notes_about_a_node_are_what_a_walk_of_the_notes_finds() {
        let mut seed = 7u64;
        let mut next = move |below: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize % below
        };
        let notes: Vec<uuid::Uuid> = (0..5).map(|_| uuid::Uuid::new_v4()).collect();
        let abouts = [
            agent(),
            Address::new("thread", "x"),
            Address::note(notes[0]),
        ];
        let mut marks = Marks::default();
        let mut sent: Vec<Entry> = Vec::new();
        let mut found = 0;
        for round in 0..400 {
            let note = notes[next(notes.len())];
            let fact = match next(5) {
                0 => Fact::About {
                    node: Address::note(note),
                    about: [None, Some(abouts[next(3)].clone())][next(2)].clone(),
                },
                1 => Fact::Wrote {
                    note,
                    text: ["", "words"][next(2)].into(),
                    created: at(0).timestamp(),
                },
                2 => Fact::Deleted { note },
                3 => match sent.get(next(sent.len().max(1))) {
                    Some(entry) => Fact::Retract { of: entry.id() },
                    None => Fact::Deleted { note },
                },
                _ => Fact::Mute {
                    node: Address::note(note),
                },
            };
            // Mostly in the order said, some from a device that lagged.
            let minute = round - next(30) as i64;
            let entry = said([LAPTOP, PHONE][next(2)], minute, fact);
            sent.push(entry.clone());
            marks.apply([entry]);
            for about in &abouts {
                let indexed: BTreeSet<&Address> =
                    marks.notes_about(about).map(|(note, _)| note).collect();
                let walked: BTreeSet<&Address> = (marks.notes())
                    .filter(|(_, held)| held.about.as_ref() == Some(about))
                    .map(|(note, _)| note)
                    .collect();
                assert_eq!(indexed, walked, "round {round}, about {about}");
                found += indexed.len();
            }
        }
        assert!(found > 100, "the notes were about something often: {found}");
        let copy = marks.snapshot();
        for about in &abouts {
            assert!(copy.marks().notes_about(about).eq(marks.notes_about(about)));
        }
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

    /// A clock far ahead is not followed: what this device says next is
    /// said now, so a snooze for an hour said here holds an hour, not the
    /// hour and the day the phone's clock is ahead.
    #[test]
    fn a_clock_far_ahead_is_not_followed() {
        let mut marks = Marks::default();
        marks.apply([said(PHONE, 4, Fact::Mute { node: agent() })]);
        assert!(marks.next_at(&at(0)).timestamp() > at(4).timestamp());
        marks.apply([said(PHONE, 24 * 60, Fact::Mute { node: agent() })]);
        assert_eq!(marks.next_at(&at(0)), at(0));
        assert_eq!(
            marks.next_at(&at(24 * 60 - 4)).timestamp(),
            at(24 * 60).timestamp() + SignedDuration::from_nanos(1)
        );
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
