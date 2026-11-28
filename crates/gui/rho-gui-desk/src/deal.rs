//! The deal, as arithmetic on the hand: which card a pull opens and what
//! it passes over. Nothing here draws or keeps anything; [`crate::system`]
//! holds the state and says what comes of it.

use jiff::Zoned;
use rho_dealer::rank::{Hand, Sources};
use rho_dealer::{Address, Card, Claim, Marks, Skips};

/// The hand right now, from every system's claims and what the user said.
pub(crate) fn rank(claims: &[Claim], marks: &Marks, skips: &Skips, now: &Zoned) -> Hand {
    rho_dealer::rank::rank(
        &Sources {
            claims,
            marks,
            skips,
        },
        now,
    )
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
    let held = in_view.and_then(|address| hand.cards.iter().find(|card| &card.address == address));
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
        Card {
            address: Address::new("thread", key),
            title: key.to_owned(),
            context: String::new(),
            label: String::new(),
            kind,
            priority,
            cursor: String::new(),
            seen: Seen::Whole,
            skipped,
        }
    }

    fn hand(cards: Vec<Card>) -> Hand {
        Hand {
            cards,
            next_change: None,
        }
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
}
