//! The Desk's rows: what waits in the hand, one line each, in the hand's
//! order. A row is the card's subject, its exception when it is one, its
//! project and how long it has waited; a project's stops share one row.
//! Seven rows show; the rest are named in one more line.

use std::collections::{HashMap, HashSet};

use jiff::Timestamp;

use crate::Address;
use crate::rank::{Card, CardKind, Hand};

const WAITING_LIMIT: usize = 7;
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum DeskKey {
    Waiting(Address),
    /// A project's stops, by the project's name.
    Stops(String),
}

/// One waiting row: what it is about, why it is an exception when it is
/// one, where it is, and how long it has waited.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeskRow {
    pub key: DeskKey,
    pub subject: String,
    /// `approve push`, `3 stopped`, `away`.
    pub tag: Option<Tag>,
    pub project: String,
    /// `3.0h`, as the card's words say it.
    pub age: String,
    pub flash: Option<String>,
    pub card: Address,
}

/// A row's exception, in the colour of what it asks: a push to approve
/// asks for the user, a stop did not finish, and an away host is calm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tag {
    pub words: String,
    pub tone: Tone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// `attention`.
    Approve,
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

/// What the rows leave out: `and 4 more · tide · reef`, opening the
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
                .position(|old| old.key == row.key)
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

/// Why a card is an exception rather than a plain wait: a push to approve
/// or a stop. A card cached from a host that is away says `away`.
fn tag_of(card: &Card, away: bool) -> Option<Tag> {
    let (words, tone) = match card.kind() {
        CardKind::Approve(what) => (format!("approve {what}"), Tone::Approve),
        CardKind::Stop(word) => (word.to_owned(), Tone::Stop),
        CardKind::Waits | CardKind::Due | CardKind::Other if away => {
            ("away".to_owned(), Tone::Away)
        }
        CardKind::Waits | CardKind::Due | CardKind::Other => return None,
    };
    Some(Tag { words, tone })
}

/// A row's cards: the first, and how many more a project's stops add.
struct Group<'a> {
    card: &'a Card,
    project: Option<String>,
    count: usize,
    /// Whether the stops say different words.
    mixed: bool,
}

