//! The deal, as arithmetic on the hand: which card a pull opens and what
//! it passes over. Nothing here draws or keeps anything; [`crate::system`]
//! holds the state and says what comes of it.

use rho_dealer::rank::Hand;
use rho_dealer::{Address, Card};

/// What one pull (`space-j`) comes to, given the hand and the card in view.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Pull {
    /// The card in view is all that waits: it stays, and nothing is
    /// skipped, since passing over it would only deal it again.
    Only(Card),
    /// Open `next`, skipping `skip`, the card in view, when there is one;
    /// with no `next`, nothing waits and the desk opens.
    Deal {
        next: Option<Card>,
        skip: Option<Card>,
    },
}

/// One pull over the cards `dealing` ([`dealing`]). Nothing is retained
/// between pulls: reading a card and pulling again is what a skip is, and
/// the skip is what moves the next pull on. A card in view whose thread
/// holds a half-written draft (`drafted`) is passed over but never
/// skipped: it still waits, for the user to come back and send it.
pub(crate) fn pull<'a>(
    dealing: impl IntoIterator<Item = &'a Card>,
    in_view: Option<&Address>,
    drafted: bool,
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
            skip: held.filter(|_| !drafted).cloned(),
        },
    }
}

/// A card the user put aside, by a verdict or a skip, after the last hand
/// was asked for, which that hand does not know of yet.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Aside {
    pub(crate) address: Address,
    /// How many hands had been asked for when it was put aside: a hand
    /// asked for after it knows of it.
    pub(crate) asked: u64,
}

/// The cards in the order they deal: `hand` as it was ranked, without what
/// was put `aside` since, as the next rank will leave them out. A key
/// deals from this at once; the rank that follows it lands when it is
/// made.
pub(crate) fn dealing<'a>(hand: &'a Hand, aside: &'a [Aside]) -> impl Iterator<Item = &'a Card> {
    hand.cards
        .iter()
        .filter(move |card| !aside.iter().any(|put| put.address == *card.address()))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rho_dealer::Claim;
    use rho_dealer::rank::CardKind;

    use super::*;

    fn card(key: &str, priority: f64, kind: CardKind) -> Card {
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
        Card::new(Arc::new(claim), priority, now)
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
            card("a", 3.0, CardKind::Waits),
            card("b", 2.0, CardKind::Waits),
        ]);
        assert_eq!(
            pull(&hand.cards, None, false),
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
            card("a", 3.0, CardKind::Waits),
            card("b", 2.0, CardKind::Waits),
        ]);
        assert_eq!(
            pull(&hand.cards, Some(&at("a")), false),
            Pull::Deal {
                next: Some(hand.cards[1].clone()),
                skip: Some(hand.cards[0].clone()),
            }
        );
    }

    #[test]
    fn the_only_card_waiting_stays_in_view() {
        let hand = hand(vec![card("a", 3.0, CardKind::Waits)]);
        assert_eq!(
            pull(&hand.cards, Some(&at("a")), false),
            Pull::Only(hand.cards[0].clone())
        );
    }

    /// A card in view whose thread holds a half-written draft is passed
    /// over for the next and stays in the hand, unskipped, while an empty
    /// draft's card is skipped as ever; alone, either stays in view.
    #[test]
    fn a_pull_never_skips_a_half_written_thread() {
        let hand = hand(vec![
            card("a", 3.0, CardKind::Waits),
            card("b", 2.0, CardKind::Waits),
        ]);
        assert_eq!(
            pull(&hand.cards, Some(&at("a")), true),
            Pull::Deal {
                next: Some(hand.cards[1].clone()),
                skip: None,
            }
        );
        assert_eq!(
            pull(&hand.cards, Some(&at("a")), false),
            Pull::Deal {
                next: Some(hand.cards[1].clone()),
                skip: Some(hand.cards[0].clone()),
            }
        );
        let alone = Hand::of(vec![card("a", 3.0, CardKind::Waits)], None);
        assert_eq!(
            pull(&alone.cards, Some(&at("a")), true),
            Pull::Only(alone.cards[0].clone())
        );
    }

    /// Reading a thread that does not wait and pulling skips nothing.
    #[test]
    fn a_pull_on_a_screen_that_does_not_wait_skips_nothing() {
        let hand = hand(vec![card("a", 3.0, CardKind::Waits)]);
        assert_eq!(
            pull(&hand.cards, Some(&at("elsewhere")), false),
            Pull::Deal {
                next: Some(hand.cards[0].clone()),
                skip: None,
            }
        );
        assert_eq!(
            pull(&Hand::default().cards, Some(&at("elsewhere")), false),
            Pull::Deal {
                next: None,
                skip: None,
            }
        );
    }

    /// What was put aside since the hand was asked for, by a verdict or a
    /// skip, deals no more until the next rank says, as it will, that it
    /// is out; the rest deal in the hand's order.
    #[test]
    fn what_was_put_aside_deals_no_more() {
        let hand = hand(vec![
            card("a", 4.0, CardKind::Waits),
            card("b", 3.0, CardKind::Waits),
            card("c", 2.0, CardKind::Waits),
        ]);
        let put = |key: &str| Aside {
            address: at(key),
            asked: 0,
        };
        let aside = [put("a"), put("c")];
        let dealt: Vec<&Address> = dealing(&hand, &aside).map(Card::address).collect();
        assert_eq!(dealt, [&at("b")]);
        assert_eq!(
            pull(dealing(&hand, &aside), Some(&at("b")), false),
            Pull::Only(hand.cards[1].clone()),
            "the card in view, all that is left, stays"
        );
    }
}
