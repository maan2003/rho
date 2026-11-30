//! The model of notes, as both windows read it.

use std::collections::BTreeMap;
use std::sync::Arc;

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp, Zoned};
use rho_dealer::Until;
use rho_dealer::facts::{Device, Entry, Fact, Seen};
use rho_dealer::when::{SnoozeUnit, reminder_said, snooze_target};
use rho_ledger::attention::Write;

use super::*;

const LAPTOP: Device = Device([1; 16]);

/// The user's marks, said one at a time a minute apart.
#[derive(Default)]
struct World {
    marks: Marks,
    minute: i64,
}

impl World {
    fn at(&mut self) -> jiff::Zoned {
        self.minute += 1;
        Timestamp::from_second(1_800_000_000 + self.minute * 60)
            .unwrap()
            .to_zoned(TimeZone::UTC)
    }

    fn say(&mut self, fact: Fact) {
        let at = self.at();
        self.marks.apply([Entry {
            device: LAPTOP,
            at,
            fact,
        }]);
    }

    fn note(&mut self, body: &str) -> NoteId {
        let note = NoteId(uuid::Uuid::new_v4());
        self.write(note, body, false);
        note
    }

    fn write(&mut self, note: NoteId, body: &str, deleted: bool) {
        let created = self.marks.get(&note.address()).created_ms.map_or_else(
            || self.at().timestamp(),
            |ms| Timestamp::from_millisecond(ms).unwrap(),
        );
        self.say(Fact::Wrote {
            note: note.0,
            text: body.to_owned(),
            created,
        });
        if deleted {
            self.say(Fact::Deleted { note: note.0 });
        }
    }
}

/// The rows `Notes` shows of `marks`, read whole.
fn listed(marks: &Marks, query: &str, place: impl Fn(&Address) -> ReplyContext) -> Vec<Listed> {
    let mut list = NotesList::default();
    list.follow(marks);
    list.listed(query, place)
}

/// A list kept as the marks move reads as one read whole after each
/// mark: a note written, written again, given a reminder, made a reply,
/// deleted and back, and a mark on a node that is no note.
#[test]
fn a_kept_list_is_what_the_marks_say_after_each_mark() {
    let mut world = World::default();
    let mut kept = NotesList::default();
    let place = |about: &Address| ReplyContext {
        mail: Some(about.to_string()),
        thread: None,
    };
    let mut check = |world: &World, step: &str| {
        kept.follow(&world.marks);
        for query in ["", "lease"] {
            assert_eq!(
                kept.listed(query, place),
                listed(&world.marks, query, place),
                "after {step}, {query:?}"
            );
        }
        kept.listed("", place)
    };
    check(&world, "nothing");
    let lease = world.note("Renew lease");
    check(&world, "a note");
    let dentist = world.note("Call the dentist\nabout the lease");
    check(&world, "another");
    world.write(lease, "Renewed\nthe old one", false);
    check(&world, "a note written again");
    world.say(snooze(dentist, Until::In(SignedDuration::from_hours(2))));
    check(&world, "a reminder");
    world.say(Fact::About {
        node: dentist.address(),
        about: Some(thread(4)),
    });
    check(&world, "a reply");
    world.say(Fact::Settled {
        node: thread(4),
        seen: Seen::Whole,
    });
    check(&world, "a mark on a thread");
    world.write(dentist, "Call the dentist", true);
    check(&world, "a note deleted");
    world.write(dentist, "Call the dentist again", false);
    check(&world, "a note written after it was deleted");
    world.write(lease, "", false);
    assert_eq!(
        check(&world, "a note emptied")
            .iter()
            .map(|row| row.title.as_str())
            .collect::<Vec<_>>(),
        ["Call the dentist again"]
    );
    // Marks it never followed, such as the ledger's replaced whole: read
    // whole again.
    let mut other = World::default();
    other.note("Elsewhere");
    check(&other, "other marks");
}

