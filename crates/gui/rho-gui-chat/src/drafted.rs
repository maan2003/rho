//! What the user wrote in a thread and did not send, as the deal weighs it
//! (`rho-dealer` A18): every thread on this device whose Draft holds words
//! is a card. One that waits anyway presses harder for it; one with
//! nothing else in it is a `draft` card of its own, from when its words
//! last changed, until done is said on it after that.

use std::collections::HashMap;
use std::sync::Arc;

use jiff::Timestamp;
use rho_agent_types::UnixMs;
use rho_dealer::curve::{self, Curve};
use rho_dealer::rank::CardKind;
use rho_dealer::{Address, Claim, Marks};

/// A thread whose Draft holds words, and when they last changed.
pub(crate) struct Drafted {
    pub(crate) address: Address,
    pub(crate) changed: UnixMs,
}

/// What a card of Draft words alone is called: its thread's title and
/// labels, as its other cards would say them.
pub(crate) struct Named {
    pub(crate) title: String,
    pub(crate) labels: Vec<String>,
}

/// Marks each claim whose thread is among `drafted` as drafted, and adds a
/// `draft` card for each of the rest that done has not settled since its
/// words last changed, named by `name`; one `name` cannot name, such as
/// a thread whose host is gone, is no card.
pub(crate) fn deal(
    claims: &mut Vec<Arc<Claim>>,
    drafted: Vec<Drafted>,
    marks: &Marks,
    name: impl Fn(&Address) -> Option<Named>,
) {
    if drafted.is_empty() {
        return;
    }
    let mut drafted: HashMap<Address, UnixMs> = drafted
        .into_iter()
        .map(|drafted| (drafted.address, drafted.changed))
        .collect();
    for claim in claims.iter_mut() {
        if drafted.remove(&claim.address).is_some() {
            Arc::make_mut(claim).drafted = true;
        }
    }
    for (address, changed) in drafted {
        let changed = Timestamp::from_millisecond(changed.0 as i64).unwrap_or(Timestamp::MAX);
        let settled = marks.get(&address).facts().settled_at();
        if settled.is_some_and(|settled| settled >= changed) {
            continue;
        }
        let Some(Named { title, labels }) = name(&address) else {
            continue;
        };
        let mut claim = Claim::new(
            address,
            Curve::Waiting {
                head_start: curve::DRAFT_HEAD_START,
                since: changed,
            },
            CardKind::Draft,
            changed.to_string(),
        );
        claim.title = title;
        claim.labels = labels;
        claim.drafted = true;
        claims.push(Arc::new(claim));
    }
}

#[cfg(test)]
mod tests {
    use jiff::{SignedDuration, Zoned};
    use rho_dealer::facts::{Device, Entry, Fact, Seen};
    use rho_dealer::rank::{Sources, rank};
    use rho_dealer::{Away, Saids};

    use super::*;

    fn now() -> Timestamp {
        "2026-12-02T09:00:00Z".parse().unwrap()
    }

    fn ms(at: Timestamp) -> UnixMs {
        UnixMs(at.as_millisecond() as u64)
    }

    fn thread(n: u32) -> Address {
        Address::new("thread", format!("0/{n}"))
    }

    fn named(address: &Address) -> Option<Named> {
        Some(Named {
            title: format!("thread {}", address.rest()),
            labels: vec!["rho".to_owned()],
        })
    }

    fn waits(address: Address, ago: SignedDuration) -> Arc<Claim> {
        Arc::new(Claim::new(
            address,
            Curve::Waiting {
                head_start: curve::AGENT_BLOCKED_HEAD_START,
                since: now() - ago,
            },
            CardKind::Waits,
            "1/1",
        ))
    }

    fn done(marks: &mut Marks, address: &Address, at: Timestamp) {
        marks.apply([Entry {
            device: Device([0; 16]),
            at: at.to_zoned(jiff::tz::TimeZone::UTC),
            fact: Fact::Settled {
                node: address.clone(),
                seen: Seen::Whole,
            },
        }]);
    }

    fn hand(claims: &[Arc<Claim>], marks: &Marks) -> Vec<(Address, CardKind)> {
        let saids = Saids::of(marks);
        let away = Away::default();
        let sources = Sources {
            claims,
            saids: &saids,
            away: &away,
        };
        let at: Zoned = now().to_zoned(jiff::tz::TimeZone::UTC);
        rank(&sources, &at)
            .cards
            .iter()
            .map(|card| (card.address().clone(), card.kind()))
            .collect()
    }

    /// A thread that waits on nobody, such as a stopped one, is a card
    /// once its Draft holds words: `draft`, from when they changed, named
    /// as its thread. It deals behind a wait of days, and ahead of an
    /// untouched wait of its own age; a thread that waits and holds words
    /// is one card, that wait, pressing harder.
    #[test]
    fn draft_words_alone_are_a_card_and_a_wait_with_them_presses_harder() {
        let (stopped, waiting, fresh, old) = (thread(1), thread(2), thread(3), thread(4));
        let mut claims = vec![
            waits(waiting.clone(), SignedDuration::from_mins(30)),
            waits(fresh.clone(), SignedDuration::from_mins(30)),
            waits(old.clone(), SignedDuration::from_hours(48)),
        ];
        let half_hour_ago = ms(now() - SignedDuration::from_mins(30));
        deal(
            &mut claims,
            vec![
                Drafted {
                    address: stopped.clone(),
                    changed: half_hour_ago,
                },
                Drafted {
                    address: waiting.clone(),
                    changed: half_hour_ago,
                },
            ],
            &Marks::default(),
            named,
        );
        assert_eq!(claims.len(), 4, "one card for the waiting thread");
        let draft = claims.last().unwrap();
        assert_eq!(draft.address, stopped);
        assert_eq!(draft.kind, CardKind::Draft);
        assert_eq!(draft.title, "thread 0/1");
        assert_eq!(draft.labels, ["rho"]);
        assert!(draft.drafted);
        assert!(claims[0].drafted && !claims[1].drafted && !claims[2].drafted);
        assert_eq!(
            hand(&claims, &Marks::default()),
            [
                (old, CardKind::Waits),
                (waiting, CardKind::Waits),
                (stopped, CardKind::Draft),
                (fresh, CardKind::Waits),
            ]
        );
    }

    /// Done on a `draft` card holds while its words have not changed
    /// since: words changed after it deal it again. A thread nothing can
    /// name is no card.
    #[test]
    fn done_holds_a_draft_card_until_its_words_change() {
        let stopped = thread(1);
        let changed = now() - SignedDuration::from_mins(30);
        let mut marks = Marks::default();
        done(&mut marks, &stopped, changed + SignedDuration::from_mins(1));
        let cards = |changed: Timestamp, marks: &Marks| {
            let mut claims = Vec::new();
            deal(
                &mut claims,
                vec![Drafted {
                    address: stopped.clone(),
                    changed: ms(changed),
                }],
                marks,
                named,
            );
            claims.len()
        };
        assert_eq!(cards(changed, &marks), 0, "settled as they are");
        assert_eq!(
            cards(changed + SignedDuration::from_mins(2), &marks),
            1,
            "other words since"
        );
        assert_eq!(cards(changed, &Marks::default()), 1);
        let mut claims = Vec::new();
        deal(
            &mut claims,
            vec![Drafted {
                address: stopped.clone(),
                changed: ms(changed),
            }],
            &Marks::default(),
            |_| None,
        );
        assert!(claims.is_empty());
    }
}
