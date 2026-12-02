//! What the user said, as the ledger holds it.
//!
//! An [`Entry`] is one thing the user said: which device said it, when
//! and where, and the [`Fact`]. Entries are never edited or removed; an
//! undo is a [`Fact::Retract`] of its own. Every device holds every
//! device's entries, and what they come to is read off them in time
//! order, so merging two devices is only putting their entries together.
//!
//! A fact is kept as the user said it: a snooze "until tomorrow" is
//! `Until::Day`, read against the zone it was said in. How far the user
//! had seen when they were done is in the source's own terms ([`Seen`]),
//! never a time, so it means the same on every device.

use std::cmp::Ordering;

use jiff::{Timestamp, Zoned};
use senax_encoder::{Decode, Encode};

use crate::address::Address;
use crate::until::Until;

/// A device that writes entries. The ledger names it; here it only tells
/// entries said in the same instant apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Encode, Decode)]
pub struct Device(pub [u8; 16]);

/// An entry, by who said it and when: what a retract names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Encode, Decode)]
pub struct EntryId {
    pub at: Timestamp,
    pub device: Device,
}

/// One thing the user said.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Entry {
    pub device: Device,
    /// When and where it was said. A device never writes an instant at or
    /// before one it has already seen, so what it says after reading
    /// another device's entry sorts after it.
    pub at: Zoned,
    pub fact: Fact,
}

impl Entry {
    pub fn id(&self) -> EntryId {
        EntryId {
            at: self.at.timestamp(),
            device: self.device,
        }
    }

    /// The payload the ledger carries.
    pub fn encode(&self) -> Vec<u8> {
        senax_encoder::encode(self)
            .expect("encode an entry")
            .to_vec()
    }

    /// An entry read back; `None` for one this build cannot read, which a
    /// newer build may have written.
    pub fn decode(mut bytes: &[u8]) -> Option<Self> {
        senax_encoder::decode(&mut bytes).ok()
    }
}