/// The instant `minute` minutes after the test worlds' start, in UTC.
fn minute(minute: i64) -> Zoned {
    Timestamp::from_second(1_800_000_000 + minute * 60)
        .unwrap()
        .to_zoned(TimeZone::UTC)
}

/// The hand at `now`, as the notes claim it: `title · label`, top first.
fn hand(marks: &Marks, now: &Zoned) -> Vec<String> {
    let claims = Reminders::default().claims(marks, [], |note| note_title(marks, &note.address()));
    let skips = rho_dealer::Skips::default();
    let saids = rho_dealer::Saids::of(marks);
    let sources = rho_dealer::rank::Sources {
        claims: &claims,
        saids: &saids,
        skips: &skips,
        awake: &rho_dealer::awake::Awake::default(),
    };
    rho_dealer::rank(&sources, now)
        .cards
        .iter()
        .map(|card| format!("{} · {}", card.heading(), card.label()))
        .collect()
}

fn snooze(note: NoteId, until: Until) -> Fact {
    Fact::Snooze {
        node: note.address(),
        until,
    }
}

fn thread(n: u32) -> Address {
    Address::new("thread", format!("00000000000000ff/{n}"))
}

/// Reminders kept as the marks move are the ones read afresh after each
/// mark: a note snoozed, snoozed again, renamed, due now, deleted with its
/// reminder on, or another node marked. A claim whose note did not
/// move is the same `Arc`.
#[test]
fn kept_reminders_are_what_the_marks_say_after_each_mark() {
    let mut world = World::default();
    let (dentist, milk, plain) = (
        world.note("Call the dentist"),
        world.note("Buy milk"),
        world.note("Just a note"),
    );
    fn title(marks: &Marks) -> impl Fn(NoteId) -> String + '_ {
        move |note| note_title(marks, &note.address())
    }
    let mut kept = Reminders::default();
    let mut was = kept.claims(&world.marks, [], title(&world.marks));
    assert!(was.is_empty());
    let hour = Until::In(SignedDuration::from_hours(1));
    let steps: Vec<Box<dyn Fn(&mut World)>> = vec![
        Box::new(move |w| w.say(snooze(dentist, hour))),
        Box::new(move |w| w.say(snooze(milk, hour))),
        Box::new(move |w| w.write(dentist, "Call the dentist at 9", false)),
        Box::new(move |w| w.say(snooze(milk, Until::In(SignedDuration::from_hours(3))))),
        Box::new(move |w| {
            w.say(Fact::Read {
                node: thread(1),
                seen: Seen::Whole,
            })
        }),
        Box::new(move |w| w.write(plain, "Still just a note", false)),
        Box::new(move |w| w.say(snooze(milk, Until::In(SignedDuration::ZERO)))),
        Box::new(move |w| w.write(dentist, "Call the dentist at 9", true)),
    ];
    for (step, mark) in steps.iter().enumerate() {
        mark(&mut world);
        let claims = kept.claims(&world.marks, [], title(&world.marks));
        let fresh = Reminders::default().claims(&world.marks, [], title(&world.marks));
        assert_eq!(claims, fresh, "after step {step}");
        for claim in &claims {
            if let Some(before) = was.iter().find(|before| before.address == claim.address)
                && before == claim
            {
                assert!(
                    Arc::ptr_eq(before, claim),
                    "{:?} after step {step}",
                    claim.address
                );
            }
        }
        was = claims;
    }
    let left: Vec<&Address> = was.iter().map(|claim| &claim.address).collect();
    assert_eq!(left, [&milk.address()], "the deleted note claims nothing");
}

#[test]
fn a_note_has_one_address() {
    let id = uuid::Uuid::new_v4();
    let note = NoteId(id);
    assert_eq!(note.address(), Address::note(id));
    assert_eq!(NoteId::from_address(&Address::note(id)), Some(note));
    // The same id written another way is not the note's address.
    let hyphenated = Address::new(Address::NOTE, id.hyphenated());
    assert_eq!(NoteId::from_address(&hyphenated), None);
    assert_eq!(
        NoteId::from_address(&Address::new(
            Address::NOTE,
            id.simple().to_string().to_uppercase()
        )),
        None
    );
    // A label an older build minted under the same id is no note.
    assert_eq!(
        NoteId::from_address(&Address::new("label", id.simple())),
        None
    );
    assert_eq!(NoteId::from_address(&thread(1)), None);
}