/// The Desk's rows for `hand`. A row says its card's context, which
/// names the card's project when it is in one. `project_of` names the
/// project a stop is in, as the window calls it (`tide`, or `tide@lab`
/// when two hosts have one): a project's stops share one row under that
/// name. Ages are said as of `now`.
pub fn desk_rows(
    hand: &Hand,
    now: Timestamp,
    project_of: impl Fn(&Card) -> Option<String>,
    flash_at: impl Fn(&Address) -> Option<String>,
    away: impl Fn(&Address) -> bool,
) -> DeskRows {
    // A project's stops occupy its first stop's place. Every pinging mail
    // remains a row, even when another came from the same project. Only
    // the rows shown are made; the rest give the overflow its projects.
    let mut groups: Vec<Group> = Vec::new();
    let mut stops = HashMap::new();
    for card in &hand.cards {
        // A card's context names its project when it is in one; only a
        // stop asks which project that is, to share its row.
        let project = match card.kind() {
            CardKind::Stop(_) => project_of(card),
            _ => None,
        };
        if let (CardKind::Stop(word), Some(project)) = (card.kind(), &project) {
            if let Some(&index) = stops.get(project) {
                let group: &mut Group = &mut groups[index];
                group.count += 1;
                group.mixed |= group.card.kind() != CardKind::Stop(word);
                continue;
            }
            stops.insert(project.clone(), groups.len());
        }
        groups.push(Group {
            card,
            project,
            count: 1,
            mixed: false,
        });
    }
    let overflow = groups.get(WAITING_LIMIT..).and_then(|hidden| {
        let first = hidden.first()?;
        let total: usize = hidden.iter().map(|group| group.count).sum();
        let mut words = format!("and {total} more");
        let mut projects = HashSet::new();
        for group in hidden {
            let project = group.project.as_deref().unwrap_or(group.card.context());
            if !project.is_empty() && projects.insert(project) {
                words.push_str(" · ");
                words.push_str(project);
            }
        }
        Some(WaitingOverflow {
            first: first.card.address().clone(),
            words,
        })
    });
    let waiting = groups
        .into_iter()
        .take(WAITING_LIMIT)
        .map(
            |Group {
                 card,
                 project,
                 count,
                 mixed,
             }| {
                let key = match (card.kind(), &project) {
                    (CardKind::Stop(_), Some(project)) => DeskKey::Stops(project.clone()),
                    _ => DeskKey::Waiting(card.address().clone()),
                };
                let project = project.unwrap_or_else(|| card.context().to_owned());
                let mut row = DeskRow {
                    key,
                    subject: card.title().to_owned(),
                    tag: tag_of(card, away(card.address())),
                    project,
                    age: age_of(card, now),
                    flash: flash_at(card.address()),
                    card: card.address().clone(),
                };
                // A project's repeated stops are one row about the project.
                if let CardKind::Stop(reason) = card.kind()
                    && count > 1
                {
                    row.subject = std::mem::take(&mut row.project);
                    let reason = if mixed { "stops" } else { reason };
                    row.tag = Some(Tag {
                        words: format!("{count} {reason}"),
                        tone: Tone::Stop,
                    });
                    row.flash = None;
                }
                row
            },
        )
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

    /// Card `n` as `kind`, waiting `minutes`, in no project.
    fn card_as(n: u32, kind: CardKind, minutes: i64) -> Card {
        card_at(n, kind, minutes, "unformatted channel")
    }

    /// Card `n` as `kind`, waiting `minutes`, where `context` says.
    fn card_at(n: u32, kind: CardKind, minutes: i64, context: &str) -> Card {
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
        claim.context = context.into();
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

    /// A row is the card's subject, its exception, its project and how
    /// long it waited, each cell from its own part of the card: the age is
    /// the end of the card's words, never the words before it.
    #[test]
    fn a_row_takes_each_cell_from_its_own_part_of_the_card() {
        let push = card_as(4, CardKind::Approve("push"), 180);
        assert_eq!(push.label(), "approve push · 3.0h");
        let stop = card_as(5, CardKind::Stop("failed"), 12);
        let other = card_as(6, CardKind::Other, 9);
        let rows = desk_rows(
            &hand([card(7), push, stop, other]),
            ranked_at(),
            |_| None,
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
                    row.project.as_str(),
                    row.age.as_str(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            cells,
            [
                // Cached from a host that is away.
                ("idea 7", Some("away"), "unformatted channel", "7m"),
                (
                    "idea 4",
                    Some("approve push"),
                    "unformatted channel",
                    "3.0h"
                ),
                ("idea 5", Some("failed"), "unformatted channel", "12m"),
                // A card that is no wait says no age.
                ("idea 6", None, "unformatted channel", ""),
            ]
        );
        // Each exception is in the colour of what it asks.
        let tones = rows
            .waiting
            .iter()
            .map(|row| row.tag.as_ref().map(|tag| tag.tone))
            .collect::<Vec<_>>();
        assert_eq!(
            tones,
            [
                Some(Tone::Away),
                Some(Tone::Approve),
                Some(Tone::Stop),
                None
            ]
        );
    }

    #[test]
    fn current_words_are_kept_for_the_phone_on_the_existing_card_only() {
        let hand = hand([7, 2].map(card));
        let with_flash = desk_rows(
            &hand,
            ranked_at(),
            |_| None,
            |id| (*id == address(7)).then(|| "Running clock checks".into()),
            nowhere,
        );
        let without_flash = desk_rows(&hand, ranked_at(), |_| None, |_| None, nowhere);
        assert_eq!(with_flash.wait_count, without_flash.wait_count);
        assert_eq!(with_flash.waiting[1], without_flash.waiting[1]);
        let row = &with_flash.waiting[0];
        assert_eq!(row.subject, without_flash.waiting[0].subject);
        assert_eq!(row.flash.as_deref(), Some("Running clock checks"));
        assert_eq!(row.tag, None, "current words are no exception");
    }

    #[test]
    fn waiting_comes_straight_from_the_hand_with_the_full_count() {
        // Ranking a second time by priority, subject, or project yields
        // different orders. Counting the displayed rows would say seven.
        let hand = hand(
            [7, 94, 2, 71, 28, 16, 48, 44, 12]
                .map(|n| card_at(n, CardKind::Waits, i64::from(n), "shoal@lab")),
        );
        let rows = desk_rows(
            &hand,
            ranked_at(),
            |_| Some("shoal@lab".into()),
            |_| None,
            nowhere,
        );
        assert_eq!(rows.wait_count, 9);
        assert_eq!(
            rows.waiting
                .iter()
                .map(|row| row.subject.as_str())
                .collect::<Vec<_>>(),
            [
                "idea 7", "idea 94", "idea 2", "idea 71", "idea 28", "idea 16", "idea 48"
            ]
        );
        assert_eq!(rows.waiting[1].project, "shoal@lab");
        assert_eq!(rows.waiting[1].card, address(94));
    }

    #[test]
    fn folding_preserves_the_first_card_and_reports_hidden_cards_not_groups() {
        let numbers = [7, 85, 2, 71, 28, 25, 48, 44, 12, 16, 9, 1, 3, 11];
        let context = |n: u32| match n {
            7 | 2 | 85 => "reef@lab",
            44 | 16 | 9 => "shoal@lab",
            3 | 11 => "clock@lab",
            _ => "unformatted channel",
        };
        let mut cards = numbers.map(|n| card_at(n, CardKind::Waits, i64::from(n), context(n)));
        for index in [0, 2, 7, 9, 12, 13] {
            let n = numbers[index];
            cards[index] = card_at(n, CardKind::Stop("failed"), index as i64, context(n));
        }
        cards[10] = card_at(
            numbers[10],
            CardKind::Stop("stuck"),
            1,
            context(numbers[10]),
        );
        cards[8] = card_at(numbers[8], CardKind::Waits, 6, context(numbers[8]));
        let hand = hand(cards);
        let project = |card: &Card| {
            (card.context() != "unformatted channel").then(|| card.context().to_owned())
        };
        let rows = desk_rows(&hand, ranked_at(), project, |_| None, nowhere);
        assert_eq!(rows.wait_count, 14);
        assert_eq!(rows.waiting[0].subject, "reef@lab");
        assert_eq!(rows.waiting[0].tag_words(), Some("2 failed"));
        assert_eq!(rows.waiting[0].card, address(7));
        assert_eq!(rows.waiting[1].card, address(85));
        assert_eq!(rows.waiting[1].project, "reef@lab");
        assert_eq!(rows.waiting[6].card, address(44));
        assert_eq!(rows.waiting[6].tag_words(), Some("3 stops"));
        let overflow = rows.overflow.unwrap();
        assert_eq!(overflow.first, address(12));
        assert_eq!(
            overflow.words,
            "and 4 more · unformatted channel · clock@lab"
        );
        let afterwards = Hand {
            cards: hand
                .cards
                .into_iter()
                .filter(|card| *card.address() != address(7))
                .collect(),
            next_change: None,
            ..Default::default()
        };
        let rows = desk_rows(&afterwards, ranked_at(), project, |_| None, nowhere);
        assert_eq!(rows.waiting[1].card, address(2));
        assert_eq!(rows.waiting[1].subject, "idea 2");
    }

    #[test]
    fn two_results_from_one_project_keep_their_subjects_and_name_hidden_cards() {
        let numbers = [7, 85, 2, 71, 28, 25, 48, 44, 12, 16];
        let mut cards = numbers.map(|n| card_at(n, CardKind::Waits, i64::from(n), "clock@lab"));
        for index in 8..cards.len() {
            cards[index] = card_at(numbers[index], CardKind::Waits, 0, "clock@lab");
        }
        let hand = hand(cards);
        let project = |_: &Card| Some("clock@lab".into());
        let rows = desk_rows(&hand, ranked_at(), project, |_| None, nowhere);
        assert_eq!(rows.waiting[0].subject, "idea 7");
        assert_eq!(rows.waiting[1].subject, "idea 85");
        let overflow = rows.overflow.unwrap();
        assert_eq!(overflow.first, address(44));
        assert_eq!(overflow.words, "and 3 more · clock@lab");

        let hand = Hand {
            cards: hand.cards[8..].into(),
            next_change: None,
            ..Default::default()
        };
        let rows = desk_rows(&hand, ranked_at(), project, |_| None, nowhere);
        assert_eq!(
            rows.waiting
                .iter()
                .map(|row| row.subject.as_str())
                .collect::<Vec<_>>(),
            ["idea 12", "idea 16"]
        );
        assert!(rows.overflow.is_none());
    }

    fn row(n: u32, project: &str, age: &str) -> DeskRow {
        DeskRow {
            key: DeskKey::Waiting(address(n)),
            subject: format!("row {n}"),
            tag: None,
            project: project.into(),
            age: age.into(),
            flash: None,
            card: address(n),
        }
    }

    #[test]
    fn an_arrival_does_not_reorder_visible_rows() {
        let before = [row(5, "lab", ""), row(9, "lab", "")];
        let mut fresh = [
            row(3, "lab", ""),
            row(9, "lab", ""),
            row(5, "lab", ""),
            row(2, "lab", ""),
        ];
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
        let rows = desk_rows(&hand, ranked_at(), |_| None, |_| None, nowhere);
        assert_eq!(rows.waiting[0].age, "7m");
        let later = ranked_at() + jiff::SignedDuration::from_mins(60);
        let rows = desk_rows(&hand, later, |_| None, |_| None, nowhere);
        assert_eq!(rows.waiting[0].age, "1.1h");
    }

    /// Only a stop asks which project it is in; every other row says its
    /// card's context, so a hand of thousands asks a handful.
    #[test]
    fn only_a_stop_asks_its_project() {
        let asked = std::cell::Cell::new(0);
        let hand = hand([
            card(1),
            card_at(2, CardKind::Stop("failed"), 2, "reef@lab"),
            card(3),
            card_at(4, CardKind::Approve("push"), 4, "reef@lab"),
        ]);
        let rows = desk_rows(
            &hand,
            ranked_at(),
            |card| {
                asked.set(asked.get() + 1);
                Some(card.context().to_owned())
            },
            |_| None,
            nowhere,
        );
        assert_eq!(asked.get(), 1);
        assert_eq!(rows.waiting[3].project, "reef@lab");
    }
}