impl PartialOrd for Entry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Entry {
    fn cmp(&self, other: &Self) -> Ordering {
        self.id().cmp(&other.id())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub enum Fact {
    /// Out of the way until then.
    Snooze {
        node: Address,
        until: Until,
    },
    /// Was a todo: on the user's plate until settled. No build writes it
    /// any more, as todos went with the rooms (docs/rho2.md); it stays so
    /// old entries decode. One still in a log reads as [`Fact::Read`]: it
    /// counts as seen and takes nothing back.
    Todo {
        node: Address,
        start: Option<Until>,
        seen: Seen,
    },
    /// Was due by `by`, pressing from `lead_days` before. No build writes
    /// it any more, as notes and threads are never dealt by date; it stays
    /// so old entries decode, and reads as nothing.
    Deadline {
        node: Address,
        by: Until,
        lead_days: u32,
    },
    /// Done, having seen this far: takes back the node's snooze.
    Settled {
        node: Address,
        seen: Seen,
    },
    /// Nothing from the node reaches the user, until unmuted.
    Mute {
        node: Address,
    },
    Unmute {
        node: Address,
    },

    /// Made, renamed or moved a label. Labels went with the rooms
    /// (docs/rho2.md): no build writes this or the other label facts
    /// (`Unlabel`, `Repository`, `Host`, `Labeled`) any more, and nothing
    /// reads them. They stay so old entries decode.
    Label {
        label: uuid::Uuid,
        name: String,
        parent: Option<uuid::Uuid>,
    },
    /// Deleted a label. Written by no build, read by none.
    Unlabel {
        label: uuid::Uuid,
    },
    /// Where work under a label happened. Written by no build, read by
    /// none.
    Repository {
        label: uuid::Uuid,
        url: Option<String>,
    },
    /// Put a label on a node or took it off. Written by no build, read by
    /// none.
    Labeled {
        node: Address,
        label: uuid::Uuid,
        present: bool,
    },
    /// What the user called a node; `None` takes the name back. A host's
    /// thread is named on its host; what reads this is a `🔒` local
    /// thread's name (`rho-local`), which no host may hold. Older builds
    /// said it of agents, where nothing reads it.
    Named {
        node: Address,
        name: Option<String>,
    },
    /// What a node is about.
    About {
        node: Address,
        about: Option<Address>,
    },

    /// Takes back an entry: undo.
    Retract {
        of: EntryId,
    },
    /// Was put away on a pile the user named. No build writes it any
    /// more, as piles went with the rooms (docs/rho2.md); it stays so old
    /// entries decode. One still in a log reads as [`Fact::Settled`] said
    /// at the same instant: the user put the node away, so it takes back
    /// the snooze before it. It carries no [`Seen`], so it
    /// moves nobody's cursor. Later than `Retract`, as entries decode by
    /// variant order.
    Piled {
        node: Address,
        pile: String,
    },
    /// Which agent host work under a label ran on. Written by no build,
    /// read by none. Later still than `Piled`, for the same reason.
    Host {
        label: uuid::Uuid,
        host: Option<String>,
    },
    /// Seen this far, taking nothing back. Older builds wrote it for
    /// "marked read"; done is how the user says they read a topic now.
    /// Steering an agent writes it: the user has seen the stop the agent
    /// is in, and what else waits in its thread still waits. Later still
    /// than `Host`.
    Read {
        node: Address,
        seen: Seen,
    },
    /// The user's own text as a message, written or revised: the newest
    /// revision is the message. `created` is when it was first written,
    /// the same on every revision. Later still than `Read`.
    Wrote {
        note: uuid::Uuid,
        text: String,
        created: Timestamp,
    },
    /// The message removed. A revision said after it brings it back, and
    /// a retract of this entry too.
    Deleted {
        note: uuid::Uuid,
    },
    /// A page the user keeps by name: `node` is the system's own address
    /// for it, which the browser mints. The newest one said is the
    /// bookmark. Later still than `Deleted`.
    Bookmarked {
        node: Address,
        title: String,
        url: String,
    },
    /// The bookmark removed. A `Bookmarked` said after it brings it back,
    /// and a retract of this entry too.
    Unbookmarked {
        node: Address,
    },
    /// Passed over, having seen this far: a done that lasts a while. The
    /// node is out of the deal while what it would show is still `seen`,
    /// for as long as [`Facts::skip`] says, and back after; anything newer
    /// in it brings it back at once. It reads nothing: done still says how
    /// far the user read. Later still than `Unbookmarked`: entries decode
    /// by variant order, so a new fact is only ever added last.
    Skip {
        node: Address,
        seen: Seen,
        dwell: Dwell,
    },
    /// Snoozed while nothing in it waited: a snooze that deals the node
    /// when it ends ([`Facts::reminder`]), as `space s` on a quiet thread
    /// schedules it. It holds the node out as a snooze does. Later still
    /// than `Skip`.
    Remind {
        node: Address,
        until: Until,
    },
    /// The tags the user put on a node, all of them: the newest said is
    /// the set. A `🔒` local thread's tags (`rho-local`) are said here,
    /// sealed, as no host may hold them. Later still than `Remind`.
    Tagged {
        node: Address,
        tags: Vec<String>,
    },
    /// The `🔒` local thread `node` was forked from the entry `from`
    /// (`rho-local`): what its title row quietly says it is about. Not
    /// [`Fact::About`], which makes a note about another an entry of its
    /// thread. Later still than `Tagged`.
    Forked {
        node: Address,
        from: Address,
    },
}

/// How long the user had the card in view before they skipped it
/// ([`crate::curve::READ_DWELL`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum Dwell {
    /// A glance: they skipped it at once.
    Glanced,
    /// Long enough to read it.
    Read,
}

impl Dwell {
    /// The dwell a card in view for `shown` comes to.
    pub fn of(shown: std::time::Duration) -> Self {
        match shown < crate::curve::READ_DWELL {
            true => Self::Glanced,
            false => Self::Read,
        }
    }
}

impl Fact {
    /// The node the fact is about; `None` for a retract, and for the facts
    /// no build reads any more: the label facts and deadlines.
    pub fn node(&self) -> Option<Address> {
        match self {
            Self::Snooze { node, .. }
            | Self::Piled { node, .. }
            | Self::Todo { node, .. }
            | Self::Settled { node, .. }
            | Self::Mute { node }
            | Self::Unmute { node }
            | Self::About { node, .. }
            | Self::Read { node, .. }
            | Self::Bookmarked { node, .. }
            | Self::Unbookmarked { node }
            | Self::Named { node, .. }
            | Self::Tagged { node, .. }
            | Self::Forked { node, .. }
            | Self::Skip { node, .. }
            | Self::Remind { node, .. } => Some(node.clone()),
            Self::Wrote { note, .. } | Self::Deleted { note } => Some(Address::note(*note)),
            Self::Deadline { .. }
            | Self::Label { .. }
            | Self::Unlabel { .. }
            | Self::Repository { .. }
            | Self::Host { .. }
            | Self::Labeled { .. }
            | Self::Retract { .. } => None,
        }
    }
}

/// How far the user had seen, in the source's own terms.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub enum Seen {
    /// An agent's story, through this position: what agent cards read
    /// before topics replaced them. Read by none; it stays so old entries
    /// still decode.
    Agent(u64),
    /// A `🔒` local thread, or an old user-assigned date: there is nothing
    /// more to see.
    #[default]
    Whole,
    /// A chat thread read through this position in its host's log: every
    /// message and edit at or before it. What done says on a thread now.
    Topic(u64),
    /// A chat thread, through this message, and through every stop its
    /// agents were in that began by `stopped`, in unix milliseconds on
    /// the host's clock: a stop is no message, so the instant its host
    /// gave it is where it stands.
    Thread { message: u64, stopped: u64 },
    /// One dealt mail and the version read, both positions in its host's
    /// log: what done said on a thread before it settled the whole thread.
    /// Older entries still read.
    Mail { message: u64, version: u64 },
}

