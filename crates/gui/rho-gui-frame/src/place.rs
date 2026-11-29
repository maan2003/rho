//! Where the user was on this device (`window.Screen`): the places they
//! visited, most recent first, the one in view at the front, kept across a
//! restart so the window opens where they left it. After a cold return (no
//! input for ten minutes) it opens on the desk, with that place right
//! behind it.
//!
//! The rows are the ones every rho-gui on this device kept, in their
//! format: `Saved` and `SavedPlace` are known on disk by these type names.
//! They are rewritten whole after every move, on a thread of their own, so
//! a move never waits on a commit.

use std::collections::HashMap;
use std::sync::mpsc;

use jiff::{SignedDuration, Timestamp};
use redb::{TableDefinition, TableHandle as _};
use rho_db::{RhoDb, Sen, SenValue};
use rho_dealer::Address;
use senax_encoder::{Decode, Encode};

use crate::DESK;

const RECENT: TableDefinition<(), Sen<Saved>> = TableDefinition::new("gui_frame_recent_v1");
const LAST_INPUT: TableDefinition<(), i64> = TableDefinition::new("gui_frame_last_input_v1");
const RAN: TableDefinition<(), Sen<SavedCommands>> =
    TableDefinition::new("gui_frame_recent_commands_v1");

/// How many commands run last `:` keeps.
pub(crate) const RAN_KEPT: usize = 20;

/// `desk.a cold return opens the desk`: exactly ten minutes is still warm.
const COLD_RETURN: SignedDuration = SignedDuration::from_mins(10);

/// Whether coming back after `away` is a cold return.
pub(crate) fn is_cold(away: SignedDuration) -> bool {
    away > COLD_RETURN
}

/// How the window before this one called the desk.
const OLD_DESK: &str = "frame:desk";

/// The places as written down, newest first: the first is in view.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
struct Saved {
    places: Vec<SavedPlace>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
struct SavedPlace {
    address: String,
    visited_ms: Option<u64>,
}

fn saved(db: &RhoDb) -> Option<Saved> {
    let read = db.read();
    if !read.has_table(RECENT.name()) {
        return None;
    }
    Some(read.open_table(RECENT).get(())?.value().into_owned())
}

fn last_input(db: &RhoDb) -> Option<Timestamp> {
    let read = db.read();
    if !read.has_table(LAST_INPUT.name()) {
        return None;
    }
    Timestamp::from_millisecond(read.open_table(LAST_INPUT).get(())?.value()).ok()
}

/// The commands run last, most recent first, by name; known on disk by
/// this type name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
struct SavedCommands {
    names: Vec<String>,
}

/// The commands the user ran last on this device, most recent first.
pub(crate) fn ran(db: &RhoDb) -> Vec<String> {
    let read = db.read();
    if !read.has_table(RAN.name()) {
        return Vec::new();
    }
    read.open_table(RAN)
        .get(())
        .map(|saved| saved.value().into_owned().names)
        .unwrap_or_default()
}

fn desk() -> Address {
    Address::new(DESK, "")
}

/// The places to open with, most recent first: those the last run left
/// that `opens` still takes, behind the desk after a cold return. The
/// desk is always among them; `first` is in view when nothing was kept.
pub(crate) fn load(
    db: &RhoDb,
    first: Address,
    now: Timestamp,
    opens: impl Fn(&Address) -> bool,
) -> Vec<Address> {
    let saved = saved(db);
    let last_input = last_input(db);
    let Some(saved) = saved else {
        return vec![first];
    };
    let mut places: Vec<Address> = Vec::new();
    for place in saved.places {
        let address = match place.address.as_str() {
            OLD_DESK => desk(),
            other => match Address::parse(other) {
                Some(address) => address,
                None => continue,
            },
        };
        if (address == desk() || opens(&address)) && !places.contains(&address) {
            places.push(address);
        }
    }
    let cold = last_input.is_none_or(|last| is_cold(last.duration_until(now)));
    if cold || places.is_empty() {
        places.retain(|held| *held != desk());
        places.insert(0, desk());
    } else if !places.contains(&desk()) {
        places.push(desk());
    }
    places
}

pub(crate) enum Write {
    Places(Vec<Address>),
    Input(Timestamp),
    Commands(Vec<String>),
}

/// Saves the latest of each kind without a key handler waiting for disk.
pub(crate) struct Writer {
    sender: mpsc::Sender<Write>,
}

impl Writer {
    /// The writer, starting from what `db` holds: a place keeps the time
    /// it was last brought into view.
    pub(crate) fn spawn(db: RhoDb) -> Self {
        let (sender, receiver) = mpsc::channel::<Write>();
        std::thread::Builder::new()
            .name("rho-gui-frame-place".to_owned())
            .spawn(move || {
                let mut visited: HashMap<String, Option<u64>> = saved(&db)
                    .map(|saved| saved.places)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|place| (place.address, place.visited_ms))
                    .collect();
                let mut in_view: Option<String> = None;
                while let Ok(first) = receiver.recv() {
                    let mut places = None;
                    let mut input = None;
                    let mut ran = None;
                    for write in std::iter::once(first).chain(receiver.try_iter()) {
                        match write {
                            Write::Places(value) => places = Some(value),
                            Write::Input(value) => input = Some(value),
                            Write::Commands(names) => ran = Some(SavedCommands { names }),
                        }
                    }
                    let saved = places.map(|places| {
                        let places: Vec<String> = places.iter().map(ToString::to_string).collect();
                        if let Some(front) = places.first()
                            && in_view.as_ref() != Some(front)
                        {
                            let now = u64::try_from(Timestamp::now().as_millisecond()).ok();
                            visited.insert(front.clone(), now);
                            in_view = Some(front.clone());
                        }
                        Saved {
                            places: places
                                .into_iter()
                                .map(|address| SavedPlace {
                                    visited_ms: visited.get(&address).copied().flatten(),
                                    address,
                                })
                                .collect(),
                        }
                    });
                    futures::executor::block_on(async {
                        let mut write = db.write().await;
                        if let Some(saved) = &saved {
                            write
                                .open_table(RECENT)
                                .insert((), SenValue::borrowed(saved));
                        }
                        if let Some(input) = input {
                            write
                                .open_table(LAST_INPUT)
                                .insert((), input.as_millisecond());
                        }
                        if let Some(ran) = &ran {
                            write.open_table(RAN).insert((), SenValue::borrowed(ran));
                        }
                        write.commit();
                    });
                }
            })
            .expect("the place writer starts");
        Self { sender }
    }

