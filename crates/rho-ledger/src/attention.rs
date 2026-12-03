//! What the user said, and how it is kept.
//!
//! What the user says lives in the ledger, which syncs it sealed between
//! their devices through the hosts: facts, every one kept, a note's text
//! among them. [`Attention`] holds this device's ledger and the marks the
//! facts fold into; a window reads the marks and says new facts through
//! [`Attention::say`]. A verdict is a fact the user said, and a retract
//! takes it back. Nothing here draws; rho-gui's frame and rho-gui both
//! hold one.
//!
//! What is said is in the marks at once, and the window reads it there;
//! a thread of the ledger's own writes it down ([`Writes`]), so a key that
//! says something never waits on the disk.

use std::collections::BTreeSet;
use std::sync::{Arc, mpsc};

use futures::channel::mpsc::UnboundedReceiver;
use jiff::SignedDuration;
use rho_dealer::facts::{Device, Dwell, Entry, EntryId, Fact, Seen};
use rho_dealer::{Address, Marks, Until};

use crate::stream::{LedgerEvent, LedgerStreams};
use crate::{Channel, Item, Ledger, Pairing, Secret};

/// Something the user says: a fact, or a note's new text or state, as
/// each entry of a `🔒` local thread is a note.
#[derive(Clone, Debug)]
pub enum Write {
    Fact(Fact),
    Note {
        note: uuid::Uuid,
        body: Option<String>,
        deleted: Option<bool>,
    },
}

impl From<Fact> for Write {
    fn from(fact: Fact) -> Self {
        Self::Fact(fact)
    }
}

/// What takes one write back: a retract of its entry. For a note's
/// revision, the revision before it shows again.
#[derive(Clone, Debug)]
pub struct Takeback(pub EntryId);

impl Takeback {
    pub fn write(self) -> Write {
        Write::Fact(Fact::Retract { of: self.0 })
    }
}

/// The verdicts a card can take.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Dealt with: what the user has seen of the card is handled.
    Done,
    /// Nothing from this address reaches the user again.
    Mute,
    /// Let this address ask again.
    Unmute,
    /// Out of the way until then.
    Snooze(Until),
    /// Out of the way until then, and dealt then: a snooze of what did not
    /// wait.
    Remind(Until),
    /// Passed over, after this long in view: out of the way while it says
    /// the same, for a while ([`rho_dealer::facts::Facts::skip`]).
    Skip(Dwell),
}

/// What a window says once the ledger opens what the other devices wrote.
pub const PAIRED: &str = "paired: this device holds what your other devices said and wrote";

pub struct Attention {
    streams: Arc<LedgerStreams>,
    writes: Writes,
    /// This device, as its entries name it.
    device: Device,
    pub marks: Marks,
    /// What the user said on this device that `undo` takes back, the last
    /// last: read from the ledger as it opens ([`said_before`]), so `undo`
    /// works after a restart too. Whoever says a verdict pushes it here,
    /// so one `undo` takes back the last of them, whichever screen said it.
    pub said: Vec<Said>,
}

/// One thing `undo` takes back: what was said, in the words that said it,
/// and the retracts that take back the entries it wrote.
#[derive(Clone, Debug)]
pub struct Said {
    /// The verdict as the echo line names it: `done`, `snooze thread`.
    pub verb: String,
    /// The place it was said in, which `undo` brings back into view.
    pub address: Address,
    /// The `🔒` entry it deleted, which the echo names by its own words
    /// rather than by the place.
    pub entry: Option<Address>,
    pub taken: Vec<Takeback>,
}

/// What the echo line calls deleting a `🔒` entry.
pub const DELETE_ENTRY: &str = "delete entry";

impl Said {
    /// What `Attention::say` wrote for `verb` on `address`.
    pub fn facts(verb: impl Into<String>, address: Address, taken: Vec<Takeback>) -> Self {
        Self {
            verb: verb.into(),
            address,
            entry: None,
            taken,
        }
    }

