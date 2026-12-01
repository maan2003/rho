//! The model of local threads, as every window reads it.

use std::collections::BTreeMap;
use std::sync::Arc;

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp, Zoned};
use rho_dealer::Until;
use rho_dealer::facts::{Device, Entry as Said, Fact, Seen};
use rho_ledger::Channel;
use rho_ledger::attention::{Attention, Takeback, Write};

use super::*;

const LAPTOP: Device = Device([1; 16]);

/// The instant `minute` minutes after the test worlds' start, in UTC.
fn minute(minute: i64) -> Zoned {
    Timestamp::from_second(1_800_000_000 + minute * 60)
        .unwrap()
        .to_zoned(TimeZone::UTC)
}

/// The user's marks, said one at a time a minute apart, as the builds
/// before local threads said them about notes.
#[derive(Default)]
struct World {
    marks: Marks,
    minute: i64,
}

impl World {
    fn say(&mut self, fact: Fact) {
        self.minute += 1;
        self.marks.apply([Said {
            device: LAPTOP,
            at: minute(self.minute),
            fact,
        }]);
    }

    /// A note, as `rho-notes` wrote one: its text, created now.
    fn note(&mut self, body: &str) -> LocalThreadId {
        let note = LocalThreadId(uuid::Uuid::new_v4());
        self.write(note.0, body);
        note
    }

    /// An entry added to `thread`, as [`send`] says one.
    fn entry(&mut self, thread: LocalThreadId, body: &str) -> EntryId {
        let entry = EntryId(uuid::Uuid::new_v4());
        self.say(Fact::About {
            node: entry.address(),
            about: Some(thread.address()),
        });
        self.write(entry.0, body);
        entry
    }

    fn write(&mut self, note: uuid::Uuid, body: &str) {
        let created = (self.marks.get(&Address::note(note)).created)
            .unwrap_or_else(|| minute(self.minute + 1).timestamp());
        self.say(Fact::Wrote {
            note,
            text: body.to_owned(),
            created,
        });
    }

    fn delete(&mut self, note: uuid::Uuid) {
        self.say(Fact::Deleted { note });
    }

    fn snooze(&mut self, thread: LocalThreadId, until: Until) {
        self.say(Fact::Snooze {
            node: thread.address(),
            until,
        });
    }

    fn done(&mut self, thread: LocalThreadId) {
        self.say(Fact::Settled {
            node: thread.address(),
            seen: Seen::Whole,
        });
    }

    fn texts(&self, thread: LocalThreadId) -> Vec<String> {
        texts(&self.marks, thread)
    }
}

/// A thread's entries' texts, as it reads them: newest first.
fn texts(marks: &Marks, thread: LocalThreadId) -> Vec<String> {
    self::thread(marks, thread)
        .map(|thread| thread.entries.into_iter().map(|entry| entry.text).collect())
        .unwrap_or_default()
}

fn message(n: u32) -> Address {
    Address::new("thread", format!("00000000000000ff/{n}"))
}

/// The hand at `now`, as the local threads claim it: `title · label`, and
/// `live` for a live card, top first.
fn hand(marks: &Marks, now: &Zoned) -> Vec<String> {
    let claims = LocalThreads::default().claims(marks);
    let saids = rho_dealer::Saids::of(marks);
    let sources = rho_dealer::rank::Sources {
        claims: &claims,
        saids: &saids,
        away: &rho_dealer::Away::default(),
    };
    rho_dealer::rank(&sources, now)
        .cards
        .iter()
        .map(|card| {
            let live = if card.live { " · live" } else { "" };
            format!("{} · {}{live}", card.heading(), card.label())
        })
        .collect()
}

/// One device: its ledger and the marks it reads, said through the same
/// `Attention` the window says through.
struct Phone {
    attention: Attention,
    /// What the ledger tells the window, held open as a window holds it.
    _events: Box<dyn std::any::Any>,
}

impl Phone {
    fn open(dir: &tempfile::TempDir, name: &str) -> Self {
        let db = rho_db::RhoDb::open(dir.path().join(format!("{name}.redb")));
        let (attention, events) = Attention::open(db);
        Self {
            attention,
            _events: Box::new(events),
        }
    }

    fn marks(&self) -> &Marks {
        &self.attention.marks
    }

    fn say(&mut self, writes: Vec<Write>) {
        self.attention.say(writes);
    }

    /// Sends `text` into `thread`, as its Draft does.
    fn send(&mut self, thread: LocalThreadId, editing: Option<EntryId>, text: &str) {
        let writes = send(self.marks(), thread, editing, text.to_owned());
        self.say(writes);
    }

    /// Everything this device said, heard by `other`, as the sealed ledger
    /// carries it between them.
    fn carry_to(&self, other: &mut Phone) {
        self.attention.writes().flush();
        let said = self.attention.streams().ledger().items(Channel::Facts);
        other
            .attention
            .marks
            .apply(said.iter().filter_map(|item| Said::decode(&item.bytes)));
    }
}