#[test]
fn only_a_text_that_moved_is_written() {
    let mut world = World::default();
    let note = world.note("milk\neggs");
    let marks = &world.marks;
    assert!(write_for(marks, note, "milk\neggs".into()).is_none());
    match write_for(marks, note, "milk\neggs\nbread".into()) {
        Some(Write::Note {
            note: id,
            body: Some(body),
            deleted: None,
        }) => {
            assert_eq!(id, note.0);
            assert_eq!(body, "milk\neggs\nbread");
        }
        other => panic!("not a revision: {other:?}"),
    }
    // A note nobody wrote yet, left empty, says nothing.
    let fresh = NoteId(uuid::Uuid::new_v4());
    assert!(write_for(marks, fresh, String::new()).is_none());
}

/// The notes about a thing are its private replies, oldest first; a
/// deleted one is not.
#[test]
fn notes_about_a_thing_are_its_private_replies() {
    let mut world = World::default();
    let first = world.note("about seven");
    let other = world.note("about eight");
    let later = world.note("about seven, later");
    for (note, thread) in [(first, 7), (other, 8), (later, 7)] {
        world.say(Fact::About {
            node: note.address(),
            about: Some(self::thread(thread)),
        });
    }
    let replies = |world: &World, n| -> Vec<Address> {
        world
            .marks
            .replies_to(&thread(n))
            .into_iter()
            .map(|(address, _)| address.clone())
            .collect()
    };
    assert_eq!(replies(&world, 7), [first.address(), later.address()]);
    assert_eq!(replies(&world, 9), []);
    world.write(first, "about seven", true);
    assert_eq!(replies(&world, 7), [later.address()]);
}

/// A reply says what it is about and nothing else; a new note says
/// nothing at all, so once typed into it is a note about nothing.
#[test]
fn a_new_note_is_about_where_it_was_made_or_nothing() {
    let note = NoteId(uuid::Uuid::new_v4());
    assert!(new_note_marks(note, None).is_empty());
    match new_note_marks(note, Some(&thread(7))).as_slice() {
        [Write::Fact(fact)] => assert_eq!(
            *fact,
            Fact::About {
                node: note.address(),
                about: Some(thread(7)),
            }
        ),
        other => panic!("not one subject: {other:?}"),
    }
}

/// Text far beyond the preview still narrows other matches; two terms
/// can be on different lines, case and order do not matter, and the
/// private mail's words are not part of the user's text.
#[test]
fn notes_searches_the_whole_body_in_last_written_order() {
    let mut world = World::default();
    let older = world
        .note("Renew lease\nbefore Friday bring the thick red folder and the signed copy\nCAFÉ");
    let both = world.note("Signed receipt\nTake it to the Café");
    let one = world.note("A later note\nOnly the signed contract");
    let legacy_empty = world.note("");
    let deleted = world.note("signed CAFÉ");
    world.write(deleted, "signed CAFÉ", true);
    let fresh = NoteId(uuid::Uuid::new_v4());
    for note in [one, fresh] {
        world.say(Fact::About {
            node: note.address(),
            about: Some(thread(7)),
        });
    }
    world.write(
        older,
        "Renew lease\nbefore Friday bring the thick red folder and the signed copy\nCAFÉ",
        false,
    );
    let context = |_: &Address| ReplyContext {
        mail: Some("Meet at a café".into()),
        thread: Some("Pick up the keys".into()),
    };
    let found = |query: &str| listed(&world.marks, query, context);
    let all = found("");
    assert_eq!(
        all.iter().map(|listed| listed.note).collect::<Vec<_>>(),
        [older, one, both],
        "{legacy_empty:?} was a stored empty revision, not a visible note"
    );
    assert_eq!(all[0].preview, "before Friday bring the thick red folder…");
    assert_eq!(
        found("café SIGN")
            .iter()
            .map(|listed| listed.note)
            .collect::<Vec<_>>(),
        [older, both]
    );
    assert_eq!(found("signed copy")[0].note, older);
    assert!(found("pick up").is_empty());
    assert!(found("unmatched").is_empty());
}