/// A snooze in force or past: when it was said and when it ends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snooze {
    pub set: Zoned,
    pub until: Timestamp,
}

/// A skip that holds or held: through what the node showed, and until
/// when.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    pub seen: Seen,
    pub until: Timestamp,
}

/// A node's attention entries, oldest first and none of them retracted,
/// and what they come to.
#[derive(Clone, Copy, Debug, Default)]
pub struct Facts<'a>(pub &'a [Entry]);

impl<'a> Facts<'a> {
    /// The entries since the last one that takes everything back: done, an
    /// old pile, which reads as done, or a mute.
    fn since_cleared(self) -> &'a [Entry] {
        let from = self
            .0
            .iter()
            .rposition(|entry| {
                matches!(
                    entry.fact,
                    Fact::Settled { .. } | Fact::Piled { .. } | Fact::Mute { .. }
                )
            })
            .map_or(0, |at| at + 1);
        &self.0[from..]
    }

    /// How far the user had seen, by every fact that says: done, and an
    /// old todo or read.
    fn seen(self) -> impl Iterator<Item = &'a Seen> {
        self.0.iter().filter_map(|entry| match &entry.fact {
            Fact::Settled { seen, .. } | Fact::Todo { seen, .. } | Fact::Read { seen, .. } => {
                Some(seen)
            }
            _ => None,
        })
    }

    /// How far the thread is read: the furthest done, or old read, said
    /// on it.
    pub fn seen_topic(self) -> Option<u64> {
        self.seen()
            .filter_map(|seen| match seen {
                Seen::Topic(id) | Seen::Thread { message: id, .. } => Some(*id),
                _ => None,
            })
            .max()
    }

    /// When the user last said done on the node, or put it on an old
    /// pile, which reads as done: what a claim with nothing in it to read
    /// through, such as a thread's unsent Draft, is settled by while it
    /// has not changed since.
    pub fn settled_at(self) -> Option<Timestamp> {
        self.0.iter().rev().find_map(|entry| {
            matches!(entry.fact, Fact::Settled { .. } | Fact::Piled { .. })
                .then(|| entry.at.timestamp())
        })
    }

    /// Individual mail and version pairs an older build's verdict took out
    /// of the deal.
    pub fn seen_mail(self) -> impl Iterator<Item = (u64, u64)> + 'a {
        self.seen().filter_map(|seen| match *seen {
            Seen::Mail { message, version } => Some((message, version)),
            _ => None,
        })
    }

    /// Whether a mute holds: the last mute, unless an unmute, or a snooze
    /// or reminder, was said since. A node holds one verdict at a time,
    /// the last said: a mute takes back the snooze before it
    /// ([`Facts::snooze`]), and a snooze the mute before it; taking the
    /// later back brings the earlier back.
    pub fn muted(self) -> bool {
        self.0
            .iter()
            .rev()
            .find_map(|entry| match entry.fact {
                Fact::Mute { .. } => Some(true),
                Fact::Unmute { .. } | Fact::Snooze { .. } | Fact::Remind { .. } => Some(false),
                _ => None,
            })
            .unwrap_or(false)
    }

    /// The last snooze or reminder, unless done or a mute since took it
    /// back. It may be over already: a snooze that ended still says when
    /// the node came back. One that ends as it is said (`unsnooze
    /// thread`) is none, and takes back the one before it.
    pub fn snooze(self) -> Option<Snooze> {
        self.last_snooze().map(|(snooze, _)| snooze)
    }

    /// The last reminder, unless a snooze said since replaced it, or done
    /// or a mute took it back: when it was said, and when the node deals.
    pub fn reminder(self) -> Option<Snooze> {
        self.last_snooze()
            .filter(|(_, remind)| *remind)
            .map(|(snooze, _)| snooze)
    }

    /// The last snooze or reminder since cleared, unless it ended as it
    /// was said, and whether it reminds.
    fn last_snooze(self) -> Option<(Snooze, bool)> {
        self.said_snooze()
            .filter(|(snooze, _)| snooze.until > snooze.set.timestamp())
    }

    /// The last snooze or reminder said since cleared, and whether it
    /// reminds.
    fn said_snooze(self) -> Option<(Snooze, bool)> {
        self.since_cleared().iter().rev().find_map(|entry| {
            let (until, remind) = match &entry.fact {
                Fact::Snooze { until, .. } => (until, false),
                Fact::Remind { until, .. } => (until, true),
                _ => return None,
            };
            let snooze = Snooze {
                set: entry.at.clone(),
                until: until.resolve(&entry.at),
            };
            Some((snooze, remind))
        })
    }

    /// The last skip, unless done or a mute since took it back, and how
    /// long it holds: [`GLANCE_SKIP`] after a glance, and after reading,
    /// each step of [`READ_SKIPS`] for every earlier skip after reading
    /// of the same words, up to the last step. It may be over already,
    /// and holds only while the node still shows `seen`.
    ///
    /// [`GLANCE_SKIP`]: crate::curve::GLANCE_SKIP
    /// [`READ_SKIPS`]: crate::curve::READ_SKIPS
    pub fn skip(self) -> Option<Skipped> {
        use crate::curve::{GLANCE_SKIP, READ_SKIPS};
        let entries = self.since_cleared();
        let (at, entry, seen, dwell) =
            entries
                .iter()
                .enumerate()
                .rev()
                .find_map(|(at, entry)| match &entry.fact {
                    Fact::Skip { seen, dwell, .. } => Some((at, entry, *seen, *dwell)),
                    _ => None,
                })?;
        let hold = match dwell {
            Dwell::Glanced => GLANCE_SKIP,
            Dwell::Read => {
                let before = entries[..at]
                    .iter()
                    .filter(|entry| {
                        matches!(
                            &entry.fact,
                            Fact::Skip { seen: earlier, dwell: Dwell::Read, .. } if *earlier == seen
                        )
                    })
                    .count();
                READ_SKIPS[before.min(READ_SKIPS.len() - 1)]
            }
        };
        Some(Skipped {
            seen,
            until: entry.at.timestamp() + hold,
        })
    }

    /// How many times the user has snoozed the node, ever.
    pub fn snoozes(self) -> usize {
        self.0
            .iter()
            .filter(|entry| matches!(entry.fact, Fact::Snooze { .. } | Fact::Remind { .. }))
            .count()
    }
}