    /// The deletion of `entry`, an entry of the `🔒` thread `thread`.
    pub fn deleted(thread: Address, entry: Address, taken: Vec<Takeback>) -> Self {
        Self {
            verb: DELETE_ENTRY.to_owned(),
            address: thread,
            entry: Some(entry),
            taken,
        }
    }
}

impl Attention {
    /// The ledger in `db`, read out.
    pub fn open(db: rho_db::RhoDb) -> (Self, UnboundedReceiver<LedgerEvent>) {
        let ledger = futures::executor::block_on(Ledger::open(db));
        let device = Device(ledger.device().0);
        let mut marks = Marks::default();
        let entries = read_entries(&ledger.items(Channel::Facts));
        marks.apply(entries.iter().cloned());
        let said = said_before(device, &entries, &marks);
        let (streams, events) = LedgerStreams::new(ledger);
        let attention = Self {
            writes: Writes::start(streams.clone()),
            streams,
            device,
            marks,
            said,
        };
        (attention, events)
    }

    /// The ledger's stream, for a host to carry.
    pub fn stream(&self) -> Arc<dyn rho_agent_hosts::HostStream> {
        self.streams.stream()
    }

    pub fn streams(&self) -> &Arc<LedgerStreams> {
        &self.streams
    }

    /// Re-reads all persisted ledger facts into fresh marks (used when a
    /// temporary host-id alias is registered after startup).
    pub fn reload_marks(&mut self) {
        let mut marks = Marks::default();
        let entries = read_entries(&self.streams.ledger().items(Channel::Facts));
        marks.apply(entries.iter().cloned());
        self.said = said_before(self.device, &entries, &marks);
        self.marks = marks;
    }

    /// What [`Attention::say`] writes down, for the window to wait on as
    /// it closes.
    pub fn writes(&self) -> Writes {
        self.writes.clone()
    }

    pub fn pairing(&self) -> Pairing {
        self.streams.ledger().pairing()
    }

    pub fn secret(&self) -> Option<Secret> {
        self.streams.ledger().secret()
    }

    /// Takes the phrase the user typed, and everything the other devices
    /// wrote that it opens. Before any host answers it is held unverified.
    pub fn pair(&self, secret: Secret) -> anyhow::Result<Pairing> {
        futures::executor::block_on(self.streams.set_secret(secret))
    }

    /// Pairs again, with the phrase the user's other devices hold, a device
    /// that has read nothing of theirs ([`Ledger::pair_again`]).
    pub fn pair_again(&self, secret: Secret) -> anyhow::Result<()> {
        futures::executor::block_on(self.streams.pair_again(secret))
    }

    /// Whether this device reads what the user's other devices wrote.
    pub fn reads_others(&self) -> bool {
        self.streams.ledger().reads_others()
    }

    /// A phrase for a user who has none yet, or `None` while no host's
    /// ledger has answered: it is made when the first one does.
    pub fn make_secret(&self) -> anyhow::Result<Option<Secret>> {
        futures::executor::block_on(self.streams.make_secret())
    }

    /// Whether the phrase was made for the user when the first host
    /// answered, and they have not seen its words yet.
    pub fn phrase_unseen(&self) -> bool {
        self.streams.ledger().phrase_unseen()
    }

    /// The user has seen the phrase's words.
    pub fn phrase_shown(&self) {
        futures::executor::block_on(self.streams.ledger().phrase_shown());
    }

    /// Whether a host's ledger holds what the user's other devices wrote
    /// with a phrase.
    pub fn others_hold(&self) -> bool {
        self.streams.others_hold()
    }

    /// The user keeps this device to itself, and is not asked again.
    pub fn decline(&self) {
        futures::executor::block_on(self.streams.ledger().decline());
    }