#[test]
fn a_cleared_reply_disappears_and_restores_at_the_same_identity() {
    let mut world = World::default();
    let text = "keep my old words\nà part";
    let note = world.note(text);
    let about = thread(31);
    world.say(Fact::About {
        node: note.address(),
        about: Some(about.clone()),
    });
    assert!(matches!(
        write_for(&world.marks, note, String::new()),
        Some(Write::Note { note: id, body: None, deleted: Some(true) }) if id == note.0
    ));
    world.say(Fact::Deleted { note: note.0 });
    assert_eq!(world.marks.get(&note.address()).body.as_deref(), Some(text));
    assert_eq!(text_of(&world.marks, note), "");
    assert!(world.marks.replies_to(&about).is_empty());
    assert!(write_for(&world.marks, note, String::new()).is_none());
    // Text undo says the same body again, even though it is still held
    // under the deletion, and supersedes the tombstone.
    assert!(matches!(
        write_for(&world.marks, note, text.into()),
        Some(Write::Note { note: id, body: Some(body), deleted: None })
            if id == note.0 && body == text
    ));
    world.write(note, text, false);
    assert_eq!(text_of(&world.marks, note), text);
    assert_eq!(world.marks.replies_to(&about)[0].0, &note.address());
}

/// The title follows the first line as it is typed, before it is written.
#[test]
fn a_note_is_called_by_its_first_line() {
    assert_eq!(
        title_of("Ask Sam about the freeze\nbefore Friday"),
        "Ask Sam about the freeze"
    );
    assert_eq!(title_of("  padded  \nrest"), "padded");
    assert_eq!(title_of(""), UNTITLED);
    assert_eq!(title_of("\nsecond line only"), UNTITLED);
}