#[test]
fn a_local_thread_has_one_address() {
    let id = uuid::Uuid::new_v4();
    let thread = LocalThreadId(id);
    assert_eq!(thread.address(), Address::note(id));
    assert_eq!(
        LocalThreadId::from_address(&Address::note(id)),
        Some(thread)
    );
    assert_eq!(EntryId::from_address(&Address::note(id)), Some(EntryId(id)));
    // The same id written another way is not the thread's address.
    let hyphenated = Address::new(Address::NOTE, id.hyphenated());
    assert_eq!(LocalThreadId::from_address(&hyphenated), None);
    assert_eq!(EntryId::from_address(&hyphenated), None);
    assert_eq!(
        LocalThreadId::from_address(&Address::new(
            Address::NOTE,
            id.simple().to_string().to_uppercase()
        )),
        None
    );
    // A label an older build minted under the same id is no thread.
    assert_eq!(
        LocalThreadId::from_address(&Address::new("label", id.simple())),
        None
    );
    assert_eq!(LocalThreadId::from_address(&message(1)), None);
}

/// The first send of a thread with no entry writes its root note, and
/// nothing about it; each later one mints an entry of its own, about the
/// root. The thread reads newest first and is called by its oldest
/// entry; an entry is in it, and is no thread of its own.
#[test]
fn the_first_send_writes_the_root_and_later_ones_add_entries_about_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut laptop = Phone::open(&dir, "laptop");
    let id = LocalThreadId(uuid::Uuid::new_v4());
    assert_eq!(thread(laptop.marks(), id), None, "unsent, it is no thread");
    assert!(send(laptop.marks(), id, None, String::new()).is_empty());

    let first = send(laptop.marks(), id, None, "Buy milk\nsemi-skimmed".into());
    assert!(
        matches!(
            first.as_slice(),
            [Write::Note { note, body: Some(body), deleted: None }]
                if *note == id.0 && body == "Buy milk\nsemi-skimmed"
        ),
        "{first:?}"
    );
    laptop.say(first);
    let read = thread(laptop.marks(), id).expect("a thread once sent");
    assert_eq!(read.title, "Buy milk");
    assert_eq!(read.about, None);
    assert_eq!(
        read.entries
            .iter()
            .map(|entry| entry.id)
            .collect::<Vec<_>>(),
        [EntryId(id.0)],
        "the root's first entry is the root"
    );

    let second = send(laptop.marks(), id, None, "and eggs".into());
    let entry = match second.as_slice() {
        [
            Write::Fact(Fact::About {
                node,
                about: Some(about),
            }),
            Write::Note {
                note,
                body: Some(body),
                deleted: None,
            },
        ] if *node == Address::note(*note) && *about == id.address() && body == "and eggs" => {
            EntryId(*note)
        }
        other => panic!("not an entry about the root: {other:?}"),
    };
    assert_ne!(entry, EntryId(id.0));
    laptop.say(second);
    laptop.send(id, None, "and bread");
    assert_eq!(
        texts(laptop.marks(), id),
        ["and bread", "and eggs", "Buy milk\nsemi-skimmed"]
    );
    assert_eq!(thread(laptop.marks(), id).unwrap().title, "Buy milk");
    assert_eq!(entry_of(laptop.marks(), entry), Some(id));
    assert_eq!(entry_of(laptop.marks(), EntryId(id.0)), Some(id));
    assert_eq!(thread(laptop.marks(), LocalThreadId(entry.0)), None);
    assert_eq!(
        entry_of(laptop.marks(), EntryId(uuid::Uuid::new_v4())),
        None
    );
}

/// Sending from an entry pulled into the Draft replaces it in place and
/// keeps the others; sent unchanged it says nothing; sent empty it is
/// deleted. With its oldest entry gone a thread is called by the next;
/// with its last gone it is no thread, and a send then begins it again.
#[test]
fn editing_replaces_an_entry_in_place_and_sending_it_empty_deletes_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut laptop = Phone::open(&dir, "laptop");
    let id = LocalThreadId(uuid::Uuid::new_v4());
    let root = EntryId(id.0);
    laptop.send(id, None, "Clinic\nbring the signed copy");
    laptop.send(id, None, "and the referral");
    laptop.send(id, None, "parking is on level 2");
    let [newest, middle] = thread(laptop.marks(), id).unwrap().entries[..2]
        .iter()
        .map(|entry| entry.id)
        .collect::<Vec<_>>()[..]
    else {
        panic!("three entries");
    };

    laptop.send(id, Some(middle), "and the referral letter");
    assert_eq!(
        texts(laptop.marks(), id),
        [
            "parking is on level 2",
            "and the referral letter",
            "Clinic\nbring the signed copy"
        ],
        "edited in place, the others kept"
    );
    assert!(
        send(
            laptop.marks(),
            id,
            Some(middle),
            "and the referral letter".into()
        )
        .is_empty()
    );
    laptop.send(id, Some(root), "Dentist\nbring the signed copy");
    assert_eq!(thread(laptop.marks(), id).unwrap().title, "Dentist");

    let delete = send(laptop.marks(), id, Some(middle), String::new());
    assert!(
        matches!(
            delete.as_slice(),
            [Write::Note { note, body: None, deleted: Some(true) }] if *note == middle.0
        ),
        "{delete:?}"
    );
    laptop.say(delete);
    assert_eq!(
        texts(laptop.marks(), id),
        ["parking is on level 2", "Dentist\nbring the signed copy"]
    );
    assert!(send(laptop.marks(), id, Some(middle), String::new()).is_empty());

    laptop.send(id, Some(root), "");
    let read = thread(laptop.marks(), id).expect("an entry is left");
    assert_eq!(
        read.title, "parking is on level 2",
        "the oldest left names it"
    );
    assert_eq!(entry_of(laptop.marks(), root), None);
    laptop.send(id, Some(newest), "");
    assert_eq!(thread(laptop.marks(), id), None, "an empty thread is gone");
    assert!(threads(laptop.marks()).is_empty());

    laptop.send(id, None, "Begun again");
    assert_eq!(texts(laptop.marks(), id), ["Begun again"]);
}

