//! The deal, as arithmetic on the hand: which card a pull opens and what
//! it passes over. Nothing here draws or keeps anything; [`crate::system`]
//! holds the state and says what comes of it.

use std::sync::Arc;

use rho_dealer::rank::{CardKind, Hand};
use rho_dealer::{Address, Card, Claim};

/// A push that waits is its thread's card whatever the thread's mail says
/// (`agents.flow Approve a push or a fetch`): its curve and kind lie over
/// every other claim on the address, which keep their names, what they
/// have seen and what the user's own words add. The cursor says both, so
/// a skip ends when either moves on. Without another claim, the approval
/// is the card on its own.
pub(crate) fn approvals_laid_over(claims: &[Arc<Claim>]) -> Vec<Arc<Claim>> {
    let approves = |claim: &&Arc<Claim>| matches!(claim.kind, CardKind::Approve(_));
    let approvals: Vec<&Arc<Claim>> = claims.iter().filter(approves).collect();
    let mut laid: Vec<Arc<Claim>> = claims
        .iter()
        .filter(|claim| !approves(claim))
        .cloned()
        .collect();
    for approval in approvals {
        if !laid.iter().any(|claim| claim.address == approval.address) {
            laid.push(approval.clone());
            continue;
        }
        for claim in laid
            .iter_mut()
            .filter(|claim| claim.address == approval.address)
        {
            let claim = Arc::make_mut(claim);
            claim.curve = approval.curve;
            claim.kind = approval.kind;
            claim.cursor = format!("{}+{}", claim.cursor, approval.cursor);
        }
    }
    laid
}

/// What one pull (`space-j`) comes to, given the hand and the card in view.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Pull {
    /// The card in view is all that waits: it stays, and nothing is
    /// skipped, since passing over it would only deal it again.
    Only(Card),
    /// Open `next`, passing over `skip`, the card in view, when there is
    /// one; with no `next`, nothing waits and the desk opens.
    Deal {
        next: Option<Card>,
        skip: Option<Card>,
    },
}

/// One pull over the cards `dealing` ([`dealing`]). Nothing is retained
/// between pulls: reading a card and pulling again is what a skip is, and
/// the skip is what moves the next pull on.
pub(crate) fn pull<'a>(
    dealing: impl IntoIterator<Item = &'a Card>,
    in_view: Option<&Address>,
) -> Pull {
    let (mut held, mut next) = (None, None);
    for card in dealing {
        match Some(card.address()) == in_view {
            true => held = Some(card),
            false => next = next.or(Some(card)),
        }
    }
    match (held, next) {
        (Some(held), None) => Pull::Only(held.clone()),
        (held, next) => Pull::Deal {
            next: next.cloned(),
            skip: held.cloned(),
        },
    }
}

/// A card the user put aside after the last hand was asked for, which
/// that hand does not know of yet.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Aside {
    pub(crate) address: Address,
    pub(crate) put: Put,
    /// How many hands had been asked for when it was put aside: a hand
    /// asked for after it knows of it.
    pub(crate) asked: u64,
}

/// How a card was put aside.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Put {
    /// Skipped: it deals again after every other card, as a rank deals a
    /// skip.
    Skipped,
    /// Given a verdict: it does not deal.
    Answered,
}

/// The cards in the order they deal: `hand` as it was ranked, with what
/// was put `aside` since, oldest first, laid on as the next rank would
/// lay it. A key deals from this at once; the rank that follows it lands
/// when it is made.
pub(crate) fn dealing<'a>(hand: &'a Hand, aside: &'a [Aside]) -> impl Iterator<Item = &'a Card> {
    let put = |card: &Card| aside.iter().any(|put| put.address == *card.address());
    // A card put aside twice is where its last put leaves it.
    let skipped = aside.iter().enumerate().filter(|(at, put)| {
        put.put == Put::Skipped
            && !aside[at + 1..]
                .iter()
                .any(|later| later.address == put.address)
    });
    hand.cards
        .iter()
        .filter(move |card| !put(card))
        .chain(skipped.filter_map(|(_, put)| {
            hand.cards
                .iter()
                .find(|card| *card.address() == put.address)
        }))
}

#[cfg(test)]
mod tests {
    use jiff::Zoned;
    use rho_dealer::facts::Seen;
    use rho_dealer::rank::CardKind;

    use super::*;

    fn card(key: &str, priority: f64, kind: CardKind, skipped: bool) -> Card {
        let now = jiff::Timestamp::UNIX_EPOCH;
        let mut claim = Claim::new(
            Address::new("thread", key),
            rho_dealer::curve::Curve::Waiting {
                head_start: 1.0,
                since: now,
            },
            kind,
            "",
        );
        claim.title = key.to_owned();
        let mut card = Card::new(Arc::new(claim), priority, now);
        card.skipped = skipped;
        card
    }

    fn hand(cards: Vec<Card>) -> Hand {
        Hand::of(cards, None)
    }

    fn at(key: &str) -> Address {
        Address::new("thread", key)
    }

    #[test]
    fn a_pull_from_the_desk_opens_the_top_card_and_skips_nothing() {
        let hand = hand(vec![
            card("a", 3.0, CardKind::Waits, false),
            card("b", 2.0, CardKind::Waits, false),
        ]);
        assert_eq!(
            pull(&hand.cards, None),
            Pull::Deal {
                next: Some(hand.cards[0].clone()),
                skip: None,
            }
        );
    }