#[test]
fn previews_stop_at_word_or_character_limits_without_splitting_utf8() {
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

/// A note with a reminder is no card until the reminder is due; then it
/// is one card, waiting from then, until done, after which it stays off
/// the desk. A note without one, or deleted, never deals.
#[test]
fn a_reminder_deals_once_when_due_and_done_keeps_it_off_the_desk() {
    let mut world = World::default();
    world.note("Buy milk");
    let gone = world.note("Gone");
    let note = world.note("Call the dentist\nask about Friday");
    world.say(snooze(note, Until::In(SignedDuration::from_hours(2))));
    let set = world.minute;
    world.say(snooze(gone, Until::In(SignedDuration::from_hours(1))));
    world.write(gone, "Gone", true);
    assert_eq!(hand(&world.marks, &minute(set + 119)), [] as [&str; 0]);
    assert_eq!(
        hand(&world.marks, &minute(set + 120)),
        ["Call the dentist · due · now"]
    );
    assert_eq!(
        hand(&world.marks, &minute(set + 125)),
        ["Call the dentist · due · 5m"],
        "one card, however often the hand is ranked"
    );

    world.minute = set + 130;
    world.say(Fact::Settled {
        node: note.address(),
        seen: Seen::Whole,
    });
    for later in [set + 131, set + 60 * 24 * 30] {
        assert_eq!(hand(&world.marks, &minute(later)), [] as [&str; 0]);
    }
    assert_eq!(
        listed(&world.marks, "dentist", |_| ReplyContext::default())[0].reminder,
        None
    );
}

/// Snoozed again, the reminder waits for the new time: `tomorrow`, as
/// the deal's snooze names it, is 09:00 the next day on the user's clock.
#[test]
fn a_reminder_snoozed_again_moves_to_the_new_time() {
    let mut world = World::default();
    let note = world.note("Call the dentist");
    world.say(snooze(note, Until::In(SignedDuration::from_hours(1))));
    let set = world.minute;
    assert_eq!(hand(&world.marks, &minute(set + 60)).len(), 1);

    world.minute = set + 61;
    let (tomorrow, said) = snooze_target(SnoozeUnit::Days, 1, &minute(set + 62));
    assert_eq!(said, "tomorrow · 09:00");
    world.say(snooze(note, tomorrow));
    // Saturday 16 January 2027, 09:00 UTC.
    let nine = Timestamp::from_second(1_800_000_000 + 25 * 3600).unwrap();
    let at = |delta: i64| (nine + SignedDuration::from_secs(delta)).to_zoned(TimeZone::UTC);
    assert_eq!(hand(&world.marks, &minute(set + 62)), [] as [&str; 0]);
    assert_eq!(hand(&world.marks, &at(-1)), [] as [&str; 0]);
    assert_eq!(hand(&world.marks, &at(0)), ["Call the dentist · due · now"]);
    assert_eq!(
        listed(&world.marks, "", |_| ReplyContext::default())[0].reminder,
        Some(nine)
    );
}

/// The phone holds what the laptop said once their sealed logs meet: a
/// reminder set on the laptop is due on the phone, and done on the phone
/// takes it off the laptop's desk. What passes between them holds neither
/// the note's words nor the reminder in the clear.
#[test]
fn a_reminder_set_on_one_device_is_due_on_the_other() {
    use rho_db::RhoDb;
    use rho_ledger::{Channel, Ledger, Secret};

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
                    .filter_map(|item| Entry::decode(&item.bytes)),
            );
            marks
        };

        let note = NoteId(uuid::Uuid::new_v4());
        let said = [
            Entry {
                device: Device(laptop.device().0),
                at: minute(0),
                fact: Fact::Wrote {
                    note: note.0,
                    text: "Call the dentist".into(),
                    created: minute(0).timestamp(),
                },
            },
            Entry {
                device: Device(laptop.device().0),
                at: minute(1),
                fact: snooze(note, Until::In(SignedDuration::from_hours(2))),
            },
        ];
        let encoded: Vec<_> = said.iter().map(Entry::encode).collect();
        laptop.append(Channel::Facts, encoded.clone()).await;
        let mut clear = encoded;
        clear.push(b"Call the dentist".to_vec());
        carry(&laptop, &phone, &clear).await;
        assert_eq!(hand(&marks(&phone), &minute(120)), [] as [&str; 0]);
        assert_eq!(
            hand(&marks(&phone), &minute(121)),
            ["Call the dentist · due · now"]
        );

        let done = Entry {
            device: Device(phone.device().0),
            at: minute(125),
            fact: Fact::Settled {
                node: note.address(),
                seen: Seen::Whole,
            },
        };
        phone.append(Channel::Facts, vec![done.encode()]).await;
        carry(&phone, &laptop, &[done.encode()]).await;
        assert_eq!(hand(&marks(&laptop), &minute(126)), [] as [&str; 0]);
    });
}

/// `Places` lists every note that has text, by its first line, a
/// private reply as one, with a later revision newer; a deleted note is
/// not there.
#[test]
fn places_find_every_note_by_its_first_line() {
    let mut world = World::default();
    let older = world.note("older\nand more");
    let reply = world.note("a reply");
    world.say(Fact::About {
        node: reply.address(),
        about: Some(thread(7)),
    });
    let untitled = world.note("\nits first line is intentionally empty");
    let gone = world.note("gone");
    world.write(gone, "gone", true);
    world.write(older, "older, edited last", false);
    let PlacedNotes::Every(mut found) = placed(&world.marks, None, [], |note| {
        note_title(&world.marks, &note.address())
    }) else {
        panic!("never listed, so every note");
    };
    found.sort_by_key(|found| std::cmp::Reverse(found.recency));
    let seen: Vec<(NoteId, &str, &str)> = found
        .iter()
        .map(|found| (found.note, found.title.as_str(), found.description))
        .collect();
    assert_eq!(
        seen,
        [
            (older, "older, edited last", "note"),
            (untitled, UNTITLED, "note"),
            (reply, "a reply", "private reply"),
        ]
    );
}

