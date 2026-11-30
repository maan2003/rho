//! The deal, as arithmetic on the hand: which card a pull opens and what
//! it passes over. Nothing here draws or keeps anything; [`crate::system`]
//! holds the state and says what comes of it.

use std::rc::Rc;

use jiff::Zoned;
use rho_dealer::awake::Awake;
use rho_dealer::rank::{CardKind, Hand, Ranker, Sources};
use rho_dealer::{Address, Card, Claim, Marks, Skips};

/// The hand right now, from every system's claims, approvals laid over
/// ([`approvals_laid_over`]), and what the user said, by `ranker`, which
/// keeps what it read for the next rank; `awake` says when the window
/// slept, for the chime.
pub(crate) fn rank(
    ranker: &mut Ranker,
    claims: &[Rc<Claim>],
    marks: &Marks,
    skips: &Skips,
    awake: &Awake,
    now: &Zoned,
) -> Hand {
    ranker.rank(
        &Sources {
            claims,
            marks,
            skips,
            awake,
        },
        now,
    )
}

/// A push that waits is its thread's card whatever the thread's mail says
/// (`agents.flow Approve a push or a fetch`): its curve and kind lie over
/// every other claim on the address, which keep their names, what they
/// have seen and what the user's own words add. The cursor says both, so
/// a skip ends when either moves on. Without another claim, the approval
/// is the card on its own.
pub(crate) fn approvals_laid_over(claims: &[Rc<Claim>]) -> Vec<Rc<Claim>> {
    let approves = |claim: &&Rc<Claim>| matches!(claim.kind, CardKind::Approve(_));
    let approvals: Vec<&Rc<Claim>> = claims.iter().filter(approves).collect();
    let mut laid: Vec<Rc<Claim>> = claims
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
            let claim = Rc::make_mut(claim);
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

/// One pull. Nothing is retained between pulls: reading a card and
/// pulling again is what a skip is, and the skip is what moves the next
/// pull on.
pub(crate) fn pull(hand: &Hand, in_view: Option<&Address>) -> Pull {
    let held = in_view.and_then(|address| hand.cards.iter().find(|card| card.address() == address));
    let next = hand.top(in_view).cloned();
    match (held, next) {
        (Some(held), None) => Pull::Only(held.clone()),
        (held, next) => Pull::Deal {
            next,
            skip: held.cloned(),
        },
    }
}

#[cfg(test)]
mod tests {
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
        let mut card = Card::new(Rc::new(claim), priority, now);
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
            pull(&hand, None),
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
            pull(&hand, Some(&at("a"))),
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
            pull(&hand, Some(&at("a"))),
            Pull::Only(hand.cards[0].clone())
        );
    }

    /// Reading a thread that does not wait and pulling skips nothing.
    #[test]
    fn a_pull_on_a_screen_that_does_not_wait_skips_nothing() {
        let hand = hand(vec![card("a", 3.0, CardKind::Waits, false)]);
        assert_eq!(
            pull(&hand, Some(&at("elsewhere"))),
            Pull::Deal {
                next: Some(hand.cards[0].clone()),
                skip: None,
            }
        );
        assert_eq!(
            pull(&Hand::default(), Some(&at("elsewhere"))),
            Pull::Deal {
                next: None,
                skip: None,
            }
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
        let hand = rank(
            &mut Ranker::default(),
            &approvals_laid_over(
                &[mail("flaky"), push("flaky"), mail("other"), push("alone")].map(Rc::new),
            ),
            &Marks::default(),
            &Skips::default(),
            &Awake::default(),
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
