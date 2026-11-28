//! The lamp and the chime: what says, away from the desk, that a card
//! waits. The lamp is lit while the card that presses
//! most, of those that may signal, is past the lamp's line; the chime
//! rings once for a card that crosses the chime's line.

use std::collections::BTreeSet;

use crate::Address;
use crate::curve::{CHIME_THRESHOLD, LAMP_THRESHOLD};
use crate::rank::{Card, Hand};

/// The cards above the chime's line as last heard, so a crossing rings
/// once.
#[derive(Debug, Default)]
pub struct Signals {
    /// `None` before the first hearing, which rings for nothing.
    above_chime: Option<BTreeSet<Address>>,
}

/// What one hearing of the hand comes to.
#[derive(Debug)]
pub struct Heard<'a> {
    /// The card that presses most of those that may signal.
    pub top: Option<&'a Card>,
    /// The card, of those that may signal, that crossed the chime's line
    /// since the last hearing; the one that presses most, when several did.
    pub crossed: Option<&'a Card>,
}

impl Heard<'_> {
    /// Whether the lamp is lit.
    pub fn lamp(&self) -> bool {
        self.top.is_some_and(|card| card.priority >= LAMP_THRESHOLD)
    }
}

impl Signals {
    /// Hears `hand`. `chime_hand` is the hand as if the window had not
    /// slept, which the chime's line is read on; `signals` says which
    /// cards may signal at all, such as none on the desk, nor the card in
    /// view. A card that crosses the line while it may not signal is
    /// still heard crossing, so it rings no later.
    pub fn hear<'a>(
        &mut self,
        hand: &'a Hand,
        chime_hand: &Hand,
        signals: impl Fn(&Card) -> bool,
    ) -> Heard<'a> {
        let signalling: Vec<&Card> = hand.cards.iter().filter(|card| signals(card)).collect();
        let above_chime: BTreeSet<Address> = chime_hand
            .cards
            .iter()
            .filter(|card| card.priority >= CHIME_THRESHOLD)
            .map(|card| card.address.clone())
            .collect();
        let crossed = self.above_chime.as_ref().and_then(|before| {
            signalling
                .iter()
                .copied()
                .filter(|card| above_chime.contains(&card.address))
                .filter(|card| !before.contains(&card.address))
                .max_by(|a, b| a.priority.total_cmp(&b.priority))
        });
        self.above_chime = Some(above_chime);
        Heard {
            top: signalling
                .into_iter()
                .max_by(|a, b| a.priority.total_cmp(&b.priority)),
            crossed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rank::CardKind;

    fn card(key: &str, priority: f64) -> Card {
        Card {
            address: Address::new("thread", key),
            title: key.to_owned(),
            context: String::new(),
            label: String::new(),
            kind: CardKind::Waits,
            priority,
            cursor: String::new(),
            seen: Default::default(),
            skipped: false,
        }
    }

    fn hand(cards: Vec<Card>) -> Hand {
        Hand {
            cards,
            next_change: None,
        }
    }

    fn everywhere(_: &Card) -> bool {
        true
    }

    /// The first hearing only learns what is above the line: a window that
    /// opens on old waiting rings nothing.
    #[test]
    fn the_first_hearing_rings_nothing() {
        let mut signals = Signals::default();
        let hand = hand(vec![card("a", CHIME_THRESHOLD + 1.0)]);
        let heard = signals.hear(&hand, &hand, everywhere);
        assert!(heard.crossed.is_none());
        assert!(heard.lamp());
    }

    /// A card rings once, when it crosses; heard again above the line it
    /// rings no more.
    #[test]
    fn a_card_rings_once_as_it_crosses() {
        let mut signals = Signals::default();
        let before = hand(vec![card("a", CHIME_THRESHOLD - 0.1)]);
        signals.hear(&before, &before, everywhere);
        let after = hand(vec![card("a", CHIME_THRESHOLD + 0.1)]);
        let heard = signals.hear(&after, &after, everywhere);
        assert_eq!(heard.crossed.map(|card| card.title.as_str()), Some("a"));
        let heard = signals.hear(&after, &after, everywhere);
        assert!(heard.crossed.is_none());
    }

    /// A card that crossed where it could not signal, such as in view, is
    /// heard crossing all the same and rings no later.
    #[test]
    fn a_crossing_in_view_never_rings() {
        let mut signals = Signals::default();
        let before = hand(vec![card("a", CHIME_THRESHOLD - 0.1)]);
        signals.hear(&before, &before, everywhere);
        let after = hand(vec![card("a", CHIME_THRESHOLD + 0.1)]);
        let heard = signals.hear(&after, &after, |_| false);
        assert!(heard.crossed.is_none());
        assert!(!heard.lamp(), "nothing may signal, so nothing lights");
        let heard = signals.hear(&after, &after, everywhere);
        assert!(heard.crossed.is_none());
        assert!(heard.lamp());
    }

    /// The chime's line is read on the hand as if the window had not
    /// slept: a card that pressed past it only by the night's sleep does
    /// not ring, while the lamp reads the hand as it is.
    #[test]
    fn the_chime_reads_the_hand_awake() {
        let mut signals = Signals::default();
        let before = hand(vec![card("a", 0.0)]);
        signals.hear(&before, &before, everywhere);
        let after = hand(vec![card("a", CHIME_THRESHOLD + 2.0)]);
        let awake = hand(vec![card("a", LAMP_THRESHOLD)]);
        let heard = signals.hear(&after, &awake, everywhere);
        assert!(heard.crossed.is_none());
        assert!(heard.lamp());
    }

    /// Of two cards crossing at once the one that presses most rings; the
    /// lamp stays dark below its line.
    #[test]
    fn the_card_that_presses_most_rings() {
        let mut signals = Signals::default();
        let quiet = hand(vec![card("a", 0.0), card("b", 0.0)]);
        let heard = signals.hear(&quiet, &quiet, everywhere);
        assert!(!heard.lamp());
        let loud = hand(vec![
            card("a", CHIME_THRESHOLD + 0.5),
            card("b", CHIME_THRESHOLD + 0.9),
        ]);
        let heard = signals.hear(&loud, &loud, everywhere);
        assert_eq!(heard.crossed.map(|card| card.title.as_str()), Some("b"));
    }
}