/// An entry deleted by an empty send comes back whole when its deletion
/// is taken back (`space u`), with the thread it was the last of.
#[test]
fn a_deleted_entry_comes_back_when_its_deletion_is_taken_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut laptop = Phone::open(&dir, "laptop");
    let id = LocalThreadId(uuid::Uuid::new_v4());
    laptop.send(id, None, "Clinic\nbring the signed copy");
    laptop.send(id, None, "and the referral");
    let newest = thread(laptop.marks(), id).unwrap().entries[0].id;
    let delete = send(laptop.marks(), id, Some(newest), String::new());
    let (taken, _) = laptop.attention.say(delete);
    assert_eq!(texts(laptop.marks(), id), ["Clinic\nbring the signed copy"]);
    laptop.say(taken.into_iter().map(Takeback::write).collect());
    assert_eq!(
        texts(laptop.marks(), id),
        ["and the referral", "Clinic\nbring the signed copy"]
    );

    // The only entry: the thread goes, and comes back.
    let root = EntryId(id.0);
    laptop.send(id, Some(newest), "");
    let (taken, _) = laptop
        .attention
        .say(send(laptop.marks(), id, Some(root), String::new()));
    assert_eq!(thread(laptop.marks(), id), None);
    laptop.say(taken.into_iter().map(Takeback::write).collect());
    assert_eq!(texts(laptop.marks(), id), ["Clinic\nbring the signed copy"]);
}

/// A rename names the thread over its first line until it is taken back;
/// a first line of nothing is `untitled`. Tags are the last set said,
/// each once.
#[test]
fn a_thread_is_called_by_its_name_else_its_oldest_first_line() {
    let dir = tempfile::tempdir().unwrap();
    let mut laptop = Phone::open(&dir, "laptop");
    let id = LocalThreadId(uuid::Uuid::new_v4());
    laptop.send(id, None, "\nno first line");
    laptop.send(id, None, "Later words");
    assert_eq!(thread(laptop.marks(), id).unwrap().title, UNTITLED);
    laptop.say(vec![rename(id, "  Groceries ")]);
    assert_eq!(thread(laptop.marks(), id).unwrap().title, "Groceries");
    laptop.say(vec![rename(id, "  ")]);
    assert_eq!(thread(laptop.marks(), id).unwrap().title, UNTITLED);

    let name = |name: &str| LabelName::parse(name).unwrap();
    laptop.say(vec![tag(id, [name("home"), name("errands"), name("home")])]);
    assert_eq!(
        thread(laptop.marks(), id).unwrap().tags,
        [name("errands"), name("home")]
    );
    laptop.say(vec![tag(id, [name("work")])]);
    assert_eq!(thread(laptop.marks(), id).unwrap().tags, [name("work")]);
}

