//! The cases in `cases.md`, each under its row's name, and the rules
//! every history keeps.
//!
//! The source is a stand-in thread that asks and answers. What the real
//! source claims for each of its cases is tested beside that source.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use jiff::tz::{Offset, TimeZone};
use jiff::{SignedDuration, Timestamp, Zoned};

use super::*;
use crate::curve::*;
use crate::facts::{Device, Dwell, Entry, Fact, Seen};
use crate::until::Until;

/// What the user says in these scenarios, about the address it is said to.
enum Said {
    Done,
    Mute,
    Snooze { until: Until },
}

/// One thing a stand-in source holds.
struct Thread {
    posts: Vec<Post>,
    /// The user's Draft in it holds words, which last changed then.
    drafted: Option<Timestamp>,
}

struct Post {
    seq: u64,
    at: Timestamp,
    from_user: bool,
    /// A mention of the user: an ask or a result; `None` says nothing.
    ask: Option<bool>,
}

/// Everything `rank` reads, and a clock to move.
struct World {
    things: BTreeMap<Address, Thread>,
    seq: u64,
    marks: Marks,
    now: Zoned,
    names: HashMap<Address, String>,
    /// Everything the user said, for marks made again from it.
    told: Vec<Entry>,
    /// When the user was away from the window.
    away: Away,
}

fn world() -> World {
    world_in(TimeZone::UTC)
}

fn world_in(zone: TimeZone) -> World {
    World {
        things: BTreeMap::new(),
        seq: 0,
        marks: Marks::default(),
        away: Away::default(),
        now: "2026-08-23T09:00:00Z"
            .parse::<Timestamp>()
            .unwrap()
            .to_zoned(zone),
        names: HashMap::new(),
        told: Vec::new(),
    }
}

fn mins(n: i64) -> SignedDuration {
    SignedDuration::from_mins(n)
}

fn hours(n: i64) -> SignedDuration {
    SignedDuration::from_hours(n)
}

impl World {
    fn pass(&mut self, by: SignedDuration) {
        self.now = self.now.checked_add(by).unwrap();
    }

    fn at(&self) -> Timestamp {
        self.now.timestamp()
    }

    // Threads

    fn agent(&mut self, name: &str) -> Address {
        let address = Address::new("thread", format!("0/{}", self.things.len() + 1));
        self.things.insert(
            address.clone(),
            Thread {
                posts: Vec::new(),
                drafted: None,
            },
        );
        self.names.insert(address.clone(), name.into());
        address
    }

    fn post_in(&mut self, address: &Address, from_user: bool, ask: Option<bool>) {
        self.seq += 1;
        let at = self.at();
        let Some(Thread { posts, drafted }) = self.things.get_mut(address) else {
            panic!("not a thread")
        };
        posts.push(Post {
            seq: self.seq,
            at,
            from_user,
            ask,
        });
        // What the user sends is their draft, which empties.
        if from_user {
            *drafted = None;
        }
    }

    /// The user's Draft in `address` comes to hold other words, or none.
    /// Words written after something said are written after it.
    fn drafts(&mut self, address: &Address, words: bool) {
        let at = self.marks.next_at(&self.now);
        self.now = at;
        let changed = words.then(|| self.at());
        self.things.get_mut(address).expect("a thread").drafted = changed;
    }

    fn finishes(&mut self, address: &Address) {
        self.post_in(address, false, Some(false));
    }

    fn asks(&mut self, address: &Address) {
        self.post_in(address, false, Some(true));
    }

    /// Says what it is doing, mentioning nobody: nothing the dealer reads.
    fn works(&mut self, address: &Address) {
        self.post_in(address, false, None);
    }

    fn writes_to(&mut self, address: &Address) {
        self.post_in(address, true, None);
    }

    // The user

    fn tell(&mut self, fact: Fact) {
        // Said now, or just after the last thing said.
        let at = self.marks.next_at(&self.now);
        self.now = at.clone();
        let entry = Entry {
            device: Device([0; 16]),
            at,
            fact,
        };
        self.told.push(entry.clone());
        self.marks.apply([entry]);
    }

    /// The marks made again from everything said and a mute of `address`
    /// they never heard, as when the ledger replaces them whole.
    fn reload_muting(&mut self, address: &Address) {
        let at = self.marks.next_at(&self.now);
        self.now = at.clone();
        self.told.push(Entry {
            device: Device([0; 16]),
            at,
            fact: Fact::Mute {
                node: address.clone(),
            },
        });
        self.marks = Marks::default();
        self.marks.apply(self.told.clone());
    }

    /// How far the user has seen `address`: everything its source has.
    fn seen(&self, address: &Address) -> Seen {
        match self.things.get(address) {
            Some(Thread { posts, .. }) => Seen::Topic(posts.last().map_or(0, |post| post.seq)),

            None => Seen::Whole,
        }
    }

    fn say(&mut self, address: &Address, said: Said) {
        let node = address.clone();
        let fact = match said {
            Said::Done => Fact::Settled {
                seen: self.seen(&node),
                node,
            },
            Said::Mute => Fact::Mute { node },
            Said::Snooze { until } => Fact::Snooze { node, until },
        };
        self.tell(fact);
    }

    fn snooze(&mut self, address: &Address, until: SignedDuration) {
        self.say(
            address,
            Said::Snooze {
                until: Until::In(until),
            },
        );
    }

    fn done(&mut self, address: &Address) {
        self.say(address, Said::Done);
    }

    /// Skips the card at `address` as it is dealt now, after `dwell`.
    fn skip(&mut self, address: &Address, dwell: Dwell) {
        let card = self
            .deal()
            .cards
            .into_iter()
            .find(|card| card.address() == address)
            .expect("only a card is skipped");
        self.tell(Fact::Skip {
            node: address.clone(),
            seen: card.seen(),
            dwell,
        });
    }

    /// A deadline `hours` from now, as older builds wrote one.
    fn old_deadline(&mut self, address: &Address, hours: i64) {
        self.tell(Fact::Deadline {
            node: address.clone(),
            by: Until::In(self::hours(hours)),
            lead_days: 1,
        });
    }