    /// Says `writes` on this device, and returns what takes each back and
    /// which addresses moved.
    pub fn say(&mut self, writes: Vec<Write>) -> (Vec<Takeback>, BTreeSet<Address>) {
        let now = jiff::Zoned::now();
        let mut takeback = Vec::new();
        let mut touched = BTreeSet::new();
        let mut entries = Vec::new();
        for write in writes {
            let facts = match write {
                Write::Fact(fact) => vec![fact],
                Write::Note {
                    note,
                    body,
                    deleted,
                } => {
                    let held = self.marks.get(&Address::note(note));
                    // A new note is begun at the instant its first revision
                    // is said, which sorts after everything this device has
                    // seen, so the notes it begins keep the order it began
                    // them in.
                    let created = held
                        .created
                        .unwrap_or_else(|| self.marks.next_at(&now).timestamp());
                    // A note brought back is its text said again.
                    let restored = deleted == Some(false) && held.deleted && body.is_none();
                    let text =
                        body.or_else(|| restored.then(|| held.body.clone().unwrap_or_default()));
                    let mut facts = Vec::new();
                    if let Some(text) = text {
                        facts.push(Fact::Wrote {
                            note,
                            text,
                            created,
                        });
                    }
                    if deleted == Some(true) {
                        facts.push(Fact::Deleted { note });
                    }
                    facts
                }
            };
            for fact in facts {
                let entry = Entry {
                    device: self.device,
                    at: self.marks.next_at(&now),
                    fact,
                };
                takeback.push(Takeback(entry.id()));
                touched.extend(self.marks.apply([entry.clone()]));
                entries.push(entry.encode());
            }
        }
        if !entries.is_empty() {
            self.writes.append(entries);
        }
        takeback.reverse();
        (takeback, touched)
    }

    /// What a ledger event changes in the marks, and what it says.
    pub fn ledger_event(&mut self, event: LedgerEvent) -> (BTreeSet<Address>, Vec<String>) {
        match event {
            LedgerEvent::Appended(mut items) => {
                items.retain(|item| matches!(item.channel, Channel::Facts));
                (self.marks.apply(read_entries(&items)), Vec::new())
            }
            LedgerEvent::Unreadable { device } => (
                BTreeSet::new(),
                vec![format!(
                    "ledger: device {} writes with another key; what it says is not read",
                    device.map_or_else(
                        || "unknown".to_owned(),
                        |device| device.0.iter().map(|byte| format!("{byte:02x}")).collect()
                    )
                )],
            ),
            // The status line says it for as long as it lasts.
            LedgerEvent::NeedsKey => (BTreeSet::new(), Vec::new()),
            LedgerEvent::Paired => (BTreeSet::new(), vec![PAIRED.to_owned()]),
            // The window asks for the phrase again.
            LedgerEvent::PhraseRefused(_) => (BTreeSet::new(), Vec::new()),
            // The status line says these for as long as they last.
            LedgerEvent::PhraseMade | LedgerEvent::NewRefused => (BTreeSet::new(), Vec::new()),
        }
    }

    /// The fact a verdict is, given how far the user has seen.
    pub fn fact(address: &Address, verdict: &Verdict, seen: Seen) -> Fact {
        let node = address.clone();
        match verdict.clone() {
            Verdict::Done => Fact::Settled { node, seen },
            Verdict::Mute => Fact::Mute { node },
            Verdict::Unmute => Fact::Unmute { node },
            Verdict::Snooze(until) => Fact::Snooze { node, until },
            Verdict::Remind(until) => Fact::Remind { node, until },
            Verdict::Skip(dwell) => Fact::Skip { node, seen, dwell },
        }
    }
}

/// The ledger's writer: what the user said, written down in the order it
/// was said, on a thread of its own.
#[derive(Clone)]
pub struct Writes(mpsc::Sender<Message>);

enum Message {
    Facts(Vec<Vec<u8>>),
    Flush(mpsc::SyncSender<()>),
}