/// Each entry is the newest revision said of it, whichever device said
/// it, and entries two devices added while apart are both kept: once the
/// sealed ledger carries each device's entries to the other, both read
/// the same thread.
#[test]
fn entries_are_last_writer_wins_per_entry_across_devices() {
    let dir = tempfile::tempdir().unwrap();
    let (mut laptop, mut phone) = (Phone::open(&dir, "laptop"), Phone::open(&dir, "phone"));
    let id = LocalThreadId(uuid::Uuid::new_v4());
    let root = EntryId(id.0);
    laptop.send(id, None, "Trip");
    laptop.send(id, None, "passport");
    let passport = thread(laptop.marks(), id).unwrap().entries[0].id;
    laptop.carry_to(&mut phone);
    assert_eq!(texts(phone.marks(), id), ["passport", "Trip"]);

    // Apart, interleaved: the phone edits the root, then the laptop edits
    // it again and the entry; each adds one.
    phone.send(id, Some(root), "Trip, by the phone");
    laptop.send(id, Some(passport), "passport and visa");
    laptop.send(id, Some(root), "Trip, by the laptop");
    phone.send(id, None, "charger, from the phone");
    laptop.send(id, None, "tickets, from the laptop");
    // The phone's word on the root was older than the laptop's, and the
    // phone said nothing of the passport: the laptop's stand.
    phone.send(id, None, "socks, from the phone");
    laptop.carry_to(&mut phone);
    phone.carry_to(&mut laptop);

    let on = |device: &Phone| {
        let mut texts = texts(device.marks(), id);
        texts.sort();
        texts
    };
    assert_eq!(
        on(&laptop),
        [
            "Trip, by the laptop",
            "charger, from the phone",
            "passport and visa",
            "socks, from the phone",
            "tickets, from the laptop",
        ]
    );
    assert_eq!(thread(laptop.marks(), id), thread(phone.marks(), id));

    // Carried again, in the other order, nothing moves.
    phone.carry_to(&mut laptop);
    laptop.carry_to(&mut phone);
    assert_eq!(thread(laptop.marks(), id), thread(phone.marks(), id));
}

/// Entries an older build wrote of its notes, as `rho-notes` said them:
/// a note written, snoozed and done, and a private reply under a message,
/// written and deleted. They read back unchanged.
const OLD_ENTRIES: [&str; 6] = [
    "b7ff604180bd98689160b801c21001010101010101010101010101010101ffde69df649df06843d58500d2496b0084100e984575726f70652f4265726c696effb71d28f72bb2c1eabaff2a86e885ba8b63a4ff4202f98b1a38f294c9efcdab8967452301efcdab8967452301ff9d7904328c5002ccac43616c6c207468652064656e746973740a61736b2061626f757420467269646179ffe863f83ab500198ad18500d2496b000000",
    "b7ff604180bd98689160b801c21001010101010101010101010101010101ffde69df649df06843d5853cd2496b0084100e984575726f70652f4265726c696effb71d28f72bb2c1eabaff2a401943051e2499ff4a4645fcf2912773b06e6f74653a3031323334353637383961626364656630313233343536373839616263646566ffcfb5b315b759bd51bbff2ec423c6f0e163cc01d484201c000000",
    "b7ff604180bd98689160b801c21001010101010101010101010101010101ffde69df649df06843d58578d2496b0084100e984575726f70652f4265726c696effb71d28f72bb2c1eabaff04c71e9de358dfe9ff4a4645fcf2912773b06e6f74653a3031323334353637383961626364656630313233343536373839616263646566ffda69db9a1b3f4382b9ffa6dab165860b241c0000",
    "b7ff604180bd98689160b801c21001010101010101010101010101010101ffde69df649df06843d585b4d2496b0084100e984575726f70652f4265726c696effb71d28f72bb2c1eabaff71d1514c62c092a6ff4a4645fcf2912773b06e6f74653a6665646362613938373635343332313066656463626139383736353433323130ff36671f9964b86b19a47468726561643a303030303030303030303030303066662f370000",
    "b7ff604180bd98689160b801c21001010101010101010101010101010101ffde69df649df06843d585f0d2496b0084100e984575726f70652f4265726c696effb71d28f72bb2c1eabaff2a86e885ba8b63a4ff4202f98b1a38f294c91032547698badcfe1032547698badcfeff9d7904328c5002cc9861736b2053616d206669727374ffe863f83ab500198ad185f0d2496b000000",
    "b7ff604180bd98689160b801c21001010101010101010101010101010101ffde69df649df06843d5852cd3496b0084100e984575726f70652f4265726c696effb71d28f72bb2c1eabaff99aee9a03f6c6619ff4202f98b1a38f294c91032547698badcfe1032547698badcfe0000",
];

fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
        .collect()
}

/// Every note an older build kept is a local thread of one entry, with
/// every fact already said on it its own; a private reply is a thread of
/// its own, about the message; a deleted note alone is no thread, and
/// back once its deletion is taken back.
#[test]
fn old_notes_read_as_local_threads_of_one_entry() {
    let note = LocalThreadId(uuid::Uuid::from_u128(
        0x0123_4567_89ab_cdef_0123_4567_89ab_cdef,
    ));
    let reply = LocalThreadId(uuid::Uuid::from_u128(
        0xfedc_ba98_7654_3210_fedc_ba98_7654_3210,
    ));
    let said: Vec<Said> = OLD_ENTRIES
        .iter()
        .map(|bytes| {
            let entry = Said::decode(&hex(bytes)).expect("an old entry reads");
            assert_eq!(entry.encode(), hex(bytes), "and writes the same bytes");
            entry
        })
        .collect();
    let mut marks = Marks::default();
    marks.apply(said[..2].iter().cloned());
    let read = thread(&marks, note).expect("the note is a thread");
    assert_eq!(read.title, "Call the dentist");
    assert_eq!(
        read.entries,
        [Entry {
            id: EntryId(note.0),
            text: "Call the dentist\nask about Friday".into(),
            written: said[0].at.timestamp(),
        }]
    );
    assert_eq!(read.about, None);
    assert_eq!(LocalThreads::default().claims(&marks).len(), 1, "snoozed");
    marks.apply([said[2].clone()]);
    assert!(LocalThreads::default().claims(&marks).is_empty(), "done");

    marks.apply(said[3..5].iter().cloned());
    let read = thread(&marks, reply).expect("the reply is a thread");
    assert_eq!(read.about, Some(message(7)));
    assert_eq!(read.title, "ask Sam first");
    let deleted = said[5].clone();
    marks.apply([deleted.clone()]);
    assert_eq!(thread(&marks, reply), None);
    marks.apply([Said {
        device: LAPTOP,
        at: minute(100),
        fact: Fact::Retract { of: deleted.id() },
    }]);
    assert_eq!(texts(&marks, reply), ["ask Sam first"]);
}