    fn write_note(&mut self, address: &Address, body: &str, deleted: bool) {
        let note = address.as_note().expect("a note");
        let created = self.now.timestamp();
        self.tell(Fact::Wrote {
            note,
            text: body.into(),
            created,
        });
        if deleted {
            self.tell(Fact::Deleted { note });
        }
    }

    // The deal

    /// What the stand-in sources claim, the way the real ones do for
    /// these cases.
    fn claims(&self) -> Vec<Arc<Claim>> {
        let mut claims = Vec::new();
        for (address, Thread { posts, drafted }) in &self.things {
            let facts = self.marks.get(address).facts();
            // Done, or the user's own words, see through to there.
            let seen = facts.seen_topic().unwrap_or(0).max(
                posts
                    .iter()
                    .filter(|post| post.from_user)
                    .map(|post| post.seq)
                    .max()
                    .unwrap_or(0),
            );
            let unseen: Vec<&Post> = posts
                .iter()
                .filter(|post| post.ask.is_some() && post.seq > seen)
                .collect();
            // A18: with nothing unread, Draft words alone are a card from
            // when they last changed, until done is said after that.
            let Some(newest) = unseen.last() else {
                let Some(changed) = drafted
                    .filter(|changed| facts.settled_at().is_none_or(|settled| settled < *changed))
                else {
                    continue;
                };
                let mut claim = Claim::new(
                    address.clone(),
                    Curve::Waiting {
                        head_start: DRAFT_HEAD_START,
                        since: changed,
                    },
                    CardKind::Draft,
                    "draft",
                );
                claim.title = self.names[address].clone();
                claim.drafted = true;
                claims.push(Arc::new(claim));
                continue;
            };
            let (_, curve, reason) =
                if let Some(ask) = unseen.iter().find(|post| post.ask == Some(true)) {
                    (
                        *ask,
                        Curve::Waiting {
                            head_start: AGENT_BLOCKED_HEAD_START,
                            since: ask.at,
                        },
                        CardKind::Waits,
                    )
                } else {
                    (
                        *newest,
                        Curve::Waiting {
                            head_start: AGENT_BLOCKED_HEAD_START,
                            since: newest.at,
                        },
                        CardKind::Waits,
                    )
                };
            let mut claim = Claim::new(address.clone(), curve, reason, newest.seq.to_string());
            claim.title = self.names[address].clone();
            // What done reads through: the newest mail that mentions the
            // user, as the real source's newest version.
            claim.seen = Seen::Topic(
                posts
                    .iter()
                    .filter(|post| post.ask.is_some())
                    .map(|post| post.seq)
                    .max()
                    .unwrap_or(0),
            );
            claim.latest = newest.at;
            claim.spoke = posts
                .iter()
                .filter(|post| post.from_user)
                .map(|post| post.at)
                .max();
            claim.drafted = drafted.is_some();
            claims.push(Arc::new(claim));
        }
        // A note the user snoozed is a `🔒` local thread's reminder: a
        // plain wait from when it is due, as `rho-local` claims it; the
        // snooze's end makes it live.
        for (address, held) in self.marks.notes() {
            if let Some(snooze) = held.facts().snooze() {
                let mut claim = Claim::new(
                    address.clone(),
                    Curve::Waiting {
                        head_start: REMINDER_HEAD_START,
                        since: snooze.until,
                    },
                    CardKind::Waits,
                    snooze.set.timestamp().to_string(),
                );
                claim.title = held.body.clone().unwrap_or_default();
                claims.push(Arc::new(claim));
            }
        }
        claims
    }

    fn deal(&self) -> Hand {
        let claims = self.claims();
        rank(
            &Sources {
                claims: &claims,
                saids: &Saids::of(&self.marks),
                away: &self.away,
            },
            &self.now,
        )
    }