#[cfg(test)]
mod tests {
    use jiff::tz::TimeZone;

    use super::*;

    fn at(minute: i64) -> Zoned {
        Timestamp::from_second(1_800_000_000 + minute * 60)
            .unwrap()
            .to_zoned(TimeZone::get("Europe/Berlin").unwrap())
    }

    fn entry(minute: i64, fact: Fact) -> Entry {
        Entry {
            device: Device([1; 16]),
            at: at(minute),
            fact,
        }
    }

    fn agent() -> Address {
        Address::new("agent", "00jvj4xuk96p")
    }

    #[test]
    fn an_entry_reads_back_as_it_was_said() {
        let said = entry(
            0,
            Fact::Snooze {
                node: agent(),
                until: Until::Day(jiff::civil::date(2027, 1, 16)),
            },
        );
        let back = Entry::decode(&said.encode()).unwrap();
        assert_eq!(back, said);
        assert_eq!(back.at.time_zone().iana_name(), Some("Europe/Berlin"));
    }

    /// Entries this build's ancestor wrote, before skips were facts, read
    /// back as they were said: adding `Skip` moved no variant.
    #[test]
    fn entries_written_before_skips_still_read() {
        let hex = |text: &str| -> Vec<u8> {
            (0..text.len())
                .step_by(2)
                .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
                .collect()
        };
        let node = Address::new("thread", "clock");
        let written = [
            (
                "b7ff604180bd98689160b801c21001010101010101010101010101010101ffde69df649df06843d58500d2496b0084100e984575726f70652f4265726c696effb71d28f72bb2c1eabaff26a6d6bcec7a7805ff4a4645fcf2912773977468726561643a636c6f636b0000",
                Fact::Unbookmarked { node: node.clone() },
            ),
            (
                "b7ff604180bd98689160b801c21001010101010101010101010101010101ffde69df649df06843d58500d2496b0084100e984575726f70652f4265726c696effb71d28f72bb2c1eabaff04c71e9de358dfe9ff4a4645fcf2912773977468726561643a636c6f636bffda69db9a1b3f4382bbff5b761f3b4f532def012a0000",
                Fact::Settled {
                    node: node.clone(),
                    seen: Seen::Topic(42),
                },
            ),
            (
                "b7ff604180bd98689160b801c21001010101010101010101010101010101ffde69df649df06843d58500d2496b0084100e984575726f70652f4265726c696effb71d28f72bb2c1eabaff480de13cf6725b44ff903a2c8f064051f6b7ffde69df649df06843d18500d2496b00ff604180bd98689160b801c21002020202020202020202020202020202000000",
                Fact::Retract {
                    of: EntryId {
                        at: Timestamp::from_second(1_800_000_000).unwrap(),
                        device: Device([2; 16]),
                    },
                },
            ),
        ];
        for (bytes, fact) in written {
            let entry = Entry::decode(&hex(bytes)).expect("an old entry reads");
            assert_eq!(entry.fact, fact);
            assert_eq!(entry.device, Device([1; 16]));
            assert_eq!(entry.at, at(0));
            assert_eq!(entry.encode(), hex(bytes), "and writes the same bytes");
        }
    }