/// A reply an older build kept under a message is a thread of its own,
/// remembering the message; two under one message are two threads; and
/// entries added to one stay in it.
#[test]
fn an_old_private_reply_is_its_own_thread_about_its_message() {
    let mut world = World::default();
    let first = world.note("about seven");
    let second = world.note("about seven, later");
    for reply in [first, second] {
        world.say(Fact::About {
            node: reply.address(),
            about: Some(message(7)),
        });
    }
    world.entry(first, "and more");
    for (reply, texts) in [
        (first, &["and more", "about seven"][..]),
        (second, &["about seven, later"][..]),
    ] {
        let read = thread(&world.marks, reply).unwrap();
        assert_eq!(read.about, Some(message(7)));
        assert_eq!(world.texts(reply), texts);
    }
    assert_eq!(
        threads(&world.marks),
        [first, second].into_iter().collect(),
        "the entry is no thread"
    );
}

/// A thread forked from an entry, even its thread's first, is a thread of
/// its own about that entry, and no entry of the thread it came from.
#[test]
fn a_fork_is_its_own_thread_about_the_entry_it_came_from() {
    let mut world = World::default();
    let from = world.note("pack for the trip");
    let later = world.entry(from, "and the charger");
    for entry in [EntryId(from.0), later] {
        let fork = LocalThreadId(uuid::Uuid::new_v4());
        world.say(fact(forked(fork, entry)));
        world.write(fork.0, "> pack\n\nthe big bag");
        let read = thread(&world.marks, fork).expect("the fork is a thread");
        assert_eq!(read.about, Some(entry.address()));
        assert_eq!(world.texts(fork), ["> pack\n\nthe big bag"]);
    }
    assert_eq!(world.texts(from), ["and the charger", "pack for the trip"]);
    assert_eq!(thread(&world.marks, from).unwrap().about, None);
    assert_eq!(threads(&world.marks).len(), 3);
}

/// Each entry has the one tangent forked from it, while that fork is a
/// thread: a fork never sent is none, and one whose every entry was
/// deleted is none again. The tangents are by entry, never by thread.
#[test]
fn an_entry_has_the_tangent_forked_from_it_while_it_is_a_thread() {
    let mut world = World::default();
    let from = world.note("pack for the trip");
    let later = world.entry(from, "and the charger");
    let never_sent = LocalThreadId(uuid::Uuid::new_v4());
    world.say(fact(forked(never_sent, EntryId(from.0))));
    assert_eq!(tangents(&world.marks), BTreeMap::new());

    let fork = LocalThreadId(uuid::Uuid::new_v4());
    world.say(fact(forked(fork, later)));
    world.write(fork.0, "the big bag");
    assert_eq!(tangents(&world.marks), BTreeMap::from([(later, fork)]));

    world.delete(fork.0);
    assert_eq!(tangents(&world.marks), BTreeMap::new());
}

/// `fork thread` on an entry with a tangent opens it; on another entry,
/// or with no entry under the point, it opens a fresh thread with the
/// thread's tags, said about the entry only when forked from one.
#[test]
fn a_second_fork_from_an_entry_opens_its_tangent() {
    let mut world = World::default();
    let from = world.note("pack for the trip");
    let later = world.entry(from, "and the charger");
    world.say(fact(tag(from, [LabelName::kept("home").unwrap()])));
    let Fork::New {
        fork: first,
        writes,
    } = fork(&world.marks, from, Some(later))
    else {
        panic!("the entry has no tangent yet");
    };
    let said: Vec<Fact> = writes.into_iter().map(fact).collect();
    assert!(
        matches!(&said[..], [
        Fact::Tagged { node, tags },
        Fact::Forked { node: forked_node, from: about },
    ] if *node == first.address() && tags == &["home"]
        && *forked_node == first.address() && *about == later.address()),
        "{said:?}"
    );
    // Opened but never sent, it is no tangent: forking again opens another.
    for fact in said {
        world.say(fact);
    }
    assert!(
        matches!(fork(&world.marks, from, Some(later)), Fork::New { fork, .. } if fork != first)
    );
    world.write(first.0, "the big bag");
    assert!(
        matches!(fork(&world.marks, from, Some(later)), Fork::Tangent(tangent) if tangent == first)
    );
    // The thread's first entry has a tangent of its own, still to fork.
    assert!(matches!(
        fork(&world.marks, from, Some(EntryId(from.0))),
        Fork::New { .. }
    ));
    let Fork::New { writes, .. } = fork(&world.marks, from, None) else {
        panic!("no entry, no tangent");
    };
    let said: Vec<Fact> = writes.into_iter().map(fact).collect();
    assert!(matches!(&said[..], [Fact::Tagged { .. }]), "{said:?}");
}

