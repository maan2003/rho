//! The deal, as arithmetic on the hand: which card a pull opens, what it
//! passes over, and how heavy the pile on the desk is. Nothing here
//! draws or keeps anything; [`crate::system`] holds the state and says
//! what comes of it.

use jiff::Zoned;
use rho_dealer::rank::{CardKind, Hand, Sources};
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

/// How a slab of the pile is coloured: what kind of wait it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tone {
    /// Someone waits on the user.
    Waits,
    /// A push or fetch waits for the user's word.
    Approve,
    /// The work stopped.
    Failed,
    /// Cached from a host that is away: it counts, calmly.
    Away,
}

/// One card's share of the pile.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Slab {
    /// Pixels of the pile it takes: a card that has waited longer weighs
    /// more, so a heavy pile reads heavy before anything is counted.
    pub thickness: f32,
    pub tone: Tone,
}

/// What the desk shows of the hand: the waiting pile as mass, and how many
/// cards were passed over, which wait apart from it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Pile {
    /// Deal order, the top card first.
    pub slabs: Vec<Slab>,
    pub skipped: usize,
}

/// The thinnest a slab is drawn: a card that just came.
const THIN: f32 = 6.0;
/// The thickest: a card that has waited about a day or more.
const THICK: f32 = 22.0;

/// The pile of `hand`, with `away` saying which cards are cached from a
/// host that is away.
pub(crate) fn pile(hand: &Hand, away: impl Fn(&Address) -> bool) -> Pile {
    let mut pile = Pile::default();
    for card in &hand.cards {
        if card.skipped {
            pile.skipped += 1;
            continue;
        }
        let tone = match card.kind {
            CardKind::Approve(_) => Tone::Approve,
            CardKind::Stop("failed") => Tone::Failed,
            _ if away(&card.address) => Tone::Away,
            _ => Tone::Waits,
        };
        pile.slabs.push(Slab {
            thickness: thickness(card.priority),
            tone,
        });
    }
    pile
}

/// A waiting card's priority is its head start plus half a unit an hour
/// (`rho_dealer::curve`), and a bonus while the user just wrote in it.
/// The weight grows with the log of the hours, so a card a day old is
/// thick and a week-old one no thicker.
fn thickness(priority: f64) -> f32 {
    let hours = ((priority - rho_dealer::curve::AGENT_BLOCKED_HEAD_START) * 2.0).max(0.0);
    let grown = (1.0 + hours).ln() / (1.0 + 24.0_f64).ln();
    (THIN + (THICK - THIN) * grown.min(1.0) as f32).round()
}

#[cfg(test)]
mod tests {
    use rho_dealer::facts::Seen;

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

    /// Skipped cards wait apart and only count; a push and a failure carry
    /// their own tone, and a card from an away host is calm.
    #[test]
    fn the_pile_weighs_what_waits_and_counts_what_was_skipped() {
        let hand = hand(vec![
            card("push", 1.0, CardKind::Approve("push"), false),
            card("failed", 1.0, CardKind::Stop("failed"), false),
            card("stuck", 1.0, CardKind::Stop("stuck"), false),
            card("away", 1.0, CardKind::Waits, false),
            card("skipped", 9.0, CardKind::Waits, true),
        ]);
        let pile = pile(&hand, |address| *address == at("away"));
        assert_eq!(pile.skipped, 1);
        assert_eq!(
            pile.slabs.iter().map(|slab| slab.tone).collect::<Vec<_>>(),
            [Tone::Approve, Tone::Failed, Tone::Waits, Tone::Away]
        );
    }

    /// A card just come is thin, one a day old is as thick as a card gets,
    /// and waiting longer adds nothing: half a unit of priority is an hour.
    #[test]
    fn a_slab_thickens_with_the_hours_it_has_waited() {
        let head = rho_dealer::curve::AGENT_BLOCKED_HEAD_START;
        let hours = |hours: f64| thickness(head + hours / 2.0);
        assert_eq!(hours(0.0), THIN);
        assert!(hours(1.0) > THIN && hours(1.0) < hours(4.0));
        assert_eq!(hours(24.0), THICK);
        assert_eq!(hours(24.0 * 7.0), THICK);
        // A bonus for words the user just wrote never thins a card below
        // a new one.
        assert_eq!(thickness(head - 0.5), THIN);
    }
}