impl Writes {
    fn start(streams: Arc<LedgerStreams>) -> Self {
        let (sender, receiver) = mpsc::channel();
        std::thread::Builder::new()
            .name("rho-ledger writes".into())
            .spawn(move || {
                for message in receiver {
                    match message {
                        Message::Facts(entries) => {
                            futures::executor::block_on(streams.append(Channel::Facts, entries))
                        }
                        Message::Flush(done) => {
                            let _ = done.send(());
                        }
                    }
                }
            })
            .expect("start the ledger's writer");
        Self(sender)
    }

    /// Queues `entries` behind everything said before. The writer stops
    /// only by panicking, and what the user says must not be dropped
    /// quietly after it: the window stops too.
    fn append(&self, entries: Vec<Vec<u8>>) {
        self.0
            .send(Message::Facts(entries))
            .expect("the ledger's writer is running");
    }

    /// Waits until everything said before is in the ledger.
    pub fn flush(&self) {
        let (done, landed) = mpsc::sync_channel(0);
        self.0
            .send(Message::Flush(done))
            .expect("the ledger's writer is running");
        landed.recv().expect("the ledger's writer is running");
    }
}

/// The verdicts `device` said before this run, and the `🔒` entries it
/// deleted, that nothing took back since, the last last, each in the words
/// its echo names it by: what `undo` takes back after a restart. A deleted
/// entry is said of its thread, which `undo` opens.
fn said_before(device: Device, entries: &[Entry], marks: &Marks) -> Vec<Said> {
    let taken: BTreeSet<EntryId> = entries
        .iter()
        .filter_map(|entry| match entry.fact {
            Fact::Retract { of } => Some(of),
            _ => None,
        })
        .collect();
    let mut own: Vec<&Entry> = entries
        .iter()
        .filter(|entry| entry.device == device && !taken.contains(&entry.id()))
        .collect();
    own.sort_by_key(|entry| entry.at.timestamp());
    own.into_iter()
        .filter_map(|entry| {
            let (verb, node) = match &entry.fact {
                Fact::Settled { node, .. } => ("done", node),
                Fact::Skip { node, .. } => ("skip", node),
                Fact::Mute { node } => ("mute", node),
                Fact::Unmute { node } => ("unmuted", node),
                Fact::Snooze {
                    node,
                    until: Until::In(SignedDuration::ZERO),
                } => ("unsnoozed", node),
                Fact::Snooze { node, .. } => ("snooze", node),
                Fact::Remind { node, .. } => ("remind", node),
                Fact::Deleted { note } => {
                    let entry_at = Address::note(*note);
                    let thread = (marks.get(&entry_at).about.clone()).unwrap_or(entry_at.clone());
                    let taken = vec![Takeback(entry.id())];
                    return Some(Said::deleted(thread, entry_at, taken));
                }
                _ => return None,
            };
            Some(Said::facts(verb, node.clone(), vec![Takeback(entry.id())]))
        })
        .collect()
}