    /// The card in view is passed over: the next is the top of the rest,
    /// even when the card in view is the top of the hand.
    #[test]
    fn a_pull_on_a_card_skips_it_for_the_next() {
        let hand = hand(vec![
            card("a", 3.0, CardKind::Waits, false),
            card("b", 2.0, CardKind::Waits, false),
        ]);
        assert_eq!(
            pull(&hand.cards, Some(&at("a"))),
            Pull::Deal {
                next: Some(hand.cards[1].clone()),
                skip: Some(hand.cards[0].clone()),
            }
        );
    }

    #[test]
    fn the_only_card_waiting_stays_in_view() {
        let hand = hand(vec![card("a", 3.0, CardKind::Waits, false)]);
        assert_eq!(
            pull(&hand.cards, Some(&at("a"))),
            Pull::Only(hand.cards[0].clone())
        );
    }

    /// Reading a thread that does not wait and pulling skips nothing.
    #[test]
    fn a_pull_on_a_screen_that_does_not_wait_skips_nothing() {
        let hand = hand(vec![card("a", 3.0, CardKind::Waits, false)]);
        assert_eq!(
            pull(&hand.cards, Some(&at("elsewhere"))),
            Pull::Deal {
                next: Some(hand.cards[0].clone()),
                skip: None,
            }
        );
        assert_eq!(
            pull(&Hand::default().cards, Some(&at("elsewhere"))),
            Pull::Deal {
                next: None,
                skip: None,
            }
        );
    }

    /// What was put aside since the hand was asked for deals as the next
    /// rank would deal it: a verdict not at all, a skip after every other
    /// card, the hand's own skips included, and a card put aside twice
    /// where its last put leaves it.
    #[test]
    fn what_was_put_aside_deals_as_the_next_rank_would_deal_it() {
        let hand = hand(vec![
            card("a", 4.0, CardKind::Waits, false),
            card("b", 3.0, CardKind::Waits, false),
            card("c", 2.0, CardKind::Waits, false),
            card("d", 1.0, CardKind::Waits, false),
            card("e", 0.5, CardKind::Waits, true),
        ]);
        let put = |key: &str, put| Aside {
            address: at(key),
            put,
            asked: 0,
        };
        let aside = [
            put("c", Put::Skipped),
            put("a", Put::Skipped),
            put("b", Put::Answered),
            put("c", Put::Skipped),
            put("d", Put::Skipped),
            put("d", Put::Answered),
        ];
        let dealt: Vec<&Address> = dealing(&hand, &aside).map(Card::address).collect();
        assert_eq!(dealt, [&at("e"), &at("a"), &at("c")]);
        assert_eq!(
            pull(dealing(&hand, &aside), Some(&at("e"))),
            Pull::Deal {
                next: Some(hand.cards[0].clone()),
                skip: Some(hand.cards[4].clone()),
            },
            "a pull passes over the card in view to the next as it deals"
        );
    }

    /// A push lies over its thread's own claim even where the mail has
    /// waited longer and would outrank it: the card is the approval, from
    /// when the push was asked, under the thread's own name and with what
    /// its mail has seen; another thread's card is left as it was.
    #[test]
    fn a_waiting_push_is_its_threads_card_whatever_the_mail_says() {
        use rho_dealer::curve::{AGENT_BLOCKED_HEAD_START, Curve};

        let now: Zoned = "2026-11-28T12:00:00Z[UTC]".parse().unwrap();
        let ago = |minutes: i64| now.timestamp() - jiff::SignedDuration::from_mins(minutes);
        let waiting = |since| Curve::Waiting {
            head_start: AGENT_BLOCKED_HEAD_START,
            since,
        };
        let mail = |key: &str| {
            let mut claim = Claim::new(at(key), waiting(ago(3 * 24 * 60)), CardKind::Waits, "m7");
            claim.title = format!("{key} thread");
            claim.seen = Seen::Topic(7);
            claim
        };
        let push = |key: &str| {
            Claim::new(
                at(key),
                waiting(ago(5)),
                CardKind::Approve("push"),
                "git/a1",
            )
        };
        let claims = approvals_laid_over(
            &[mail("flaky"), push("flaky"), mail("other"), push("alone")].map(Arc::new),
        );
        let hand = rho_dealer::rank(
            &rho_dealer::rank::Sources {
                claims: &claims,
                saids: &rho_dealer::Saids::default(),
                skips: &rho_dealer::Skips::default(),
                awake: &rho_dealer::awake::Awake::default(),
            },
            &now,
        );
        let card = |key: &str| {
            let card = hand
                .cards
                .iter()
                .find(|card| *card.address() == at(key))
                .unwrap_or_else(|| panic!("no card for {key}"));
            (
                card.title(),
                card.kind(),
                card.label(),
                card.cursor(),
                card.seen(),
            )
        };
        assert_eq!(hand.cards.len(), 3, "one card per thread");
        assert_eq!(
            card("flaky"),
            (
                "flaky thread",
                CardKind::Approve("push"),
                "approve push · 5m".to_owned(),
                "m7+git/a1",
                Seen::Topic(7),
            )
        );
        assert_eq!(
            card("other"),
            (
                "other thread",
                CardKind::Waits,
                "waits · 3.0d".to_owned(),
                "m7",
                Seen::Topic(7)
            )
        );
        assert_eq!(
            card("alone"),
            (
                "",
                CardKind::Approve("push"),
                "approve push · 5m".to_owned(),
                "git/a1",
                Seen::Whole
            )
        );
    }
}