/// A snooze on an old note, a local thread now, is no card until it is
/// due; then it is one plain waiting card with the reminder's head start,
/// live for the hour after so it chimes and deals first, and done takes
/// it off the desk for good. A deleted thread's reminder deals nothing.
#[test]
fn a_due_reminder_deals_a_waiting_live_card_until_done() {
    let mut world = World::default();
    world.note("Buy milk");
    let gone = world.note("Gone");
    let dentist = world.note("Call the dentist\nask about Friday");
    world.snooze(dentist, Until::In(SignedDuration::from_hours(2)));
    let set = world.minute;
    world.snooze(gone, Until::In(SignedDuration::from_hours(1)));
    world.delete(gone.0);

    let claims = LocalThreads::default().claims(&world.marks);
    let [claim] = &claims[..] else {
        panic!("one reminder: {claims:?}");
    };
    assert_eq!(claim.kind, CardKind::Waits);
    assert_eq!(claim.title, "🔒 Call the dentist");
    assert_eq!(claim.address, dentist.address());
    assert_eq!(
        claim.curve,
        Curve::Waiting {
            head_start: REMINDER_HEAD_START,
            since: minute(set + 120).timestamp(),
        }
    );

    assert_eq!(hand(&world.marks, &minute(set + 119)), [] as [&str; 0]);
    assert_eq!(
        hand(&world.marks, &minute(set + 120)),
        ["🔒 Call the dentist · waits · now · live"]
    );
    assert_eq!(
        hand(&world.marks, &minute(set + 179)),
        ["🔒 Call the dentist · waits · 59m · live"]
    );
    assert_eq!(
        hand(&world.marks, &minute(set + 180)),
        ["🔒 Call the dentist · waits · 1h"],
        "live for the hour after it came due"
    );

    world.minute = set + 130;
    world.done(dentist);
    for later in [set + 131, set + 60 * 24 * 30] {
        assert_eq!(hand(&world.marks, &minute(later)), [] as [&str; 0]);
    }
}

/// `unsnooze thread` on a reminder not yet due clears it: no card then
/// or later, where a snooze that ends as it is said used to deal the
/// thread at once, live.
#[test]
fn an_unsnoozed_reminder_is_cleared() {
    let mut world = World::default();
    let dentist = world.note("Call the dentist");
    world.snooze(dentist, Until::In(SignedDuration::from_hours(2)));
    let set = world.minute;
    world.minute = set + 10;
    world.snooze(dentist, Until::In(SignedDuration::ZERO));
    assert!(LocalThreads::default().claims(&world.marks).is_empty());
    for later in [set + 11, set + 120, set + 60 * 24] {
        assert_eq!(hand(&world.marks, &minute(later)), [] as [&str; 0]);
    }
}

/// Claims kept as the marks move are the ones read afresh after each
/// mark: threads snoozed, an entry added, renamed, a root deleted with an
/// entry left, every entry deleted, another node marked. A claim whose
/// thread did not move is the same `Arc`.
#[test]
fn kept_claims_are_what_the_marks_say_after_each_mark() {
    let mut world = World::default();
    let (dentist, milk, plain) = (
        world.note("Call the dentist"),
        world.note("Buy milk"),
        world.note("Just a note"),
    );
    let hour = Until::In(SignedDuration::from_hours(1));
    let mut kept = LocalThreads::default();
    let mut was = kept.claims(&world.marks);
    assert!(was.is_empty());
    // The kept claims after `step`, checked against fresh ones; the
    // dentist's title, if it claims.
    let mut check = |world: &World, step: &str| {
        let claims = kept.claims(&world.marks);
        let fresh = LocalThreads::default().claims(&world.marks);
        assert_eq!(claims, fresh, "after {step}");
        for claim in &claims {
            if let Some(before) = was.iter().find(|before| before.address == claim.address)
                && before == claim
            {
                assert!(
                    Arc::ptr_eq(before, claim),
                    "{:?} after {step}",
                    claim.address
                );
            }
        }
        was = claims;
        let dentist = was.iter().find(|claim| claim.address == dentist.address());
        dentist.map(|claim| claim.title.clone())
    };
    world.snooze(dentist, hour);
    assert_eq!(
        check(&world, "a snooze").as_deref(),
        Some("🔒 Call the dentist")
    );
    world.snooze(milk, hour);
    check(&world, "another");
    let added = world.entry(dentist, "at 9");
    assert_eq!(
        check(&world, "an entry").as_deref(),
        Some("🔒 Call the dentist")
    );
    world.say(fact(rename(dentist, "Dentist")));
    assert_eq!(check(&world, "a rename").as_deref(), Some("🔒 Dentist"));
    world.snooze(milk, Until::In(SignedDuration::from_hours(3)));
    check(&world, "snoozed again");
    world.say(Fact::Read {
        node: message(1),
        seen: Seen::Whole,
    });
    check(&world, "a mark on a message");
    world.write(plain.0, "Still just a note");
    check(&world, "a thread with no reminder written");
    world.say(fact(rename(dentist, "")));
    assert_eq!(
        check(&world, "the name taken back").as_deref(),
        Some("🔒 Call the dentist")
    );
    world.delete(dentist.0);
    assert_eq!(
        check(&world, "the root deleted").as_deref(),
        Some("🔒 at 9")
    );
    world.delete(added.0);
    assert_eq!(check(&world, "every entry deleted"), None);
    let left: Vec<&Address> = was.iter().map(|claim| &claim.address).collect();
    assert_eq!(left, [&milk.address()]);
}

