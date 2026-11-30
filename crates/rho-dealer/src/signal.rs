//! The lamp and the chime: what says, away from the desk, that a card
//! waits. The lamp is lit while the card that presses
//! most, of those that may signal, is past the lamp's line; the chime
//! rings once for a card that crosses the chime's line.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::sync::Arc;

use crate::curve::{CHIME_THRESHOLD, LAMP_THRESHOLD};
use crate::rank::{Card, Hand};
use crate::{Address, Claim};

/// The cards above the chime's line as last heard, so a crossing rings
/// once.
#[derive(Debug, Default)]
pub struct Signals {
    /// Each card above the line by the claim that names it, in the order
    /// of where the claims are in memory; `None` before the first hearing,
    /// which rings for nothing. Held, no other claim can be where one of
    /// these is, so the place is the claim.
    above_chime: Option<Vec<Arc<Claim>>>,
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
    /// Hears `hand`: the chime's line is read on each card's
    /// [`Card::awake_priority`]. `signals` says which cards may signal at
    /// all, such as none on the desk, nor the card in view. A card that
    /// crosses the line while it may not signal is still heard crossing,
    /// so it rings no later.
    pub fn hear<'a>(&mut self, hand: &'a Hand, signals: impl Fn(&Card) -> bool) -> Heard<'a> {
        // A hand holds thousands, mostly above the line hearing after
        // hearing and named by the claim they were last time. Those are
        // told by where their claims are, without reading the claims; only
        // a card whose claim is new is asked whether its address was above.
        let mut above: Vec<&Card> = hand
            .cards
            .iter()
            .filter(|card| card.awake_priority >= CHIME_THRESHOLD)
            .collect();
        above.sort_unstable_by_key(|card| Arc::as_ptr(card.named()));
        let first = self.above_chime.is_none();
        let before = self.above_chime.take().unwrap_or_default();
        // The claims still above move over as they are: in a hand of
        // thousands, a hearing where nothing crossed counts no references.
        let mut kept = Vec::with_capacity(above.len());
        let mut named_anew: Vec<&Card> = Vec::new();
        let mut gone = HashSet::new();
        let (mut now, mut then) = (above.iter().peekable(), before.into_iter().peekable());
        loop {
            match (now.peek(), then.peek()) {
                (Some(card), Some(claim)) => {
                    match Arc::as_ptr(card.named()).cmp(&Arc::as_ptr(claim)) {
                        Ordering::Equal => {
                            now.next();
                            kept.extend(then.next());
                        }
                        Ordering::Less => named_anew.extend(now.next()),
                        Ordering::Greater => {
                            gone.extend(then.next().map(|claim| claim.address.clone()));
                        }
                    }
                }
                (Some(_), None) => named_anew.extend(now.next()),
                (None, Some(_)) => gone.extend(then.next().map(|claim| claim.address.clone())),
                (None, None) => break,
            }
        }
        let risen: HashSet<&Address> = named_anew
            .iter()
            .map(|card| card.address())
            .filter(|address| !gone.contains(*address))
            .collect();
        if !named_anew.is_empty() {
            kept.extend(named_anew.iter().map(|card| Arc::clone(card.named())));
            kept.sort_unstable_by_key(Arc::as_ptr);
        }
        self.above_chime = Some(kept);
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
        Card::new(std::sync::Arc::new(claim), priority, now)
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
        let heard = signals.hear(&hand, everywhere);
        assert!(heard.crossed.is_none());
        assert!(heard.lamp);
    }

    /// A card rings once, when it crosses; heard again above the line it
    /// rings no more.
    #[test]
    fn a_card_rings_once_as_it_crosses() {
        let mut signals = Signals::default();
        let before = hand(vec![card("a", CHIME_THRESHOLD - 0.1)]);
        signals.hear(&before, everywhere);
        let after = hand(vec![card("a", CHIME_THRESHOLD + 0.1)]);
        let heard = signals.hear(&after, everywhere);
        assert_eq!(heard.crossed.map(|card| card.title()), Some("a"));
        let heard = signals.hear(&after, everywhere);
        assert!(heard.crossed.is_none());
    }

    /// A card that crossed where it could not signal, such as in view, is
    /// heard crossing all the same and rings no later.
    #[test]
    fn a_crossing_in_view_never_rings() {
        let mut signals = Signals::default();
        let before = hand(vec![card("a", CHIME_THRESHOLD - 0.1)]);
        signals.hear(&before, everywhere);
        let after = hand(vec![card("a", CHIME_THRESHOLD + 0.1)]);
        let heard = signals.hear(&after, |_| false);
        assert!(heard.crossed.is_none());
        assert!(!heard.lamp, "nothing may signal, so nothing lights");
        let heard = signals.hear(&after, everywhere);
        assert!(heard.crossed.is_none());
        assert!(heard.lamp);
    }

    /// The chime's line is read on the cards as if the window had not
    /// slept: a card that pressed past it only by the night's sleep does
    /// not ring, while the lamp reads the hand as it is.
    #[test]
    fn the_chime_reads_the_hand_awake() {
        let mut signals = Signals::default();
        let before = hand(vec![card("a", 0.0)]);
        signals.hear(&before, everywhere);
        let mut slept = card("a", CHIME_THRESHOLD + 2.0);
        slept.awake_priority = LAMP_THRESHOLD;
        let after = hand(vec![slept]);
        let heard = signals.hear(&after, everywhere);
        assert!(heard.crossed.is_none());
        assert!(heard.lamp);
    }

    /// Of two cards crossing at once the one that presses most rings; the
    /// lamp stays dark below its line.
    #[test]
    fn the_card_that_presses_most_rings() {
        let mut signals = Signals::default();
        let quiet = hand(vec![card("a", 0.0), card("b", 0.0)]);
        let heard = signals.hear(&quiet, everywhere);
        assert!(!heard.lamp);
        let loud = hand(vec![
            card("a", CHIME_THRESHOLD + 0.5),
            card("b", CHIME_THRESHOLD + 0.9),
        ]);
        let heard = signals.hear(&loud, everywhere);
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
            let heard = signals.hear(&hand, everywhere);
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

    proptest::proptest! {
        /// A card rings as it crosses, as if every address above the line
        /// were kept by its text: whether its claim is the one it was
        /// heard by or a new one, and whatever claim now lies where a
        /// dropped one was.
        #[test]
        fn a_crossing_is_heard_by_address_whatever_claim_names_it(
            hearings in proptest::collection::vec(
                proptest::collection::btree_map(0usize..6, (proptest::bool::ANY, proptest::bool::ANY), 0..6),
                1..12,
            ),
        ) {
            let now = jiff::Timestamp::UNIX_EPOCH;
            let mut signals = Signals::default();
            let mut named: std::collections::HashMap<usize, std::sync::Arc<Claim>> = Default::default();
            let mut was_above: Option<std::collections::BTreeSet<usize>> = None;
            for hearing in hearings {
                let mut cards = Vec::new();
                let mut above = std::collections::BTreeSet::new();
                for (&key, &(is_above, same_claim)) in &hearing {
                    let claim = match named.get(&key) {
                        Some(claim) if same_claim => claim.clone(),
                        _ => card(&key.to_string(), 0.0).named().clone(),
                    };
                    let priority = if is_above {
                        above.insert(key);
                        CHIME_THRESHOLD + 0.1 + key as f64 / 100.0
                    } else {
                        CHIME_THRESHOLD - 0.1
                    };
                    cards.push(Card::new(claim, priority, now));
                }
                // Only this hearing's claims are held here, so a dropped one's
                // place may be a new claim's.
                named = cards.iter().map(|card| (card.title().parse().unwrap(), card.named().clone())).collect();
                let hand = hand(cards);
                let heard = signals.hear(&hand, everywhere);
                let rings = was_above.as_ref().and_then(|before| above.difference(before).max().copied());
                proptest::prop_assert_eq!(heard.crossed.map(|card| card.title().parse::<usize>().unwrap()), rings);
                was_above = Some(above);
            }
        }
    }
}