    #[test]
    fn a_skip_reads_back_as_it_was_said() {
        for dwell in [Dwell::Glanced, Dwell::Read] {
            let said = entry(
                3,
                Fact::Skip {
                    node: Address::new("thread", "clock"),
                    seen: Seen::Topic(42),
                    dwell,
                },
            );
            assert_eq!(Entry::decode(&said.encode()), Some(said));
        }
    }

    #[test]
    fn a_name_and_tags_read_back_as_they_were_said() {
        let node = Address::new("note", "0123456789abcdef0123456789abcdef");
        for fact in [
            Fact::Named {
                node: node.clone(),
                name: Some("Trip".into()),
            },
            Fact::Tagged {
                node: node.clone(),
                tags: vec!["home".into(), "org/tide".into()],
            },
        ] {
            let said = entry(4, fact);
            assert_eq!(Entry::decode(&said.encode()), Some(said));
        }
    }

    /// A build from before forks reads a fork as an entry it cannot read,
    /// which the ledger skips, and still reads the entries around it.
    #[test]
    fn a_build_before_forks_skips_a_fork_and_reads_the_rest() {
        #[derive(Debug, PartialEq, Encode, Decode)]
        struct Before {
            device: Device,
            at: Zoned,
            fact: BeforeFact,
        }
        #[derive(Debug, PartialEq, Encode, Decode)]
        enum BeforeFact {
            Snooze,
            Todo,
            Deadline,
            Settled,
            Mute,
            Unmute,
            Label,
            Unlabel,
            Repository,
            Labeled,
            Named,
            About,
            Retract,
            Piled,
            Host,
            Read,
            Wrote,
            Deleted,
            Bookmarked,
            Unbookmarked,
            Skip,
            Remind,
            Tagged { node: Address, tags: Vec<String> },
        }
        let decode = |entry: &Entry| senax_encoder::decode::<Before>(&mut &entry.encode()[..]).ok();
        let node = Address::new("note", "0123456789abcdef0123456789abcdef");
        let tagged = entry(
            1,
            Fact::Tagged {
                node: node.clone(),
                tags: vec!["home".into()],
            },
        );
        assert_eq!(
            decode(&tagged).map(|before| before.fact),
            Some(BeforeFact::Tagged {
                node: node.clone(),
                tags: vec!["home".into()],
            })
        );
        let forked = entry(
            2,
            Fact::Forked {
                node,
                from: Address::new("note", "fedcba9876543210fedcba9876543210"),
            },
        );
        assert_eq!(decode(&forked), None);
        assert_eq!(Entry::decode(&forked.encode()), Some(forked));
    }