/// Once listed, `Places` takes again only the notes that moved: one
/// written again, one deleted, one typed into, but not one a mark on
/// another node or nothing touched; folded over the last listing, they
/// list what a listing read whole does.
#[test]
fn places_takes_again_only_the_notes_that_moved() {
    let mut world = World::default();
    let [still, edited, deleted, typed] =
        ["still", "edited", "deleted", "typed"].map(|body| world.note(body));
    /// What a note is called, as typed or else as written.
    fn title<'a>(marks: &'a Marks, typing: &'a [(NoteId, &str)]) -> impl Fn(NoteId) -> String + 'a {
        move |note| match typing.iter().find(|(typed, _)| *typed == note) {
            Some((_, text)) => title_of(text),
            None => note_title(marks, &note.address()),
        }
    }
    let every = |marks: &Marks, typing: &[(NoteId, &str)]| match placed(
        marks,
        None,
        [],
        title(marks, typing),
    ) {
        PlacedNotes::Every(every) => every
            .into_iter()
            .map(|placed| (placed.note, placed))
            .collect::<BTreeMap<_, _>>(),
        moved => panic!("never listed, so every note: {moved:?}"),
    };
    let mut listing = every(&world.marks, &[]);
    let listed = world.marks.revision();
    world.write(edited, "edited again", false);
    world.write(deleted, "deleted", true);
    world.say(Fact::Settled {
        node: thread(7),
        seen: Seen::Whole,
    });
    let typing = [(typed, "typed on")];
    let PlacedNotes::Moved {
        placed: moved,
        gone,
    } = placed(
        &world.marks,
        Some(listed),
        [typed],
        title(&world.marks, &typing),
    )
    else {
        panic!("listed, so only what moved");
    };
    let mut taken: Vec<NoteId> = moved.iter().map(|placed| placed.note).collect();
    taken.sort();
    let mut expected = vec![edited, typed];
    expected.sort();
    assert_eq!(taken, expected, "not {still:?}");
    assert_eq!(gone, [deleted]);
    for placed in moved {
        listing.insert(placed.note, placed);
    }
    for note in gone {
        listing.remove(&note);
    }
    assert_eq!(listing, every(&world.marks, &typing));
}

/// A reply's row says the mail's first words and the thread's subject,
/// once when they are the same, and that it is a private reply when
/// neither is known.
#[test]
fn a_reply_says_its_mails_words_and_its_thread() {
    let said = |mail: Option<&str>, thread: Option<&str>| {
        ReplyContext {
            mail: mail.map(str::to_owned),
            thread: thread.map(str::to_owned),
        }
        .said()
    };
    assert_eq!(
        said(
            Some("Can this ship before noon on Friday?"),
            Some("Fix the flaky test")
        ),
        "Can this ship before noon on Friday? · Fix the flaky test"
    );
    assert_eq!(said(Some("Fix it"), Some("Fix it")), "Fix it");
    assert_eq!(said(None, Some("Fix the flaky test")), "Fix the flaky test");
    assert_eq!(said(Some("a b c d e f g h i"), None), "a b c d e f g…");
    assert_eq!(said(None, None), "private reply");
}