/// The fact `write` says.
fn fact(write: Write) -> Fact {
    match write {
        Write::Fact(fact) => fact,
        other => panic!("not a fact: {other:?}"),
    }
}

/// `Places` lists every thread with an entry by its title, its newest
/// entry's words and its last write; an entry is in its thread's row,
/// and a deleted thread is not there. The words do not say the title
/// again, nor show backticks.
#[test]
fn places_find_every_thread_by_its_title_and_newest_words() {
    let mut world = World::default();
    let older = world.note("Older\nand more");
    world.entry(older, "the newest words of it");
    let reply = world.note("a reply");
    world.say(Fact::About {
        node: reply.address(),
        about: Some(message(7)),
    });
    let gone = world.note("gone");
    world.delete(gone.0);
    world.write(reply.0, "a reply, edited last");
    let plan = world.note("Clock test plan\nPer-test `ManualClock` everywhere");
    let PlacedThreads::Every(mut found) = placed(&world.marks, None) else {
        panic!("never listed, so every thread");
    };
    found.sort_by_key(|found| std::cmp::Reverse(found.recency));
    let seen: Vec<(LocalThreadId, &str, &str)> = found
        .iter()
        .map(|found| (found.thread, found.title.as_str(), found.status.as_str()))
        .collect();
    assert_eq!(
        seen,
        [
            (plan, "Clock test plan", "Per-test ManualClock everywhere"),
            (reply, "a reply, edited last", ""),
            (older, "Older", "the newest words of it"),
        ]
    );
    assert_eq!(
        found[0].recency,
        minute(world.minute).timestamp().as_millisecond() as u64
    );
}

/// Once listed, `Places` takes again only the threads that moved: one
/// edited, one renamed, one with an entry added, one deleted, but not one
/// a mark on another node or nothing touched; folded over the last
/// listing, they list what a listing read whole does.
#[test]
fn places_takes_again_only_the_threads_that_moved() {
    let mut world = World::default();
    let [still, edited, renamed, grown, deleted] =
        ["still", "edited", "renamed", "grown", "deleted"].map(|body| world.note(body));
    let every = |marks: &Marks| match placed(marks, None) {
        PlacedThreads::Every(every) => every
            .into_iter()
            .map(|placed| (placed.thread, placed))
            .collect::<BTreeMap<_, _>>(),
        moved => panic!("never listed, so every thread: {moved:?}"),
    };
    let mut listing = every(&world.marks);
    let listed = world.marks.revision();
    world.write(edited.0, "edited again");
    world.say(fact(rename(renamed, "called")));
    world.entry(grown, "grown on");
    world.delete(deleted.0);
    world.say(Fact::Settled {
        node: message(7),
        seen: Seen::Whole,
    });
    let PlacedThreads::Moved {
        placed: moved,
        gone,
    } = placed(&world.marks, Some(listed))
    else {
        panic!("listed, so only what moved");
    };
    let mut taken: Vec<LocalThreadId> = moved.iter().map(|placed| placed.thread).collect();
    taken.sort();
    let mut expected = vec![edited, renamed, grown];
    expected.sort();
    assert_eq!(taken, expected, "not {still:?}");
    assert_eq!(gone, [deleted]);
    for placed in moved {
        listing.insert(placed.thread, placed);
    }
    for thread in gone {
        listing.remove(&thread);
    }
    assert_eq!(listing, every(&world.marks));
    assert_eq!(listing[&grown].status, "grown on");
    assert_eq!(listing[&renamed].title, "called");
}