    /// The hand as lines of `name · label`, top first.
    fn hand(&self) -> String {
        self.deal()
            .cards
            .iter()
            .map(|card| format!("{} · {}", card.heading(), card.label()))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn priority(&self, address: &Address) -> Option<f64> {
        self.deal()
            .cards
            .into_iter()
            .find(|card| card.address() == address)
            .map(|card| card.priority)
    }

    fn top(&self) -> Option<String> {
        self.deal().top(None).map(|card| card.title().to_owned())
    }
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-3
}

fn note(w: &mut World, name: &str) -> Address {
    let address = Address::note(uuid::Uuid::new_v4());
    w.write_note(&address, name, false);
    address
}

// Threads

/// A thread the user wrote in within the hour is live: its answer deals
/// ahead of every card that is not, however long that waited, and of two
/// live cards the newer deals first, so `space-j` after a chime deals what
/// chimed. An hour after the user wrote, the card waits like any other.
#[test]
fn a7_a_live_thread_deals_ahead_newest_first_for_the_hour() {
    let mut w = world();
    let old = w.agent("old");
    w.asks(&old);
    w.pass(hours(3));
    let recent = w.agent("recent");
    w.writes_to(&recent);
    let spoke = w.at();
    w.pass(mins(5));
    w.asks(&recent);
    assert_eq!(w.hand(), "recent · waits · now\nold · waits · 3.1h");
    // No bonus: live is a place in the deal, not a score.
    assert!(close(w.priority(&recent).unwrap(), 1.0));
    assert!(close(w.priority(&old).unwrap(), 1.0 + 0.5 * 185.0 / 60.0));
    let newer = w.agent("newer");
    w.writes_to(&newer);
    w.pass(mins(2));
    w.asks(&newer);
    assert_eq!(
        w.hand(),
        "newer · waits · now\nrecent · waits · 2m\nold · waits · 3.1h",
        "the newest live card deals first, though it waited least"
    );
    let hand = w.deal();
    assert_eq!(
        hand.cards.iter().map(|card| card.live).collect::<Vec<_>>(),
        [true, true, false]
    );
    assert_eq!(
        hand.next_change,
        Some(spoke + LIVE_WINDOW),
        "the hand changes when the first stops being live"
    );

    // An hour after the user wrote in each, both wait like any other.
    w.pass(hours(1));
    assert_eq!(
        w.hand(),
        "old · waits · 4.1h\nrecent · waits · 1h\nnewer · waits · 1h"
    );
    assert!(w.deal().cards.iter().all(|card| !card.live));
}

/// A newer answer in a live thread makes it the newest again, though its
/// oldest unread mail is older than another live card's.
#[test]
fn a7_a_newer_answer_brings_a_live_thread_back_to_the_top() {
    let mut w = world();
    let a = w.agent("a");
    w.writes_to(&a);
    w.asks(&a);
    w.pass(mins(1));
    let b = w.agent("b");
    w.writes_to(&b);
    w.asks(&b);
    assert_eq!(w.top().as_deref(), Some("b"));
    w.pass(mins(1));
    w.asks(&a);
    assert_eq!(w.hand(), "a · waits · 2m\nb · waits · 1m");
}

/// A claim says when the user wrote and the rank reads the hour at its
/// own time, so claims kept from before rank as fresh ones do.
#[test]
fn a7_kept_claims_stop_being_live_as_fresh_ones_do() {
    let mut w = world();
    let old = w.agent("old");
    w.asks(&old);
    let recent = w.agent("recent");
    w.writes_to(&recent);
    w.pass(mins(5));
    w.asks(&recent);
    let kept = w.claims();
    let rank_kept = |w: &World| {
        rank(
            &Sources {
                claims: &kept,
                saids: &Saids::of(&w.marks),
                away: &Away::default(),
            },
            &w.now,
        )
    };
    assert!(rank_kept(&w).cards[0].live);
    assert_eq!(rank_kept(&w).cards[0].address(), &recent);
    w.pass(mins(56));
    let hand = rank_kept(&w);
    assert_eq!(hand, w.deal());
    assert_eq!(hand.cards[0].address(), &old);
    assert!(hand.cards.iter().all(|card| !card.live));
}

/// Without a bonus, a wait rises half a unit an hour, so the older card
/// is on top; equal waits deal by address, not by name.
#[test]
fn a1_waits_rise_with_age_and_equal_ones_deal_by_address() {
    let mut w = world();
    let b = w.agent("b");
    let a = w.agent("a");
    w.asks(&a);
    w.asks(&b);
    assert_eq!(w.priority(&a), w.priority(&b));
    assert_eq!(w.hand(), "b · waits · now\na · waits · now");
    let c = w.agent("c");
    w.pass(hours(2));
    w.asks(&c);
    w.pass(mins(30));
    assert!(close(w.priority(&a).unwrap(), 2.25));
    assert!(close(w.priority(&c).unwrap(), 1.25));
    assert_eq!(
        w.hand(),
        "b · waits · 2.5h\na · waits · 2.5h\nc · waits · 30m"
    );
}

/// A waiting thread the user began an answer to presses
/// [`DRAFT_BOOST`] harder than its wait: it deals ahead of an untouched
/// card of the same weight, but behind one that has waited a day, and
/// behind a live one. It is a boost, not a place in the deal. Sent or
/// emptied, the draft leaves it to its wait.
#[test]
fn a18_a_drafted_thread_weighs_more_and_has_no_place_of_its_own() {
    let mut w = world();
    let old = w.agent("old");
    w.asks(&old);
    w.pass(hours(24));
    let b = w.agent("b");
    let a = w.agent("a");
    w.asks(&b);
    w.asks(&a);
    w.pass(mins(10));
    assert_eq!(
        w.hand(),
        "old · waits · 1d\nb · waits · 10m\na · waits · 10m"
    );
    w.drafts(&a, true);
    assert_eq!(
        w.hand(),
        "old · waits · 1d\na · waits · 10m\nb · waits · 10m",
        "the drafted card beats one of the same weight, not a day's wait"
    );
    assert_eq!(w.deal().cards[1].kind(), CardKind::Waits);
    assert!(close(
        w.priority(&a).unwrap() - w.priority(&b).unwrap(),
        DRAFT_BOOST
    ));
    // The boost is half a day of waiting: an ask begun on after two hours
    // deals behind one untouched for fifteen, and ahead of its own age.
    w.drafts(&a, false);
    w.pass(hours(13));
    let c = w.agent("c");
    w.asks(&c);
    let d = w.agent("d");
    w.asks(&d);
    w.pass(hours(2));
    w.drafts(&d, true);
    assert!(close(
        w.priority(&d).unwrap(),
        AGENT_BLOCKED_HEAD_START + 1.0 + DRAFT_BOOST
    ));
    assert_eq!(
        w.hand(),
        "old · waits · 1.6d\nb · waits · 15.2h\na · waits · 15.2h\nd · waits · 2h\nc · waits · 2h",
    );
    // A live card still deals first.
    let live = w.agent("live");
    w.writes_to(&live);
    w.pass(mins(1));
    w.asks(&live);
    assert_eq!(w.top().as_deref(), Some("live"));
}

/// A thread with nothing unread whose Draft holds words is a card all
/// the same, `draft`, from when its words last changed, pressing with the
/// boost alone. Done puts it away with its words where they are, until
/// they change; a snooze holds it as any card; a new ask in it is a wait
/// again, boosted.
#[test]
fn a18_draft_words_alone_are_a_card() {
    let mut w = world();
    let quiet = w.agent("quiet");
    w.finishes(&quiet);
    w.done(&quiet);
    assert_eq!(w.hand(), "");
    w.drafts(&quiet, true);
    assert_eq!(w.hand(), "quiet · draft · now");
    assert_eq!(w.deal().cards[0].kind(), CardKind::Draft);
    w.pass(hours(2));
    assert!(close(
        w.priority(&quiet).unwrap(),
        DRAFT_HEAD_START + 1.0 + DRAFT_BOOST
    ));
    w.done(&quiet);
    assert_eq!(w.hand(), "", "done settles the words as they are");
    w.pass(mins(5));
    assert_eq!(w.hand(), "");
    w.drafts(&quiet, true);
    assert_eq!(w.hand(), "quiet · draft · now", "other words deal again");
    w.snooze(&quiet, hours(1));
    assert_eq!(w.hand(), "");
    w.pass(hours(1));
    assert_eq!(w.hand(), "quiet · draft · now");
    w.done(&quiet);
    w.asks(&quiet);
    assert_eq!(w.hand(), "quiet · waits · now");
    assert!(close(
        w.priority(&quiet).unwrap(),
        AGENT_BLOCKED_HEAD_START + DRAFT_BOOST
    ));
}

/// A drafted card is skipped like any other: `space-j` holds it out for
/// a while (S1), so two cards no longer deal each other back and forth.
#[test]
fn a18_a_drafted_card_is_skipped_like_any() {
    let mut w = world();
    let flaky = w.agent("flaky");
    w.asks(&flaky);
    let retry = w.agent("retry");
    w.asks(&retry);
    w.drafts(&flaky, true);
    assert_eq!(w.top().as_deref(), Some("flaky"));
    w.skip(&flaky, Dwell::Read);
    let hand = w.deal();
    assert_eq!(
        hand.cards.iter().map(Card::address).collect::<Vec<_>>(),
        [&retry]
    );
    assert_eq!(hand.skipped, [flaky.clone()]);
    w.skip(&retry, Dwell::Read);
    assert_eq!(w.hand(), "", "neither deals the other back");
    w.pass(mins(20));
    assert_eq!(w.top().as_deref(), Some("flaky"), "back, drafted, first");
}

// Snoozes

#[test]
fn z1_a_snooze_holds_until_it_ends() {
    let mut w = world();
    let d = w.agent("D1");
    w.asks(&d);
    w.snooze(&d, hours(1));
    assert_eq!(w.hand(), "");
    w.pass(mins(59));
    assert_eq!(w.hand(), "");
    w.pass(mins(1));
    assert_eq!(w.hand(), "D1 · waits · now");
}

#[test]
fn z2_a_node_back_from_a_snooze_counts_from_its_end() {
    let mut w = world();
    let d = w.agent("D1");
    w.asks(&d);
    w.snooze(&d, hours(1));
    w.pass(mins(90));
    assert_eq!(w.hand(), "D1 · waits · 30m");
    assert!(close(
        w.priority(&d).unwrap(),
        AGENT_BLOCKED_HEAD_START + WAITING_SLOPE_PER_DAY / 48.0
    ));
}

#[test]
fn z3_a_snooze_ending_on_a_node_that_wants_nothing_brings_nothing() {
    let mut w = world();
    let a = w.agent("a");
    w.finishes(&a);
    w.snooze(&a, hours(1));
    w.pass(mins(5));
    w.writes_to(&a);
    w.works(&a);
    w.pass(hours(2));
    assert_eq!(w.hand(), "");
}

/// A snooze is firm: neither the user's own words nor an answer within
/// the hour of them bring the thread back before it ends.
#[test]
fn z4_a_snooze_holds_through_the_users_own_words_and_the_answer() {
    let mut w = world();
    let a = w.agent("a");
    w.finishes(&a);
    w.snooze(&a, hours(4));
    w.pass(mins(30));
    w.writes_to(&a);
    w.works(&a);
    w.pass(mins(1));
    w.asks(&a);
    assert_eq!(w.hand(), "", "the answer waits behind the snooze");
    assert_eq!(w.deal().next_change, Some(w.at() + hours(4) - mins(31)));
    w.pass(hours(4) - mins(31));
    let hand = w.deal();
    assert_eq!(w.hand(), "a · waits · now");
    assert!(
        hand.cards[0].live,
        "the user wrote over an hour ago, but asked for it back now"
    );
}

/// Unsnoozed, a card is as it was before its snooze: its wait counts from
/// the mail, and it is not live, as a snooze that ran its course is.
#[test]
fn z8_an_unsnooze_is_no_snooze() {
    let mut w = world();
    let d = w.agent("D1");
    w.asks(&d);
    w.pass(hours(2));
    w.snooze(&d, hours(3));
    w.pass(mins(30));
    assert_eq!(w.hand(), "");
    w.snooze(&d, SignedDuration::ZERO);
    let hand = w.deal();
    assert_eq!(w.hand(), "D1 · waits · 2.5h");
    assert!(!hand.cards[0].live, "the user asked for nothing new");
    assert_eq!(hand.next_change, None);
}

#[test]
fn z6_every_snooze_is_kept() {
    let mut w = world();
    let d = w.agent("D1");
    w.asks(&d);
    for _ in 0..3 {
        w.snooze(&d, hours(1));
        w.pass(hours(1));
    }
    assert_eq!(w.marks.get(&d).facts().snoozes(), 3);
    assert_eq!(w.hand(), "D1 · waits · now");
}

// What older builds wrote

/// An old pile is done said when it was piled, having seen nothing: it
/// takes back the snooze before it, and holds nothing back itself.
#[test]
fn p1_an_old_pile_clears_what_came_before_and_holds_nothing() {
    let mut w = world();
    let d = w.agent("D1");
    w.asks(&d);
    w.snooze(&d, hours(3));
    w.tell(Fact::Piled {
        node: d.clone(),
        pile: "friday".into(),
    });
    assert_eq!(
        w.hand(),
        "D1 · waits · now",
        "the snooze is gone and the pile saw nothing"
    );
}

/// An old todo is a read: what it saw is handled, it deals no card of its
/// own, and the snooze before it holds.
#[test]
fn t1_an_old_todo_reads_as_a_read() {
    let mut w = world();
    let a = w.agent("a");
    w.asks(&a);
    let d = w.agent("D1");
    w.asks(&d);
    w.snooze(&d, hours(1));
    for address in [&a, &d] {
        let seen = w.seen(address);
        w.tell(Fact::Todo {
            node: address.clone(),
            start: None,
            seen,
        });
    }
    assert_eq!(w.hand(), "");
    w.pass(hours(24 * 30));
    assert_eq!(w.hand(), "", "nothing on a plate rises");
    w.asks(&a);
    assert_eq!(w.hand(), "a · waits · now", "a newer ask still deals");
}

/// An old deadline reads as nothing: on a note, which no verdict can
/// settle, it never deals, late or not, and never changes the hand.
#[test]
fn t3_n2_an_old_deadline_deals_nothing() {
    let mut w = world();
    let n = note(&mut w, "n");
    w.old_deadline(&n, -24);
    w.old_deadline(&n, 2);
    assert_eq!(w.hand(), "");
    assert_eq!(w.deal().next_change, None);
    w.pass(hours(24 * 5));
    assert_eq!(w.hand(), "");
}

#[test]
fn t6_done_or_mute_takes_back_the_snooze() {
    for take_back in [Said::Done, Said::Mute] {
        let mut w = world();
        let d = w.agent("D1");
        w.asks(&d);
        w.snooze(&d, hours(1));
        let muted = matches!(take_back, Said::Mute);
        w.say(&d, take_back);
        w.pass(hours(48));
        assert_eq!(w.hand(), "", "nothing new since done, or muted");
        w.asks(&d);
        let expected = if muted { "" } else { "D1 · waits · now" };
        assert_eq!(w.hand(), expected, "no snooze still holds it");
    }
}

/// One verdict holds at a time, the last said: a mute replaces the
/// snooze before it, and undone, the snooze holds again as it was.
#[test]
fn t6_a_mute_undone_brings_the_snooze_back() {
    let mut w = world();
    let d = w.agent("D1");
    w.asks(&d);
    w.snooze(&d, hours(2));
    w.say(&d, Said::Mute);
    let mute = w.told.last().unwrap().id();
    let facts = w.marks.get(&d).facts();
    assert!(facts.muted());
    assert_eq!(facts.snooze(), None, "the mute replaced the snooze");
    w.tell(Fact::Retract { of: mute });
    let facts = w.marks.get(&d).facts();
    assert!(!facts.muted());
    assert!(facts.snooze().is_some(), "the snooze is back");
    w.pass(hours(1));
    assert_eq!(w.hand(), "", "and still holds");
    w.pass(hours(1));
    assert_eq!(w.hand(), "D1 · waits · now");
}

/// A snooze said on a muted thread replaces the mute: the thread deals
/// when the snooze ends. Undone, the mute holds again.
#[test]
fn z9_a_snooze_replaces_a_mute() {
    let mut w = world();
    let d = w.agent("D1");
    w.asks(&d);
    w.say(&d, Said::Mute);
    w.snooze(&d, hours(1));
    let snooze = w.told.last().unwrap().id();
    assert!(!w.marks.get(&d).facts().muted());
    assert_eq!(w.hand(), "");
    w.pass(hours(1));
    assert_eq!(w.hand(), "D1 · waits · now", "back as the snooze ends");
    w.tell(Fact::Retract { of: snooze });
    assert!(w.marks.get(&d).facts().muted());
    assert_eq!(w.hand(), "", "muted again");
}

// Notes

#[test]
fn n1_n3_a_plain_or_deleted_note_has_no_card() {
    let mut w = world();
    note(&mut w, "plain");
    let gone = note(&mut w, "gone");
    w.write_note(&gone, "gone", true);
    assert_eq!(w.hand(), "");
}

/// A reminder is a note the user snoozed: nothing until it is due, then
/// one card waiting from then. Snoozing it again moves it, and done
/// takes it back for good.
#[test]
fn n4_a_reminder_deals_when_due_until_done() {
    let mut w = world();
    let n = note(&mut w, "call the dentist");
    w.snooze(&n, hours(2));
    let due = w.at() + hours(2);
    assert_eq!(w.hand(), "");
    assert_eq!(
        w.deal().next_change,
        Some(due),
        "the hand changes when it is due"
    );
    w.pass(mins(119));
    assert_eq!(w.hand(), "");
    w.pass(mins(1));
    assert_eq!(w.hand(), "call the dentist · waits · now");
    assert!(close(w.priority(&n).unwrap(), REMINDER_HEAD_START));
    w.pass(hours(1));
    assert_eq!(w.hand(), "call the dentist · waits · 1h");

    w.snooze(&n, hours(3));
    w.pass(mins(179));
    assert_eq!(w.hand(), "", "a reschedule holds it until the new time");
    w.pass(mins(1));
    assert_eq!(w.hand(), "call the dentist · waits · now");

    w.done(&n);
    assert_eq!(w.hand(), "");
    w.pass(hours(24 * 30));
    assert_eq!(w.hand(), "", "done is for good");
    assert_eq!(w.deal().next_change, None);
}

/// A reminder come due is live for the hour: it deals ahead of mail that
/// has waited longer, and after the hour it waits like any other.
#[test]
fn n5_a_reminder_come_due_is_live_for_the_hour() {
    let mut w = world();
    let a = w.agent("a");
    w.asks(&a);
    let n = note(&mut w, "call the dentist");
    w.snooze(&n, hours(2));
    w.pass(hours(2));
    let hand = w.deal();
    assert_eq!(w.hand(), "call the dentist · waits · now\na · waits · 2h");
    assert!(hand.cards[0].live);
    assert_eq!(hand.next_change, Some(w.at() + LIVE_WINDOW));
    w.pass(LIVE_WINDOW);
    assert_eq!(w.hand(), "a · waits · 3h\ncall the dentist · waits · 1h");
}

/// A reminder that came due while the user was away, the lid shut for a
/// night, is live while they are away still and for the hour after they
/// are back: it deals first and chimes then, not an hour after it came
/// due. One due before they left is live for its hour only.
#[test]
fn n6_a_reminder_due_while_away_is_live_from_the_return() {
    let mut w = world();
    let a = w.agent("a");
    w.asks(&a);
    let n = note(&mut w, "call the dentist");
    w.snooze(&n, hours(2));
    let left = w.at() + mins(30);
    w.pass(hours(10));
    w.away = Away::default().and_now(Some(left));
    let hand = w.deal();
    assert!(hand.cards[0].live, "away still: {}", w.hand());
    assert_eq!(w.hand(), "call the dentist · waits · 8h\na · waits · 10h");

    let back = w.at();
    w.away.was(left, back);
    w.away = w.away.and_now(None);
    assert!(w.deal().cards[0].live, "back: {}", w.hand());
    assert_eq!(w.deal().next_change, Some(back + LIVE_WINDOW));
    w.pass(LIVE_WINDOW);
    assert_eq!(w.hand(), "a · waits · 11h\ncall the dentist · waits · 9h");

    // Due an hour after they came back, it is live for its own hour.
    let m = note(&mut w, "water the plants");
    w.snooze(&m, mins(30));
    w.pass(mins(30));
    assert!(w.deal().cards[0].live);
    w.pass(LIVE_WINDOW);
    assert!(!w.deal().cards.iter().any(|card| card.live));
}

// Every history

#[test]
fn x1_a_node_is_one_card_at_its_strongest() {
    let mut w = world();
    let a = w.agent("a");
    w.asks(&a);
    w.old_deadline(&a, -1);
    assert_eq!(w.hand(), "a · waits · now");
}

// Skips

/// A skip after reading holds the card out of the deal, counted apart,
/// for 20 minutes, then 40, 60 and 120 for each skip of the same words
/// again, and never longer. The card comes back as it was: a skip reads
/// nothing.
#[test]
fn s1_skips_after_reading_hold_longer_each_time_up_to_two_hours() {
    let mut w = world();
    let a = w.agent("a");
    w.asks(&a);
    let b = w.agent("b");
    w.pass(hours(1));
    w.asks(&b);
    for (round, hold) in [20, 40, 60, 120, 120].into_iter().enumerate() {
        assert_eq!(w.top().as_deref(), Some("a"), "round {round}");
        w.skip(&a, Dwell::Read);
        let skipped = w.at();
        let hand = w.deal();
        assert_eq!(
            hand.cards.iter().map(Card::address).collect::<Vec<_>>(),
            [&b],
            "round {round}"
        );
        assert_eq!(hand.skipped, std::slice::from_ref(&a), "round {round}");
        assert!(hand.cards.iter().all(|card| card.address() != &a));
        assert_eq!(
            hand.next_change,
            Some(skipped + mins(hold)),
            "round {round}"
        );
        w.pass(mins(hold) - SignedDuration::from_millis(1));
        assert_eq!(
            w.deal().skipped,
            std::slice::from_ref(&a),
            "round {round}: still held"
        );
        w.pass(SignedDuration::from_millis(1));
        assert!(w.deal().skipped.is_empty(), "round {round}: back");
    }
    assert_eq!(
        w.marks.get(&a).facts().seen_topic(),
        None,
        "a skip reads nothing"
    );
}

/// A skip after a glance holds five minutes, and does not climb the
/// ladder of skips after reading.
#[test]
fn s2_a_glance_holds_five_minutes_and_climbs_nothing() {
    let mut w = world();
    let a = w.agent("a");
    w.asks(&a);
    w.skip(&a, Dwell::Glanced);
    assert_eq!(w.deal().next_change, Some(w.at() + GLANCE_SKIP));
    assert_eq!(GLANCE_SKIP, mins(5));
    w.pass(mins(5));
    assert_eq!(w.hand(), "a · waits · 5m");
    w.skip(&a, Dwell::Read);
    assert_eq!(w.deal().next_change, Some(w.at() + mins(20)));
    w.pass(mins(20));
    w.skip(&a, Dwell::Glanced);
    assert_eq!(w.deal().next_change, Some(w.at() + mins(5)));
    w.pass(mins(5));
    w.skip(&a, Dwell::Read);
    assert_eq!(
        w.deal().next_change,
        Some(w.at() + mins(40)),
        "the second skip after reading, a glance between"
    );
}

/// Anything newer in the card brings it back at once, and a skip of the
/// new words starts the ladder again.
#[test]
fn s3_anything_new_breaks_a_skip() {
    let mut w = world();
    let a = w.agent("a");
    w.asks(&a);
    w.skip(&a, Dwell::Read);
    w.pass(mins(20));
    w.skip(&a, Dwell::Read);
    w.pass(mins(1));
    assert_eq!(w.hand(), "");
    w.finishes(&a);
    let hand = w.deal();
    assert_eq!(
        w.hand(),
        "a · waits · 21m",
        "back at once, waiting as before"
    );
    assert!(hand.skipped.is_empty());
    w.skip(&a, Dwell::Read);
    assert_eq!(
        w.deal().next_change,
        Some(w.at() + mins(20)),
        "new words start the ladder again"
    );
}

/// Undo retracts the skip: the card is back as it was, and the ladder
/// forgets it.
#[test]
fn s4_undo_takes_a_skip_back() {
    let mut w = world();
    let a = w.agent("a");
    w.asks(&a);
    w.skip(&a, Dwell::Read);
    let skip = w.told.last().unwrap().id();
    assert_eq!(w.hand(), "");
    w.tell(Fact::Retract { of: skip });
    assert_eq!(w.hand(), "a · waits · now");
    assert!(w.deal().skipped.is_empty());
    w.skip(&a, Dwell::Read);
    assert_eq!(w.deal().next_change, Some(w.at() + mins(20)));
}

/// Done after a skip settles the card, and a skip of later words starts
/// the ladder from its first step.
#[test]
fn s5_done_takes_back_the_ladder() {
    let mut w = world();
    let a = w.agent("a");
    w.asks(&a);
    w.skip(&a, Dwell::Read);
    w.pass(mins(20));
    w.done(&a);
    assert_eq!(w.hand(), "");
    assert!(w.deal().skipped.is_empty(), "done is no skip");
    w.asks(&a);
    w.skip(&a, Dwell::Read);
    w.pass(mins(20));
    w.skip(&a, Dwell::Read);
    assert_eq!(w.deal().next_change, Some(w.at() + mins(40)));
}

#[test]
fn x3_the_hand_says_when_it_next_changes() {
    let mut w = world();
    let d = w.agent("D1");
    w.asks(&d);
    w.snooze(&d, hours(1));
    assert_eq!(w.deal().next_change, Some(w.now.timestamp() + hours(1)));
    w.pass(hours(1));
    // Back from its snooze, it counts from the snooze's end: `now` for
    // the first minute. Its age moving on is the view's to say, not a
    // change to the hand.
    let back = w.now.timestamp();
    let card = w.deal().cards[0].clone();
    assert_eq!(card.label(), "waits · now");
    assert_eq!(card.label_at(back + mins(1)), "waits · 1m");
    assert_eq!(
        w.deal().next_change,
        Some(back + hours(1)),
        "live for the hour after its snooze"
    );
    w.pass(hours(2));
    assert_eq!(w.deal().cards[0].label(), "waits · 2h");
    assert_eq!(w.deal().next_change, None);
    w.skip(&d, Dwell::Glanced);
    let skipped = w.now.timestamp();
    assert_eq!(
        w.deal().next_change,
        Some(skipped + GLANCE_SKIP),
        "the skip runs out"
    );
}

#[test]
fn x4_tomorrow_is_the_users_own_midnight() {
    let mut w = world_in(TimeZone::fixed(
        Offset::from_seconds(5 * 3600 + 1800).unwrap(),
    ));
    let d = w.agent("D1");
    w.asks(&d);
    // 09:00 UTC is 14:30 on the user's clock; tomorrow starts at 18:30 UTC.
    w.say(
        &d,
        Said::Snooze {
            until: Until::Day(jiff::civil::date(2026, 8, 24)),
        },
    );
    w.pass(hours(9) + mins(29));
    assert_eq!(w.hand(), "");
    w.pass(mins(1));
    assert!(w.priority(&d).is_some());
}

// The rules every history keeps (X1, X3, Z1), over random ones.

#[derive(Clone, Debug)]
enum Step {
    Pass(i64),
    Finishes(usize),
    Asks(usize),
    Works(usize),
    WritesTo(usize),
    /// The user's draft in this agent's thread comes to hold words, or
    /// none.
    Drafts(usize, bool),
    Snooze(usize, i64),
    Done(usize),
    Mute(usize),
    SkipTop(Dwell),
    /// A new note, snoozed this many minutes: a reminder.
    Remind(i64),
    /// The oldest note deleted.
    DeleteNote,
    /// The marks made again from everything said and a mute of this
    /// agent they never heard, as when the ledger replaces them whole.
    Reload(usize),
}

fn step() -> impl proptest::strategy::Strategy<Value = Step> {
    use proptest::prelude::*;
    prop_oneof![
        (1i64..600).prop_map(Step::Pass),
        (0usize..3).prop_map(Step::Finishes),
        (0usize..3).prop_map(Step::Asks),
        (0usize..3).prop_map(Step::Works),
        (0usize..3).prop_map(Step::WritesTo),
        ((0usize..3), any::<bool>()).prop_map(|(node, words)| Step::Drafts(node, words)),
        ((0usize..3), (1i64..600)).prop_map(|(node, mins)| Step::Snooze(node, mins)),
        (0usize..3).prop_map(Step::Done),
        (0usize..3).prop_map(Step::Mute),
        Just(Step::SkipTop(Dwell::Glanced)),
        Just(Step::SkipTop(Dwell::Read)),
        (1i64..600).prop_map(Step::Remind),
        Just(Step::DeleteNote),
        (0usize..3).prop_map(Step::Reload),
    ]
}

impl World {
    fn take(&mut self, step: Step, agents: &[Address], notes: &mut Vec<Address>) {
        match step {
            Step::Pass(minutes) => self.pass(mins(minutes)),
            Step::Finishes(i) => self.finishes(&agents[i]),
            Step::Asks(i) => self.asks(&agents[i]),
            Step::Works(i) => self.works(&agents[i]),
            Step::WritesTo(i) => self.writes_to(&agents[i]),
            Step::Drafts(i, words) => self.drafts(&agents[i], words),
            Step::Snooze(i, minutes) => self.snooze(&agents[i], mins(minutes)),
            Step::Done(i) => self.done(&agents[i]),
            Step::Mute(i) => self.say(&agents[i], Said::Mute),
            Step::SkipTop(dwell) => {
                if let Some(card) = self.deal().cards.first().cloned() {
                    self.skip(card.address(), dwell);
                }
            }
            Step::Remind(minutes) => {
                let note = Address::note(uuid::Uuid::new_v4());
                self.write_note(&note, "a reminder", false);
                self.snooze(&note, mins(minutes));
                notes.push(note);
            }
            Step::DeleteNote => {
                if let Some(note) = notes.first().cloned() {
                    self.tell(Fact::Deleted {
                        note: note.as_note().unwrap(),
                    });
                }
            }
            Step::Reload(i) => self.reload_muting(&agents[i]),
        }
    }
}

fn addresses(hand: &Hand) -> BTreeSet<Address> {
    hand.cards
        .iter()
        .map(|card| card.address().clone())
        .collect()
}

/// The cards that keep their order keep their keys, the most of them
/// there can be, and the others take keys between them: one card gone to
/// the top moves alone, and so does one gone back.
#[test]
fn keys_stay_with_the_cards_that_keep_their_order() {
    let keys = |keys: &[u64]| keys.iter().map(|&key| Some(key)).collect::<Vec<_>>();
    // 40 went to the top; 10, 20, 30 kept their order.
    let top = keys(&[40, 10, 20, 30]);
    let kept = longest_rising(&top);
    assert_eq!(kept, [false, true, true, true]);
    let orders = between(&top, &kept).unwrap();
    assert_eq!(&orders[1..], [10, 20, 30]);
    assert!(orders[0] < 10);
    // 10 went back behind 30, and a new card came between 20 and 30.
    let back = vec![Some(20), None, Some(30), Some(10)];
    let kept = longest_rising(&back);
    assert_eq!(kept, [true, false, true, false]);
    let orders = between(&back, &kept).unwrap();
    assert_eq!((orders[0], orders[2]), (20, 30));
    assert!(20 < orders[1] && orders[1] < 30 && 30 < orders[3]);
    // 30 went ahead of 20 and 25: they are the most that keep their order.
    assert_eq!(
        longest_rising(&keys(&[10, 30, 20, 25])),
        [true, false, true, true]
    );
    // Runs between two kept keys spread out and keep rising.
    let crowd = vec![Some(100), None, None, None, Some(104)];
    let orders = between(&crowd, &longest_rising(&crowd)).unwrap();
    assert_eq!(orders, [100, 101, 102, 103, 104]);
    // No room: every card is keyed afresh.
    let full = vec![Some(100), None, None, None, None, Some(104)];
    assert_eq!(between(&full, &longest_rising(&full)), None);
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(200))]

    /// X5: a ranker that kept what it read for the claims and marks of
    /// every rank before ranks as one that kept nothing. Its sources hand
    /// out the same claim while it stands, as the real ones do.
    #[test]
    fn x5_ranking_with_a_warm_cache_is_ranking_from_scratch(
        steps in proptest::collection::vec(step(), 1..40),
    ) {
        let mut w = world();
        let agents: Vec<Address> = ["a0", "a1", "a2"].iter().map(|name| w.agent(name)).collect();
        let mut notes = Vec::new();
        let mut ranker = Ranker::default();
        let mut kept: Vec<Arc<Claim>> = Vec::new();
        // What the user said, followed as the marks move, as the window
        // hands it to the rank.
        let (mut saids, mut followed) = (Saids::default(), None);
        for step in steps {
            w.take(step, &agents, &mut notes);
            let claims: Vec<Arc<Claim>> = w
                .claims()
                .into_iter()
                .map(|claim| kept.iter().find(|before| **before == claim).cloned().unwrap_or(claim))
                .collect();
            saids.follow(Saids::moved(&w.marks, followed));
            followed = Some(w.marks.revision());
            let away = Away::default();
            let sources = Sources { claims: &claims, saids: &saids, away: &away };
            let warm = ranker.rank(&sources, &w.now);
            let whole = Saids::of(&w.marks);
            let cold = Sources { saids: &whole, ..sources };
            proptest::prop_assert_eq!(&warm, &rank(&cold, &w.now));
            proptest::prop_assert_eq!(&warm, &w.deal());
            kept = claims;
        }
    }

    /// A hand says every card that moved since the hand before it: the
    /// cards of that hand, with those it names as they are now and those
    /// it says went taken out, are its cards, each where it deals and
    /// saying what it says. Its keys rise along it.
    #[test]
    fn a_hand_says_every_card_that_moved(steps in proptest::collection::vec(step(), 1..40)) {
        let mut w = world();
        let agents: Vec<Address> = ["a0", "a1", "a2"].iter().map(|name| w.agent(name)).collect();
        let mut notes = Vec::new();
        let mut ranker = Ranker::default();
        let mut kept: Vec<Arc<Claim>> = Vec::new();
        let mut told: HashMap<Address, (u64, String)> = HashMap::new();
        let mut before = None;
        for step in steps {
            w.take(step, &agents, &mut notes);
            let claims: Vec<Arc<Claim>> = w
                .claims()
                .into_iter()
                .map(|claim| kept.iter().find(|before| **before == claim).cloned().unwrap_or(claim))
                .collect();
            let saids = Saids::of(&w.marks);
            let away = Away::default();
            let sources = Sources { claims: &claims, saids: &saids, away: &away };
            let hand = ranker.rank(&sources, &w.now);
            let says = |card: &Card| (card.order(), card.label());
            proptest::prop_assert!(hand.cards.windows(2).all(|pair| pair[0].order() < pair[1].order()));
            match &hand.moves {
                Some(moves) => {
                    proptest::prop_assert_eq!(Some(moves.after), before);
                    for address in &moves.gone {
                        proptest::prop_assert!(told.remove(address).is_some(), "{address} was dealt");
                    }
                    for &rank in &moves.cards {
                        let card = &hand.cards[rank];
                        told.insert(card.address().clone(), says(card));
                    }
                }
                None => {
                    told = hand.cards.iter().map(|card| (card.address().clone(), says(card))).collect();
                }
            }
            let now: HashMap<Address, (u64, String)> =
                hand.cards.iter().map(|card| (card.address().clone(), says(card))).collect();
            proptest::prop_assert_eq!(&told, &now);
            before = hand.number;
            kept = claims;
        }
    }

    #[test]
    fn every_history_keeps_the_rules(steps in proptest::collection::vec(step(), 1..40)) {
        let mut w = world();
        let agents: Vec<Address> = ["a0", "a1", "a2"].iter().map(|name| w.agent(name)).collect();

        let mut notes = Vec::new();
        for step in steps {
            w.take(step, &agents, &mut notes);
            let hand = w.deal();
            // Dealing twice is dealing once.
            proptest::prop_assert_eq!(&hand, &w.deal());
            // X1: one card per address.
            proptest::prop_assert_eq!(addresses(&hand).len(), hand.cards.len());
            // X6 and the deal order: every live card ahead of every card
            // that is not, the newest first, and the rest highest priority
            // first, a drafted card's boost in its priority (A18).
            for pair in hand.cards.windows(2) {
                proptest::prop_assert!(pair[0].live || !pair[1].live);
                match (pair[0].live, pair[1].live) {
                    (true, true) => proptest::prop_assert!(pair[0].latest() >= pair[1].latest()),
                    (false, false) => proptest::prop_assert!(pair[0].priority >= pair[1].priority),
                    _ => {}
                }
            }
            let at = w.now.timestamp();
            for card in &hand.cards {
                let facts = w.marks.get(card.address()).facts();
                proptest::prop_assert!(!facts.muted());
                // Z1: nothing snoozed shows, whatever came since.
                proptest::prop_assert!(facts.snooze().is_none_or(|snooze| snooze.until <= at));
                // S1: nothing shows while a skip of what it says holds.
                proptest::prop_assert!(facts.skip().is_none_or(|skip| skip.until <= at || skip.seen != card.seen()));
            }
            // A skipped address is no card.
            for address in &hand.skipped {
                proptest::prop_assert!(!addresses(&hand).contains(address));
            }
            // X3: nothing arrives by itself before the next change.
            let before = hand.next_change.map_or(at + hours(24), |next| next - SignedDuration::from_millis(1));
            if before > at {
                let now = w.now.clone();
                w.now = before.to_zoned(now.time_zone().clone());
                let later = w.deal();
                w.now = now;
                proptest::prop_assert!(addresses(&later).is_subset(&addresses(&hand)), "{:?} arrived", addresses(&later).difference(&addresses(&hand)).collect::<Vec<_>>());
            }
        }
    }
}