fn read_entries(items: &[Item]) -> Vec<Entry> {
    items
        .iter()
        .filter_map(|item| Entry::decode(&item.bytes))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// A skip is a fact like any verdict: in the marks at once, written
    /// to the ledger, and taken back by `undo`'s retract.
    #[test]
    fn a_skip_is_said_and_taken_back_like_a_verdict() {
        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::RhoDb::open(dir.path().join("ledger.redb"));
        let (mut attention, _events) = Attention::open(db);
        let node = Address::new("thread", "clock");
        let fact = Attention::fact(&node, &Verdict::Skip(Dwell::Read), Seen::Topic(9));
        let (takeback, touched) = attention.say(vec![Write::Fact(fact)]);
        assert!(touched.contains(&node));
        let skip = attention.marks.get(&node).facts().skip().expect("skipped");
        assert_eq!(skip.seen, Seen::Topic(9));
        attention.say(takeback.into_iter().map(Takeback::write).collect());
        assert_eq!(attention.marks.get(&node).facts().skip(), None);
        attention.writes().flush();
        let written = read_entries(&attention.streams.ledger().items(Channel::Facts));
        assert!(matches!(
            &written[..],
            [skip, retract]
                if matches!(skip.fact, Fact::Skip { dwell: Dwell::Read, .. })
                    && retract.fact == Fact::Retract { of: skip.id() }
        ));
    }

    /// After a restart, `undo` takes back what this device said last
    /// before it: its verdicts, the last last, without what an `undo`
    /// took back already.
    #[test]
    fn undo_reaches_back_past_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::RhoDb::open(dir.path().join("ledger.redb"));
        let (a, b, c) = (
            Address::new("thread", "a"),
            Address::new("thread", "b"),
            Address::new("thread", "c"),
        );
        let ten = Until::In(SignedDuration::from_mins(10));
        let thread = Address::note(uuid::Uuid::new_v4());
        let entry = uuid::Uuid::new_v4();
        {
            let (mut attention, _events) = Attention::open(db.clone());
            let said = |attention: &mut Attention, node: &Address, verdict: Verdict| {
                let fact = Attention::fact(node, &verdict, Seen::Topic(3));
                attention.say(vec![Write::Fact(fact)]).0
            };
            said(&mut attention, &a, Verdict::Done);
            said(&mut attention, &b, Verdict::Snooze(ten.clone()));
            let skip = said(&mut attention, &c, Verdict::Skip(Dwell::Glanced));
            // `undo` took the skip back.
            attention.say(skip.into_iter().map(Takeback::write).collect());
            // An entry of a `🔒` thread, written and then deleted.
            attention.say(vec![
                Write::Fact(Fact::About {
                    node: Address::note(entry),
                    about: Some(thread.clone()),
                }),
                Write::Note {
                    note: entry,
                    body: Some("call the dentist".to_owned()),
                    deleted: None,
                },
            ]);
            attention.say(vec![Write::Note {
                note: entry,
                body: None,
                deleted: Some(true),
            }]);
            attention.writes().flush();
        }
        // The window opens the ledger again, as after a restart.
        let (mut attention, _events) = Attention::open(db);
        let said: Vec<_> = attention
            .said
            .iter()
            .map(|said| (said.verb.as_str(), said.address.clone(), said.entry.clone()))
            .collect();
        assert_eq!(
            said,
            [
                ("done", a.clone(), None),
                ("snooze", b.clone(), None),
                ("delete entry", thread.clone(), Some(Address::note(entry)))
            ]
        );

        attention.said.pop();
        let last = attention.said.pop().unwrap();
        attention.say(last.taken.into_iter().map(Takeback::write).collect());
        assert!(
            attention.marks.get(&b).facts().snooze().is_none(),
            "unsnoozed"
        );
        assert!(attention.marks.get(&a).facts().seen_topic().is_some());
    }

    /// A verdict is in the marks when `say` returns, even while the disk
    /// is held by another write, and in the ledger once that lets go.
    #[test]
    fn saying_waits_for_no_write() {
        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::RhoDb::open(dir.path().join("ledger.redb"));
        let (mut attention, _events) = Attention::open(db.clone());
        let node = Address::new("thread", "a");
        let held = futures::executor::block_on(db.write());
        let (said, returned) = mpsc::channel();
        let saying = std::thread::spawn(move || {
            let fact = Attention::fact(&node, &Verdict::Mute, Seen::Whole);
            attention.say(vec![Write::Fact(fact)]);
            let _ = said.send(());
            attention
        });
        returned
            .recv_timeout(Duration::from_secs(10))
            .expect("say returns while the disk is held");
        let attention = saying.join().unwrap();
        assert!(
            attention
                .marks
                .get(&Address::new("thread", "a"))
                .facts()
                .muted()
        );
        assert!(attention.streams.ledger().items(Channel::Facts).is_empty());
        drop(held);
        attention.writes().flush();
        let written = read_entries(&attention.streams.ledger().items(Channel::Facts));
        assert!(matches!(&written[..], [entry] if matches!(entry.fact, Fact::Mute { .. })));
    }
}