    fn skip(minute: i64, seen: u64, dwell: Dwell) -> Entry {
        entry(
            minute,
            Fact::Skip {
                node: agent(),
                seen: Seen::Topic(seen),
                dwell,
            },
        )
    }

    /// A card in view under three seconds was glanced at; from three on,
    /// read.
    #[test]
    fn three_seconds_in_view_is_reading() {
        let ms = std::time::Duration::from_millis;
        assert_eq!(Dwell::of(ms(0)), Dwell::Glanced);
        assert_eq!(Dwell::of(ms(2_999)), Dwell::Glanced);
        assert_eq!(Dwell::of(ms(3_000)), Dwell::Read);
        assert_eq!(Dwell::of(ms(60_000)), Dwell::Read);
    }

    /// Skips after reading the same words climb 20, 40, 60 and 120
    /// minutes and stay at 120; a glance holds five minutes and climbs
    /// nothing; other words, or done between, start again.
    #[test]
    fn a_skip_holds_by_how_often_the_same_words_were_read_and_skipped() {
        let hold = |entries: &[Entry]| {
            let skip = Facts(entries).skip().unwrap();
            skip.until
                .duration_since(entries.last().unwrap().at.timestamp())
                .as_mins()
        };
        let mut entries = Vec::new();
        for (minute, expected) in [(0, 20), (30, 40), (80, 60), (150, 120), (300, 120)] {
            entries.push(skip(minute, 7, Dwell::Read));
            assert_eq!(hold(&entries), expected, "after {} skips", entries.len());
        }
        entries.push(skip(500, 7, Dwell::Glanced));
        assert_eq!(hold(&entries), 5);
        assert_eq!(Facts(&entries).skip().unwrap().seen, Seen::Topic(7));

        let other_words = [skip(0, 7, Dwell::Read), skip(30, 9, Dwell::Read)];
        assert_eq!(hold(&other_words), 20);
        let glance_between = [
            skip(0, 7, Dwell::Read),
            skip(30, 7, Dwell::Glanced),
            skip(40, 7, Dwell::Read),
        ];
        assert_eq!(hold(&glance_between), 40);
        let done_between = [
            skip(0, 7, Dwell::Read),
            entry(
                30,
                Fact::Settled {
                    node: agent(),
                    seen: Seen::Topic(7),
                },
            ),
            skip(40, 7, Dwell::Read),
        ];
        assert_eq!(hold(&done_between), 20);
        assert_eq!(
            Facts(&done_between[..2]).skip(),
            None,
            "done takes the skip back"
        );
        assert_eq!(
            Facts(&other_words).seen_topic(),
            None,
            "a skip reads nothing"
        );
    }

    #[test]
    fn seen_only_grows_whatever_order_it_was_said_in() {
        let settled = |minute, pos| {
            entry(
                minute,
                Fact::Settled {
                    node: agent(),
                    seen: Seen::Topic(pos),
                },
            )
        };
        let entries = [settled(0, 812), settled(1, 800)];
        assert_eq!(Facts(&entries).seen_topic(), Some(812));
    }