/// The search index kept as the marks move holds what one made afresh
/// does after each mark: every entry's words, an edit's new words, none
/// of a deleted entry's.
#[test]
fn the_index_holds_every_entrys_words_as_the_marks_move() {
    let mut world = World::default();
    let mut kept = TextIndex::default();
    let mut indexed = None;
    let mut check = |world: &World, step: &str| {
        index(&world.marks, indexed, &mut kept);
        indexed = Some(world.marks.revision());
        let mut fresh = TextIndex::default();
        index(&world.marks, None, &mut fresh);
        assert_eq!(kept, fresh, "after {step}");
        kept.clone()
    };
    check(&world, "nothing");
    let lease = world.note("Renew lease");
    check(&world, "a thread");
    let folder = world.entry(lease, "bring the red folder");
    check(&world, "an entry");
    world.write(folder.0, "bring the blue folder");
    let index = check(&world, "an entry edited");
    assert_eq!(index.body(&folder), Some("bring the blue folder"));
    assert_eq!(index.body(&EntryId(lease.0)), Some("Renew lease"));
    world.say(Fact::Settled {
        node: message(4),
        seen: Seen::Whole,
    });
    check(&world, "a mark on a message");
    world.delete(lease.0);
    let index = check(&world, "the root deleted");
    assert!(!index.contains(&EntryId(lease.0)));
    assert!(index.contains(&folder));
    // Marks it never followed, such as the ledger's replaced whole: read
    // whole again.
    let mut other = World::default();
    other.note("Elsewhere");
    let index = check(&other, "other marks");
    assert!(!index.contains(&folder));
}

/// The phone holds what the laptop said once their sealed logs meet: a
/// reminder set on the laptop is due on the phone, and done on the phone
/// takes it off the laptop's desk. What passes between them holds neither
/// the thread's words nor the reminder in the clear.
#[test]
fn a_reminder_set_on_one_device_is_due_on_the_other() {
    use rho_db::RhoDb;
    use rho_ledger::{Ledger, Secret};

    futures_lite::future::block_on(async {
        let scratch = tempfile::tempdir().unwrap();
        let laptop = Ledger::open(RhoDb::open(scratch.path().join("laptop.redb"))).await;
        let phone = Ledger::open(RhoDb::open(scratch.path().join("phone.redb"))).await;
        let secret = Secret::generate();
        laptop.set_secret(secret).await.unwrap();
        phone.set_secret(secret).await.unwrap();
        // Everything `from` holds that `to` does not, as a host carries it.
        let carry = async |from: &Ledger, to: &Ledger, clear: &[Vec<u8>]| {
            for (log, length) in from.lengths() {
                let held = to.lengths().get(&log).copied().unwrap_or(0);
                let bytes = from.bytes_after(log, held, usize::MAX);
                for plain in clear {
                    assert!(
                        !bytes.windows(plain.len()).any(|window| window == plain),
                        "sealed"
                    );
                }
                to.receive(log, held, bytes).await;
                assert_eq!(to.lengths().get(&log), Some(&length));
            }
        };
        let marks = |ledger: &Ledger| {
            let mut marks = Marks::default();
            marks.apply(
                ledger
                    .items(Channel::Facts)
                    .iter()
                    .filter_map(|item| Said::decode(&item.bytes)),
            );
            marks
        };

        let thread = LocalThreadId(uuid::Uuid::new_v4());
        let said = [
            Said {
                device: Device(laptop.device().0),
                at: minute(0),
                fact: Fact::Wrote {
                    note: thread.0,
                    text: "Call the dentist".into(),
                    created: minute(0).timestamp(),
                },
            },
            Said {
                device: Device(laptop.device().0),
                at: minute(1),
                fact: Fact::Snooze {
                    node: thread.address(),
                    until: Until::In(SignedDuration::from_hours(2)),
                },
            },
        ];
        let encoded: Vec<_> = said.iter().map(Said::encode).collect();
        laptop.append(Channel::Facts, encoded.clone()).await;
        let mut clear = encoded;
        clear.push(b"Call the dentist".to_vec());
        carry(&laptop, &phone, &clear).await;
        assert_eq!(hand(&marks(&phone), &minute(120)), [] as [&str; 0]);
        assert_eq!(
            hand(&marks(&phone), &minute(121)),
            ["🔒 Call the dentist · waits · now · live"]
        );

        let done = Said {
            device: Device(phone.device().0),
            at: minute(125),
            fact: Fact::Settled {
                node: thread.address(),
                seen: Seen::Whole,
            },
        };
        phone.append(Channel::Facts, vec![done.encode()]).await;
        carry(&phone, &laptop, &[done.encode()]).await;
        assert_eq!(hand(&marks(&laptop), &minute(126)), [] as [&str; 0]);
    });
}

#[test]
fn excerpts_stop_at_word_or_character_limits_without_splitting_utf8() {
    let long = "é".repeat(52);
    assert_eq!(excerpt(long.split_whitespace()), long);
    assert_eq!(
        excerpt(format!("{long} after").split_whitespace()),
        format!("{}…", "é".repeat(51))
    );
    assert_eq!(
        excerpt("1 2 3 4 5 6 7 8".split_whitespace()),
        "1 2 3 4 5 6 7…"
    );
}