    pub(crate) fn write(&self, write: Write) {
        let _ = self.sender.send(write);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(key: &str) -> Address {
        Address::parse(key).unwrap()
    }

    fn write(db: &RhoDb, places: &[&str], last_input: Option<Timestamp>) {
        futures::executor::block_on(async {
            let mut write = db.write().await;
            let saved = Saved {
                places: places
                    .iter()
                    .map(|address| SavedPlace {
                        address: (*address).to_owned(),
                        visited_ms: Some(7),
                    })
                    .collect(),
            };
            write
                .open_table(RECENT)
                .insert((), SenValue::borrowed(&saved));
            if let Some(at) = last_input {
                write.open_table(LAST_INPUT).insert((), at.as_millisecond());
            }
            write.commit();
        });
    }

    /// What the window before this one left: its desk is this one's, a
    /// place no system opens any more is left out, and the order holds.
    #[test]
    fn a_warm_return_opens_where_the_last_window_was() {
        let db = RhoDb::in_memory();
        // Whole milliseconds, as the row keeps it: the boundary is exact.
        let now = Timestamp::from_millisecond(Timestamp::now().as_millisecond()).unwrap();
        write(
            &db,
            &["thread:a/2", "browser:7", "frame:desk", "thread:a/1"],
            Some(now - SignedDuration::from_mins(10)),
        );
        let places = load(&db, desk(), now, |address| address.kind() == "thread");
        assert_eq!(
            places,
            vec![address("thread:a/2"), desk(), address("thread:a/1")]
        );
    }

    /// Past ten minutes the desk comes first, with the place left right
    /// behind it.
    #[test]
    fn a_cold_return_opens_the_desk() {
        let db = RhoDb::in_memory();
        let now = Timestamp::from_millisecond(Timestamp::now().as_millisecond()).unwrap();
        write(
            &db,
            &["thread:a/2", "frame:desk", "thread:a/1"],
            Some(now - SignedDuration::from_mins(10) - SignedDuration::from_millis(1)),
        );
        let places = load(&db, desk(), now, |_| true);
        assert_eq!(
            places,
            vec![desk(), address("thread:a/2"), address("thread:a/1")]
        );
    }

    /// Exactly ten minutes away is warm; a moment past it is cold.
    #[test]
    fn ten_minutes_away_is_still_warm() {
        let ten = SignedDuration::from_mins(10);
        assert!(!is_cold(ten - SignedDuration::from_millis(1)));
        assert!(!is_cold(ten));
        assert!(is_cold(ten + SignedDuration::from_millis(1)));
    }

    /// A record without the desk, or with an address this build cannot
    /// read, still has the desk, at the oldest end; with no input ever
    /// recorded, the return is cold.
    #[test]
    fn the_desk_is_always_among_the_places() {
        let db = RhoDb::in_memory();
        let now = Timestamp::now();
        write(
            &db,
            &["note:n", "not an address", "thread:a/1"],
            Some(now - SignedDuration::from_mins(1)),
        );
        assert_eq!(
            load(&db, desk(), now, |_| true),
            vec![address("note:n"), address("thread:a/1"), desk()]
        );
        let db = RhoDb::in_memory();
        write(&db, &["note:n", "thread:a/1"], None);
        assert_eq!(
            load(&db, desk(), now, |_| true),
            vec![desk(), address("note:n"), address("thread:a/1")]
        );
    }

    /// Typing and running commands are written apart from the places:
    /// neither moves the order.
    #[test]
    fn input_and_commands_are_written_independently_of_the_places() {
        let db = RhoDb::in_memory();
        let at: Timestamp = "2026-11-20T12:09:59.999Z".parse().unwrap();
        let writer = Writer::spawn(db.clone());
        writer.write(Write::Input(at));
        writer.write(Write::Commands(vec!["stop agent".into(), "quit".into()]));
        drop(writer);
        // The thread finishes the queue once the sender is gone, perhaps
        // in two commits.
        let (input, commands) = loop {
            if let Some(input) = last_input(&db)
                && !ran(&db).is_empty()
            {
                break (input, ran(&db));
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(input, at);
        assert_eq!(commands, ["stop agent", "quit"]);
        assert!(saved(&db).is_none(), "typing did not move the order");
    }

    /// A device with nothing kept opens on `first`.
    #[test]
    fn nothing_kept_opens_first() {
        let db = RhoDb::in_memory();
        let notes = address("note:");
        assert_eq!(
            load(&db, notes.clone(), Timestamp::now(), |_| true),
            vec![notes]
        );
    }

    /// What the writer writes is what the next start reads, and a place
    /// brought into view gets its time while the others keep theirs.
    #[test]
    fn the_writer_keeps_the_order_and_the_visit_times() {
        let db = RhoDb::in_memory();
        write(&db, &["thread:a/1", "frame:desk"], None);
        let writer = Writer::spawn(db.clone());
        let now = Timestamp::now();
        writer.write(Write::Places(vec![
            address("thread:a/2"),
            address("thread:a/1"),
            desk(),
        ]));
        writer.write(Write::Commands(vec![
            "quit".to_owned(),
            "open desk".to_owned(),
        ]));
        writer.write(Write::Input(now));
        drop(writer);
        // The thread finishes the queue once the sender is gone.
        let saved = loop {
            let read = db.read();
            if read.has_table(LAST_INPUT.name()) {
                break read
                    .open_table(RECENT)
                    .get(())
                    .unwrap()
                    .value()
                    .into_owned();
            }
            drop(read);
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        let order: Vec<_> = saved.places.iter().map(|p| p.address.as_str()).collect();
        assert_eq!(order, ["thread:a/2", "thread:a/1", "desk:"]);
        assert_eq!(saved.places[1].visited_ms, Some(7));
        assert!(saved.places[0].visited_ms.is_some_and(|ms| ms > 7));
        assert_eq!(load(&db, desk(), now, |_| true)[0], address("thread:a/2"));
        assert_eq!(ran(&db), ["quit", "open desk"]);
    }
}