/// A row says when its reminder comes due, on the user's clock: the hour
/// today, the day and hour after, and that it is due once it is.
#[test]
fn a_row_says_when_its_reminder_is_due() {
    let mut world = World::default();
    let note = world.note("Call the dentist");
    let set = world.minute;
    let row = |world: &World, now: i64| {
        let listed = listed(&world.marks, "", |_| ReplyContext::default());
        let until = listed[0].reminder.expect("a reminder");
        reminder_said(&until.to_zoned(TimeZone::UTC), &minute(now))
    };
    // Said at 08:03 UTC on Friday 15 January 2027.
    world.say(snooze(note, Until::In(SignedDuration::from_mins(90))));
    assert_eq!(row(&world, set + 1), "reminder 09:33");
    // Said at 08:04, due at 09:04 the next day.
    world.say(snooze(note, Until::In(SignedDuration::from_hours(25))));
    assert_eq!(row(&world, set + 2), "reminder Sat 16 Jan 09:04");
    assert_eq!(row(&world, set + 1 + 25 * 60), "reminder 09:04");
    assert_eq!(row(&world, set + 2 + 25 * 60), "reminder due");
}

/// The reply `reply privately` edits again is the newest one the message
/// has; a deleted one is none, and a note about another message is not
/// this one's.
#[test]
fn a_message_has_one_private_reply_to_edit() {
    let mut world = World::default();
    assert_eq!(private_reply(&world.marks, &thread(7)), None);
    let other = world.note("about eight");
    let first = world.note("first");
    let later = world.note("later");
    for (note, thread) in [(other, 8), (first, 7), (later, 7)] {
        world.say(Fact::About {
            node: note.address(),
            about: Some(self::thread(thread)),
        });
    }
    assert_eq!(private_reply(&world.marks, &thread(7)), Some(later));
    assert_eq!(private_reply(&world.marks, &thread(8)), Some(other));
    world.write(later, "later", true);
    assert_eq!(private_reply(&world.marks, &thread(7)), Some(first));
}

/// What the user types is the note's text until it is written, whatever
/// revision another device says meanwhile; then the ledger's is.
#[test]
fn typed_text_is_newest_until_it_is_written() {
    let mut world = World::default();
    let note = world.note("milk");
    let mut typing = Typing::default();
    typing.typed(note, "milk\neggs".into());
    world.write(note, "milk\nbread, from the phone", false);
    assert!(typing.typing(note));
    assert_eq!(typing.text(&world.marks, note), "milk\neggs");
    assert_eq!(typing.title(&world.marks, note), "milk");
    match typing.write(&world.marks, note) {
        Some(Write::Note {
            body: Some(body), ..
        }) => assert_eq!(body, "milk\neggs"),
        other => panic!("not the typed text: {other:?}"),
    }
    assert!(!typing.typing(note));
    assert_eq!(
        typing.text(&world.marks, note),
        "milk\nbread, from the phone"
    );
    assert!(typing.write(&world.marks, note).is_none(), "written once");
}

/// A pause writes only after the last keystroke into that note: an
/// earlier one, or one into another note, does not write it.
#[test]
fn only_the_last_edit_writes_after_a_pause() {
    let marks = Marks::default();
    let (one, two) = (NoteId(uuid::Uuid::new_v4()), NoteId(uuid::Uuid::new_v4()));
    let mut typing = Typing::default();
    let first = typing.typed(one, "a".into());
    let other = typing.typed(two, "b".into());
    assert!(typing.write_after(&marks, one, other).is_none());
    let last = typing.typed(one, "ab".into());
    assert!(typing.write_after(&marks, one, first).is_none());
    assert!(typing.typing(one));
    match typing.write_after(&marks, one, last) {
        Some(Write::Note {
            body: Some(body), ..
        }) => assert_eq!(body, "ab"),
        other => panic!("not the last text: {other:?}"),
    }
    assert!(typing.typing(two));
}

/// Typed back to what the ledger holds, a note writes nothing, and is no
/// longer being typed; typed empty, it is deleted.
#[test]
fn typing_back_writes_nothing_and_typing_empty_deletes() {
    let mut world = World::default();
    let note = world.note("milk");
    let mut typing = Typing::default();
    typing.typed(note, "milk".into());
    assert!(typing.write(&world.marks, note).is_none());
    assert!(!typing.typing(note));
    typing.typed(note, String::new());
    assert!(matches!(
        typing.write(&world.marks, note),
        Some(Write::Note {
            body: None,
            deleted: Some(true),
            ..
        })
    ));
}