    #[test]
    fn exact_mail_verdicts_round_trip_without_moving_the_legacy_cutoff() {
        let said = entry(
            2,
            Fact::Settled {
                node: Address::new("thread", "clock"),
                seen: Seen::Mail {
                    message: 17,
                    version: 38,
                },
            },
        );
        let back = Entry::decode(&said.encode()).unwrap();
        assert_eq!(back, said);
        let entries = [
            entry(
                1,
                Fact::Settled {
                    node: Address::new("thread", "clock"),
                    seen: Seen::Topic(13),
                },
            ),
            back,
        ];
        assert_eq!(Facts(&entries).seen_topic(), Some(13));
        assert_eq!(Facts(&entries).seen_mail().collect::<Vec<_>>(), [(17, 38)]);
    }

    fn snooze(minute: i64) -> Entry {
        entry(
            minute,
            Fact::Snooze {
                node: agent(),
                until: Until::In(jiff::SignedDuration::from_hours(1)),
            },
        )
    }

    /// A reminder holds the node out as a snooze does and deals it when it
    /// ends; a snooze said after it, done or a mute takes it back, and one
    /// that ends as it is said is no snooze at all, and takes back the one
    /// before it.
    #[test]
    fn a_reminder_is_a_snooze_that_deals_when_it_ends() {
        let remind = |minute, hours| {
            entry(
                minute,
                Fact::Remind {
                    node: agent(),
                    until: Until::In(jiff::SignedDuration::from_hours(hours)),
                },
            )
        };
        let said = remind(1, 3);
        assert_eq!(Entry::decode(&said.encode()), Some(said.clone()));
        let reminds = [said.clone()];
        let facts = Facts(&reminds);
        assert_eq!(facts.snooze(), facts.reminder());
        assert_eq!(
            facts.reminder().map(|reminder| reminder.until),
            Some(at(1).timestamp() + jiff::SignedDuration::from_hours(3))
        );
        assert_eq!(Facts(&[said.clone(), snooze(2)]).reminder(), None);
        assert!(Facts(&[snooze(0), said.clone()]).reminder().is_some());
        let done = entry(
            2,
            Fact::Settled {
                node: agent(),
                seen: Seen::Whole,
            },
        );
        assert_eq!(Facts(&[said.clone(), done]).reminder(), None);
        assert_eq!(
            Facts(&[said, entry(2, Fact::Mute { node: agent() })]).reminder(),
            None
        );
        let cleared = [remind(1, 0)];
        assert_eq!(Facts(&cleared).reminder(), None);
        assert_eq!(Facts(&cleared).snooze(), None);
        let unsnoozed = [remind(1, 3), remind(2, 0)];
        assert_eq!(Facts(&unsnoozed).reminder(), None);
        assert_eq!(Facts(&unsnoozed).snooze(), None, "the reminder is cleared");
    }

    #[test]
    fn settled_takes_back_the_snooze_before_it() {
        let entries = [
            snooze(1),
            entry(
                2,
                Fact::Settled {
                    node: agent(),
                    seen: Seen::Topic(4),
                },
            ),
        ];
        let facts = Facts(&entries);
        assert_eq!(facts.snooze(), None);
        assert_eq!(facts.snoozes(), 1, "every snooze is kept");
        assert_eq!(facts.seen_topic(), Some(4));
    }

    /// An old pile is done said when it was piled: what came before it is
    /// taken back, what came after stands, and it says nothing seen.
    #[test]
    fn an_old_pile_reads_as_done_said_then() {
        let piled = entry(
            2,
            Fact::Piled {
                node: agent(),
                pile: "friday".into(),
            },
        );
        let before = [snooze(1), piled.clone()];
        let facts = Facts(&before);
        assert_eq!(facts.snooze(), None);
        assert_eq!(facts.seen_topic(), None, "a pile saw nothing");
        assert!(!facts.muted());

        let after = [piled, snooze(3)];
        assert_eq!(
            Facts(&after).snooze().map(|snooze| snooze.set),
            Some(at(3)),
            "a snooze said after the pile holds"
        );
    }

    /// An old todo is a read: it counts as seen, and takes back neither the
    /// snooze before it, which a todo used to, nor anything else.
    #[test]
    fn an_old_todo_reads_as_read() {
        let entries = [
            snooze(1),
            entry(
                2,
                Fact::Todo {
                    node: agent(),
                    start: None,
                    seen: Seen::Topic(7),
                },
            ),
        ];
        let facts = Facts(&entries);
        assert_eq!(facts.seen_topic(), Some(7));
        assert_eq!(facts.snooze().map(|snooze| snooze.set), Some(at(1)));
    }
}
