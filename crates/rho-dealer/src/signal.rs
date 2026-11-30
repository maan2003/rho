//! The chime: what says, away from the desk, that a live card came. A
//! card is live while the user is in its conversation, or just after a
//! reminder came due ([`crate::curve::LIVE_WINDOW`]); live cards deal
//! first, the newest first, so the chime rings once for each new arrival
//! and `space-j` then deals what chimed. Waiting that is not live never
//! rings: a backlog grows quietly behind the deal.

use std::collections::HashSet;

use jiff::Timestamp;

use crate::Address;
use crate::rank::{Card, Hand};

/// The live arrivals as last heard, so each rings once.
#[derive(Debug, Default)]
pub struct Signals {
    /// Each live card by its address and its newest arrival; `None`
    /// before the first hearing, which rings for nothing.
    live: Option<HashSet<(Address, Timestamp)>>,
}

impl Signals {
    /// Hears `hand`, and says which card the chime rings for: the first in
    /// deal order of the live cards that arrived since the last hearing
    /// and may signal. `signals` says which may at all, such as none on
    /// the desk, nor the card in view. A card that arrives while it may
    /// not signal is still heard arriving, so it rings no later.
    pub fn hear<'a>(
        &mut self,
        hand: &'a Hand,
        signals: impl Fn(&Card) -> bool,
    ) -> Option<&'a Card> {
        // Live cards deal first: the rest of a hand of thousands is not
        // read.
        let live = hand.cards.iter().take_while(|card| card.live);
        let now: HashSet<(Address, Timestamp)> = live
            .clone()
            .map(|card| (card.address().clone(), card.latest()))
            .collect();
        let before = self.live.replace(now)?;
        live.filter(|card| !before.contains(&(card.address().clone(), card.latest())))
            .find(|card| signals(card))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use jiff::SignedDuration;

    use super::*;
    use crate::Claim;
    use crate::curve::Curve;
    use crate::rank::CardKind;

    fn at(minute: i64) -> Timestamp {
        Timestamp::UNIX_EPOCH + SignedDuration::from_mins(minute)
    }

    /// A card for thread `key` whose newest came at `minute`, live or not.
    fn card(key: &str, minute: i64, live: bool) -> Card {
        let mut claim = Claim::new(
            Address::new("thread", key),
            Curve::Waiting {
                head_start: 1.0,
                since: at(0),
            },
            CardKind::Waits,
            "",
        );
        claim.title = key.to_owned();
        claim.latest = at(minute);
        let mut card = Card::new(Arc::new(claim), 1.0, at(minute));
        card.live = live;
        card
    }

    fn hand(cards: Vec<Card>) -> Hand {
        Hand::of(cards, None)
    }

    fn everywhere(_: &Card) -> bool {
        true
    }

    fn rings(signals: &mut Signals, cards: Vec<Card>) -> Option<String> {
        let hand = hand(cards);
        signals
            .hear(&hand, everywhere)
            .map(|card| card.title().to_owned())
    }

    /// The first hearing only learns what is live: a window that opens on
    /// live cards rings nothing.
    #[test]
    fn the_first_hearing_rings_nothing() {
        let mut signals = Signals::default();
        assert_eq!(rings(&mut signals, vec![card("a", 1, true)]), None);
    }

    /// A live card rings as it arrives, once; a newer message in it is a
    /// new arrival and rings again.
    #[test]
    fn each_live_arrival_rings_once() {
        let mut signals = Signals::default();
        rings(&mut signals, vec![]);
        assert_eq!(
            rings(&mut signals, vec![card("a", 1, true)]).as_deref(),
            Some("a")
        );
        assert_eq!(rings(&mut signals, vec![card("a", 1, true)]), None);
        assert_eq!(
            rings(&mut signals, vec![card("a", 2, true)]).as_deref(),
            Some("a")
        );
    }

    /// Waiting that is not live never rings, however long it waits: there
    /// is no cold chime.
    #[test]
    fn a_card_that_is_not_live_never_rings() {
        let mut signals = Signals::default();
        rings(&mut signals, vec![]);
        assert_eq!(rings(&mut signals, vec![card("old", 1, false)]), None);
        assert_eq!(rings(&mut signals, vec![card("old", 1, false)]), None);
    }

    /// A card that arrived where it could not signal, such as in view, is
    /// heard arriving all the same and rings no later.
    #[test]
    fn an_arrival_in_view_never_rings() {
        let mut signals = Signals::default();
        rings(&mut signals, vec![]);
        let hand = hand(vec![card("a", 1, true)]);
        assert!(signals.hear(&hand, |_| false).is_none());
        assert!(signals.hear(&hand, everywhere).is_none());
    }

    /// Of two arrivals the one that deals first rings, so `space-j` after
    /// the chime deals what rang; one that may not signal gives way to the
    /// next.
    #[test]
    fn the_arrival_that_deals_first_rings() {
        let mut signals = Signals::default();
        rings(&mut signals, vec![]);
        let hand = hand(vec![card("b", 3, true), card("a", 2, true)]);
        assert_eq!(signals.hear(&hand, everywhere).map(Card::title), Some("b"),);
        let mut signals = Signals::default();
        rings(&mut signals, vec![]);
        assert_eq!(
            signals
                .hear(&hand, |card| card.title() != "b")
                .map(Card::title),
            Some("a"),
        );
    }

    /// A card that stopped being live, or left the hand, rings again when
    /// it next arrives live.
    #[test]
    fn a_card_that_comes_back_live_rings_again() {
        let mut signals = Signals::default();
        rings(&mut signals, vec![card("a", 1, true)]);
        assert_eq!(rings(&mut signals, vec![]), None);
        assert_eq!(
            rings(&mut signals, vec![card("a", 1, true)]).as_deref(),
            Some("a")
        );
    }
}
