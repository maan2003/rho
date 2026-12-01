//! The Desk's rows: what waits in the hand, one line each, in the hand's
//! order. A row is the card's subject, its exception when it is one, its
//! thread's first label and how long it has waited. Seven rows show; the
//! rest are named in one more line.

use std::collections::HashSet;

use jiff::Timestamp;

use crate::Address;
use crate::rank::{Card, CardKind, Hand};

const WAITING_LIMIT: usize = 7;

/// One waiting row: what it is about, why it is an exception when it is
/// one, its label, and how long it has waited.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeskRow {
    pub subject: String,
    /// `failed`, `away`.
    pub tag: Option<Tag>,
    /// The first label the card's thread carries, as the window shows it:
    /// `:rho`, or `:rho@lab` while two hosts have a `rho`.
    pub label: Option<String>,
    /// `3.0h`, as the card's words say it.
    pub age: String,
    pub flash: Option<String>,
    pub card: Address,
}

/// A row's exception, in the colour of what it asks: a stop did not
/// finish, and an away host is calm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tag {
    pub words: String,
    pub tone: Tone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// `failed`.
    Stop,
    /// `quiet`.
    Away,
}

impl DeskRow {
    /// The words of its exception, when it has one.
    pub fn tag_words(&self) -> Option<&str> {
        self.tag.as_ref().map(|tag| tag.words.as_str())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeskRows {
    /// Every card in the hand.
    pub wait_count: usize,
    /// What a skip holds out of the hand, counted quietly beside it.
    pub skipped: usize,
    /// The rows shown, at most seven.
    pub waiting: Vec<DeskRow>,
    pub overflow: Option<WaitingOverflow>,
}

/// What the rows leave out: `and 4 more · :tide · :reef`, opening the
/// first card left out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaitingOverflow {
    pub first: Address,
    pub words: String,
}

impl DeskRows {
    /// Puts `rows` in the order `previous` showed them, new rows after:
    /// on a phone a row keeps its place under the thumb.
    pub fn keep_order(rows: &mut [DeskRow], previous: &[DeskRow]) {
        rows.sort_by_key(|row| {
            previous
                .iter()
                .position(|old| old.card == row.card)
                .unwrap_or(usize::MAX)
        });
    }
}

/// How long `card` has waited at `now`, as its words end: `3.0h` of
/// `waits · 3.0h`.
fn age_of(card: &Card, now: Timestamp) -> String {
    match card.kind() {
        CardKind::Other => String::new(),
        _ => card
            .label_at(now)
            .rsplit_once(" · ")
            .map_or_else(String::new, |(_, age)| age.to_owned()),
    }
}

/// Why a card is an exception rather than a plain wait: a stop. A card
/// cached from a host that is away says `away`.
fn tag_of(card: &Card, away: bool) -> Option<Tag> {
    let (words, tone) = match card.kind() {
        CardKind::Stop(word) => (word.to_owned(), Tone::Stop),
        CardKind::Waits | CardKind::Other if away => ("away".to_owned(), Tone::Away),
        CardKind::Waits | CardKind::Other => return None,
    };
    Some(Tag { words, tone })
}

/// A card's first label, as a row says it.
fn label_of(card: &Card) -> Option<String> {
    card.labels().first().map(|label| format!(":{label}"))
}

/// The Desk's rows for `hand`, each card its own row, with ages said as
/// of `now`.
pub fn desk_rows(
    hand: &Hand,
    now: Timestamp,
    flash_at: impl Fn(&Address) -> Option<String>,
    away: impl Fn(&Address) -> bool,
) -> DeskRows {
    let overflow = hand.cards.get(WAITING_LIMIT..).and_then(|hidden| {
        let first = hidden.first()?;
        let mut words = format!("and {} more", hidden.len());
        let mut labels = HashSet::new();
        for label in hidden.iter().filter_map(label_of) {
            if labels.insert(label.clone()) {
                words.push_str(" · ");
                words.push_str(&label);
            }
        }
        Some(WaitingOverflow {
            first: first.address().clone(),
            words,
        })
    });
    let waiting = hand
        .cards
        .iter()
        .take(WAITING_LIMIT)
        .map(|card| DeskRow {
            subject: card.title().to_owned(),
            tag: tag_of(card, away(card.address())),
            label: label_of(card),
            age: age_of(card, now),
            flash: flash_at(card.address()),
            card: card.address().clone(),
        })
        .collect();
    DeskRows {
        wait_count: hand.cards.len(),
        skipped: hand.skipped.len(),
        waiting,
        overflow,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Card;

    fn address(n: u32) -> Address {
        Address::new("thread", format!("t{n}"))
    }

    /// Card `n`, waiting `n` minutes.
    fn card(n: u32) -> Card {
        card_as(n, CardKind::Waits, i64::from(n))
    }

    /// When every test card is ranked.
    fn ranked_at() -> Timestamp {
        "2026-08-23T09:00:00Z".parse().unwrap()
    }

    /// Card `n` as `kind`, waiting `minutes`, its thread labelled `rho`
    /// and `flaky`.
    fn card_as(n: u32, kind: CardKind, minutes: i64) -> Card {
        card_at(n, kind, minutes, &["rho", "flaky"])
    }

    /// Card `n` as `kind`, waiting `minutes`, carrying `labels`.
    fn card_at(n: u32, kind: CardKind, minutes: i64, labels: &[&str]) -> Card {
        let now = ranked_at();
        let since = now - jiff::SignedDuration::from_mins(minutes);
        let mut claim = crate::Claim::new(
            address(n),
            crate::curve::Curve::Waiting {
                head_start: 1.0,
                since,
            },
            kind,
            format!("{n}/100"),
        );
        claim.title = format!("idea {n}");
        claim.context = "lab".into();
        claim.labels = labels.iter().map(|label| (*label).to_owned()).collect();
        Card::new(std::sync::Arc::new(claim), f64::from(n), now)
    }

    fn hand(cards: impl Into<Vec<Card>>) -> Hand {
        Hand {
            cards: cards.into(),
            next_change: None,
            ..Default::default()
        }
    }

    fn nowhere(_: &Address) -> bool {
        false
    }

    /// A row is the card's subject, its exception, its first label and
    /// how long it waited, each cell from its own part of the card: the
    /// age is the end of the card's words, never the words before it, and
    /// the label is never the card's context.
    #[test]
    fn a_row_takes_each_cell_from_its_own_part_of_the_card() {
        let waits = card_as(4, CardKind::Waits, 180);
        assert_eq!(waits.label(), "waits · 3.0h");
        let stop = card_at(5, CardKind::Stop("failed"), 12, &["tide@lab"]);
        let other = card_at(6, CardKind::Other, 9, &[]);
        let rows = desk_rows(
            &hand([card(7), waits, stop, other]),
            ranked_at(),
            |_| None,
            |at| *at == address(7),
        );
        let cells = rows
            .waiting
            .iter()
            .map(|row| {
                (
                    row.subject.as_str(),
                    row.tag_words(),
                    row.label.as_deref(),
                    row.age.as_str(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            cells,
            [
                // Cached from a host that is away.
                ("idea 7", Some("away"), Some(":rho"), "7m"),
                // A wait is no exception.
                ("idea 4", None, Some(":rho"), "3.0h"),
                ("idea 5", Some("failed"), Some(":tide@lab"), "12m"),
                // A card that is no wait says no age, and one with no
                // label says none.
                ("idea 6", None, None, ""),
            ]
        );
        // Each exception is in the colour of what it asks.
        let tones = rows
            .waiting
            .iter()
            .map(|row| row.tag.as_ref().map(|tag| tag.tone))
            .collect::<Vec<_>>();
        assert_eq!(tones, [Some(Tone::Away), None, Some(Tone::Stop), None]);
    }

    #[test]
    fn current_words_are_kept_for_the_phone_on_the_existing_card_only() {
        let hand = hand([7, 2].map(card));
        let with_flash = desk_rows(
            &hand,
            ranked_at(),
            |id| (*id == address(7)).then(|| "Running clock checks".into()),
            nowhere,
        );
        let without_flash = desk_rows(&hand, ranked_at(), |_| None, nowhere);
        assert_eq!(with_flash.wait_count, without_flash.wait_count);
        assert_eq!(with_flash.waiting[1], without_flash.waiting[1]);
        let row = &with_flash.waiting[0];
        assert_eq!(row.subject, without_flash.waiting[0].subject);
        assert_eq!(row.flash.as_deref(), Some("Running clock checks"));
        assert_eq!(row.tag, None, "current words are no exception");
    }

    /// Every card is its own row in the hand's order, stops of one label
    /// too, and the overflow counts the cards left out and names each of
    /// their labels once.
    #[test]
    fn rows_come_straight_from_the_hand_and_the_overflow_names_its_labels() {
        let numbers = [7, 94, 2, 71, 28, 16, 48, 44, 12, 9, 3];
        let labels = |n: u32| -> &'static [&'static str] {
            match n {
                44 | 3 => &["reef", "rho"],
                12 => &["tide@lab"],
                9 => &[],
                _ => &["rho"],
            }
        };
        let cards = numbers.map(|n| {
            let kind = if n % 2 == 0 {
                CardKind::Stop("failed")
            } else {
                CardKind::Waits
            };
            card_at(n, kind, i64::from(n), labels(n))
        });
        let rows = desk_rows(&hand(cards), ranked_at(), |_| None, nowhere);
        assert_eq!(rows.wait_count, 11);
        assert_eq!(
            rows.waiting
                .iter()
                .map(|row| (row.subject.as_str(), row.tag_words()))
                .collect::<Vec<_>>(),
            [
                ("idea 7", None),
                ("idea 94", Some("failed")),
                ("idea 2", Some("failed")),
                ("idea 71", None),
                ("idea 28", Some("failed")),
                ("idea 16", Some("failed")),
                ("idea 48", Some("failed")),
            ]
        );
        let overflow = rows.overflow.unwrap();
        assert_eq!(overflow.first, address(44));
        assert_eq!(overflow.words, "and 4 more · :reef · :tide@lab");
        let rows = desk_rows(&hand([card(1), card(2)]), ranked_at(), |_| None, nowhere);
        assert!(rows.overflow.is_none());
    }

    fn row(n: u32) -> DeskRow {
        DeskRow {
            subject: format!("row {n}"),
            tag: None,
            label: None,
            age: String::new(),
            flash: None,
            card: address(n),
        }
    }

    #[test]
    fn an_arrival_does_not_reorder_visible_rows() {
        let before = [row(5), row(9)];
        let mut fresh = [row(3), row(9), row(5), row(2)];
        DeskRows::keep_order(&mut fresh, &before);
        assert_eq!(
            fresh.map(|row| row.subject),
            ["row 5", "row 9", "row 3", "row 2"]
        );
    }

    /// A row says its card's age as of the desk's clock, not the rank's:
    /// the hand is not ranked again for an age to move on.
    #[test]
    fn a_row_says_its_age_as_of_now() {
        let hand = hand([card(7)]);
        let rows = desk_rows(&hand, ranked_at(), |_| None, nowhere);
        assert_eq!(rows.waiting[0].age, "7m");
        let later = ranked_at() + jiff::SignedDuration::from_mins(60);
        let rows = desk_rows(&hand, later, |_| None, nowhere);
        assert_eq!(rows.waiting[0].age, "1.1h");
    }
}
