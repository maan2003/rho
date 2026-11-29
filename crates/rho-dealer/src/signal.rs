//! The lamp and the chime: what says, away from the desk, that a card
//! waits. The lamp is lit while the card that presses
//! most, of those that may signal, is past the lamp's line; the chime
//! rings once for a card that crosses the chime's line.

use std::collections::HashSet;

use crate::Address;
use crate::curve::{CHIME_THRESHOLD, LAMP_THRESHOLD};
use crate::rank::{Card, Hand};

/// The cards above the chime's line as last heard, so a crossing rings
/// once.
#[derive(Debug, Default)]
pub struct Signals {
    /// `None` before the first hearing, which rings for nothing.
    above_chime: Option<HashSet<Address>>,
}

/// What one hearing of the hand comes to.
#[derive(Debug)]
pub struct Heard<'a> {
    /// Whether the lamp is lit: a card that may signal is past its line.
    pub lamp: bool,
    /// The card, of those that may signal, that crossed the chime's line
    /// since the last hearing; the one that presses most, when several did.
    pub crossed: Option<&'a Card>,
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
        // `signals` is asked only of the cards that could light the lamp
        // or ring, and the line is kept rather than drawn again: a hand
        // holds thousands, mostly above it hearing after hearing.
        let above = || {
            chime_hand
                .cards
                .iter()
                .filter(|card| card.priority >= CHIME_THRESHOLD)
                .map(Card::address)
        };
        let first = self.above_chime.is_none();
        let before = self.above_chime.get_or_insert_with(HashSet::new);
        let mut still = 0;
        let mut risen = HashSet::new();
        for address in above() {
            if before.contains(address) {
                still += 1;
            } else {
                risen.insert(address);
            }
        }
        // Most hearings, every card above the line was above it before.
        if still < before.len() {
            let above: HashSet<&Address> = above().collect();
            before.retain(|address| above.contains(address));
        }
        before.extend(risen.iter().map(|address| (*address).clone()));
        let crossed = if first || risen.is_empty() {
            None
        } else {
            hand.cards
                .iter()
                .filter(|card| risen.contains(card.address()))
                .filter(|card| signals(card))
                .max_by(|a, b| a.priority.total_cmp(&b.priority))
        };
        Heard {
            lamp: hand
                .cards
                .iter()
                .filter(|card| card.priority >= LAMP_THRESHOLD)
                .any(signals),
            crossed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Claim;
    use crate::curve::Curve;
    use crate::rank::CardKind;

    fn card(key: &str, priority: f64) -> Card {
        let now = jiff::Timestamp::UNIX_EPOCH;
        let mut claim = Claim::new(
            Address::new("thread", key),
            Curve::Waiting {
                head_start: 1.0,
                since: now,
            },
            CardKind::Waits,
            "",
        );
        claim.title = key.to_owned();
        Card::new(std::rc::Rc::new(claim), priority, now)
    }

    fn hand(cards: Vec<Card>) -> Hand {
        Hand {
            cards,
            next_change: None,
            ..Default::default()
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
        assert!(heard.lamp);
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
        assert_eq!(heard.crossed.map(|card| card.title()), Some("a"));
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
        assert!(!heard.lamp, "nothing may signal, so nothing lights");
        let heard = signals.hear(&after, &after, everywhere);
        assert!(heard.crossed.is_none());
        assert!(heard.lamp);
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
        assert!(heard.lamp);
    }

    /// Of two cards crossing at once the one that presses most rings; the
    /// lamp stays dark below its line.
    #[test]
    fn the_card_that_presses_most_rings() {
        let mut signals = Signals::default();
        let quiet = hand(vec![card("a", 0.0), card("b", 0.0)]);
        let heard = signals.hear(&quiet, &quiet, everywhere);
        assert!(!heard.lamp);
        let loud = hand(vec![
            card("a", CHIME_THRESHOLD + 0.5),
            card("b", CHIME_THRESHOLD + 0.9),
        ]);
        let heard = signals.hear(&loud, &loud, everywhere);
        assert_eq!(heard.crossed.map(|card| card.title()), Some("b"));
    }

    /// A card that fell back below the line, or left the hand, rings again
    /// when it next crosses, while one that stayed above rings no more.
    #[test]
    fn a_card_that_fell_back_rings_again_as_it_crosses_again() {
        let mut signals = Signals::default();
        let above = |key| card(key, CHIME_THRESHOLD + 0.1);
        let below = |key| card(key, CHIME_THRESHOLD - 0.1);
        let crossed = |signals: &mut Signals, cards: Vec<Card>| {
            let hand = hand(cards);
            let heard = signals.hear(&hand, &hand, everywhere);
            heard.crossed.map(|card| card.title().to_owned())
        };
        assert_eq!(
            crossed(&mut signals, vec![above("a"), above("b"), above("c")]),
            None
        );
        assert_eq!(crossed(&mut signals, vec![above("a"), below("b")]), None);
        assert_eq!(
            crossed(&mut signals, vec![above("a"), above("b"), above("c")]).as_deref(),
            Some("c")
        );
        assert_eq!(
            crossed(&mut signals, vec![above("a"), above("b"), above("c")]),
            None
        );
        assert_eq!(
            crossed(&mut signals, vec![above("a"), below("b"), above("c")]),
            None
        );
        assert_eq!(
            crossed(&mut signals, vec![above("a"), above("b"), above("c")]).as_deref(),
            Some("b")
        );
    }
}
