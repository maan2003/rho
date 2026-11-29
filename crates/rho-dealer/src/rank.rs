//! The hand: every address that wants the user, ranked, read off what the
//! sources claim and what the user said about them.
//!
//! [`rank`] is the whole algorithm. A source hands it [`Claim`]s: for each
//! thing of its own that wants the user, where that stands in time and how
//! it presses. The dealer holds back what the user snoozed or muted, and
//! works each card out from scratch; nothing it decides is kept between calls.
//! What a source must claim for each of its cases is that source's own test;
//! the cases the dealer itself must meet are in `cases.md`, and each has a test
//! under its name.

use std::borrow::Borrow;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};

use jiff::{Timestamp, Zoned};

use crate::address::Address;
use crate::curve::{self, Curve};
use crate::facts::Seen;
use crate::marks::Marks;

/// What is waiting, independent of the words in which it appears.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardKind {
    Waits,
    Stop(&'static str),
    /// Something staged that runs only on the user's word, such as a
    /// `push` or a `fetch`.
    Approve(&'static str),
    /// A reminder the user set on a note came due.
    Due,
    Other,
}

impl CardKind {
    fn words(self) -> String {
        match self {
            Self::Waits => "waits · {age}".to_owned(),
            Self::Stop(word) => format!("{word} · {{age}}"),
            Self::Approve(what) => format!("approve {what} · {{age}}"),
            Self::Due => "due · {age}".to_owned(),
            Self::Other => String::new(), // Deadlines supply their own words.
        }
    }
}

/// One thing a source says wants the user.
#[derive(Clone, Debug, PartialEq)]
pub struct Claim {
    pub address: Address,
    /// What the card is called, and where it is: `context › title`.
    pub title: String,
    pub context: String,
    pub curve: Curve,
    pub kind: CardKind,
    /// Where the source stands: a skip holds on to it, and the source
    /// moving past it voids the skip.
    pub cursor: String,
    /// What the user would have seen when dealing this claim.
    pub seen: Seen,
    /// When the user last wrote to it: having just written adds to its
    /// card, less by the minute ([`crate::curve::recency_bonus`]).
    pub spoke: Option<Timestamp>,
    /// A reply this soon after the user's own words comes through a
    /// snooze said before them (Z4).
    pub breaks_snooze_set_by: Option<Timestamp>,
}

impl Claim {
    pub fn new(address: Address, curve: Curve, kind: CardKind, cursor: impl Into<String>) -> Self {
        Self {
            address,
            title: String::new(),
            context: String::new(),
            curve,
            kind,
            cursor: cursor.into(),
            seen: Seen::Whole,
            spoke: None,
            breaks_snooze_set_by: None,
        }
    }
}

/// An address wanting the user, ranked.
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub address: Address,
    pub title: String,
    pub context: String,
    pub label: String,
    pub kind: CardKind,
    pub priority: f64,
    /// Where the source stood: a skip holds on to it, and the source
    /// moving past it voids the skip.
    pub cursor: String,
    /// What was visible at this ranking, captured when the card opens.
    pub seen: Seen,
    /// Passed over this sitting: behind every card that was not, until its
    /// source moves or the skip runs out.
    pub skipped: bool,
}

impl Card {
    /// What the card is called on one line: where it is and what it is
    /// about, or only what it is about.
    pub fn heading(&self) -> String {
        let title = self.title.lines().next().unwrap_or_default();
        match (self.context.is_empty(), title.is_empty()) {
            (true, _) => title.to_owned(),
            (false, true) => self.context.clone(),
            (false, false) => format!("{} › {title}", self.context),
        }
    }
}

/// Every card, in deal order, and when the hand
/// next changes with nobody touching anything.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hand {
    pub cards: Vec<Card>,
    pub next_change: Option<Timestamp>,
}

impl Hand {
    /// The card a pull deals: the top one that is not already in view.
    pub fn top(&self, exclude: Option<&Address>) -> Option<&Card> {
        self.cards
            .iter()
            .find(|card| exclude != Some(&card.address))
    }
}

/// Everything one deal weighed, for the journal: every address that came
/// up, what became of it, and what it was weighed from. Free-form text,
/// for reading back a bad deal, never for deciding anything.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Trace {
    pub nodes: BTreeMap<Address, Weighed>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Weighed {
    pub outcome: String,
    pub inputs: Vec<(&'static str, String)>,
    pub parts: Vec<String>,
}

impl Trace {
    /// What a source weighed on the way to a claim, or to none.
    pub fn input(&mut self, address: &Address, key: &'static str, value: String) {
        self.nodes
            .entry(address.clone())
            .or_default()
            .inputs
            .push((key, value));
    }

    pub fn outcome(&mut self, address: &Address, outcome: String) {
        self.nodes.entry(address.clone()).or_default().outcome = outcome;
    }
}

/// Everything [`rank`] reads. The claims are owned or shared
/// (`Rc<Claim>`), as their source keeps them.
pub struct Sources<'a, C = Claim> {
    pub claims: &'a [C],
    pub marks: &'a Marks,
    pub skips: &'a Skips,
}

#[derive(Clone, Debug)]
struct Skip {
    at: Timestamp,
    cursor: String,
}

/// The cards the user passed over, in memory only: a skip is about this
/// sitting, not something to remember.
#[derive(Default)]
pub struct Skips {
    skips: HashMap<Address, Skip>,
}

impl Skips {
    pub fn skip(&mut self, address: Address, cursor: String, now: Timestamp) {
        self.skips.insert(address, Skip { at: now, cursor });
    }

    pub fn clear(&mut self, address: &Address) -> bool {
        self.skips.remove(address).is_some()
    }

    pub fn contains(&self, address: &Address) -> bool {
        self.skips.contains_key(address)
    }

    /// Whether a skip still holds the address, given where its source
    /// stands now: when it was skipped and when the skip runs out.
    fn held(
        &self,
        address: &Address,
        cursor: &str,
        now: Timestamp,
    ) -> Option<(Timestamp, Timestamp)> {
        let skip = self.skips.get(address)?;
        let gone = skip.at + curve::SKIP_HOLD;
        (skip.cursor == cursor && now < gone).then_some((skip.at, gone))
    }
}

/// One reason an address wants the user, as weighed.
struct Part<'a> {
    curve: Curve,
    kind: CardKind,
    cursor: &'a str,
    seen: Seen,
    spoke: Option<Timestamp>,
    breaks_snooze_set_by: Option<Timestamp>,
}

impl<'a> Part<'a> {
    fn claimed(claim: &'a Claim) -> Self {
        Self {
            curve: claim.curve,
            kind: claim.kind,
            cursor: &claim.cursor,
            seen: claim.seen,
            spoke: claim.spoke,
            breaks_snooze_set_by: claim.breaks_snooze_set_by,
        }
    }

    /// What the user having written to it adds at `at`.
    fn bonus(&self, at: Timestamp) -> f64 {
        self.spoke
            .map_or(0.0, |spoke| crate::curve::recency_bonus(spoke, at))
    }
}

/// The hand right now.
pub fn rank<C: Borrow<Claim>>(sources: &Sources<'_, C>, now: &Zoned) -> Hand {
    rank_into(sources, now, None)
}

/// [`rank`], with everything it weighed, added to what the sources wrote
/// into `trace` on their way to their claims.
pub fn rank_traced<C: Borrow<Claim>>(
    sources: &Sources<'_, C>,
    now: &Zoned,
    mut trace: Trace,
) -> (Hand, Trace) {
    let hand = rank_into(sources, now, Some(&mut trace));
    (hand, trace)
}

fn rank_into<C: Borrow<Claim>>(
    sources: &Sources<'_, C>,
    now: &Zoned,
    mut trace: Option<&mut Trace>,
) -> Hand {
    let at = now.timestamp();
    let marks = sources.marks;
    // Each address's parts, and the first claim's names for it.
    let mut parts: HashMap<&Address, (&Claim, Vec<Part<'_>>)> =
        HashMap::with_capacity(sources.claims.len());
    for claim in sources.claims.iter().map(Borrow::borrow) {
        parts
            .entry(&claim.address)
            .or_insert_with(|| (claim, Vec::with_capacity(1)))
            .1
            .push(Part::claimed(claim));
    }

    // One card per address (X1): what the user said about it decides
    // whether it shows, and its strongest part is the card.
    let mut steps = Vec::new();
    let mut cards = Vec::new();
    for (address, (named, mut address_parts)) in parts {
        let held = marks.get(address);
        if let Some(trace) = trace.as_deref_mut() {
            let facts = &held.facts;
            let recent = facts.len().saturating_sub(12);
            for entry in &facts[recent..] {
                trace.input(address, "fact", format!("{} {:?}", entry.at, entry.fact));
            }
            let weighed = trace.nodes.entry((*address).clone()).or_default();
            weighed.parts = address_parts
                .iter()
                .map(|part| {
                    format!(
                        "{:?} {:?} priority {:.3} bonus {:.3} cursor {} breaks_snooze_set_by {:?}",
                        part.kind,
                        part.curve,
                        part.curve.priority(at),
                        part.bonus(at),
                        part.cursor,
                        part.breaks_snooze_set_by,
                    )
                })
                .collect();
        }
        if held.deleted || held.facts().muted() {
            if let Some(trace) = trace.as_deref_mut() {
                let why = if held.deleted { "deleted" } else { "muted" };
                trace.outcome(address, format!("no card: {why}"));
            }
            continue;
        }
        let snooze = held.facts().snooze();
        // Z1, and Z4's way through.
        if let Some(snooze) = snooze.as_ref().filter(|snooze| at < snooze.until) {
            steps.push(snooze.until);
            let set = snooze.set.timestamp();
            address_parts
                .retain(|part| part.breaks_snooze_set_by.is_some_and(|spoke| set <= spoke));
            if address_parts.is_empty() {
                if let Some(trace) = trace.as_deref_mut() {
                    trace.outcome(
                        address,
                        format!(
                            "no card: snoozed until {} (said {})",
                            snooze.until, snooze.set
                        ),
                    );
                }
                continue;
            }
        }
        // Z2: an address back from a snooze counts from the snooze's end.
        if let Some(snooze) = snooze.as_ref().filter(|snooze| snooze.until <= at) {
            for part in &mut address_parts {
                match &mut part.curve {
                    Curve::Waiting { since, .. } if *since < snooze.until => {
                        *since = snooze.until;
                    }
                    _ => {}
                }
            }
        }
        for part in &address_parts {
            steps.extend(part.curve.steps());
        }
        let Some((part, priority)) = address_parts
            .iter()
            .map(|part| (part, part.curve.priority(at) + part.bonus(at)))
            // A deadline not yet in view has no pressure at all.
            .filter(|(_, priority)| *priority > f64::NEG_INFINITY)
            .max_by(|a, b| a.1.total_cmp(&b.1))
        else {
            if let Some(trace) = trace.as_deref_mut() {
                trace.outcome(address, "no card: a deadline not yet in view".to_owned());
            }
            continue;
        };
        let skip = sources.skips.held(address, part.cursor, at);
        if let Some(trace) = trace.as_deref_mut() {
            let snooze = snooze.as_ref().map_or_else(
                || "none".to_owned(),
                |snooze| format!("until {} (said {})", snooze.until, snooze.set),
            );
            trace.input(address, "snooze", snooze);
            trace.outcome(
                address,
                format!(
                    "card at {:.3}{}",
                    priority,
                    skip.map_or(String::new(), |(_, gone)| format!(
                        ", at the back for a skip until {gone}"
                    ))
                ),
            );
        }
        if let Some((_, gone)) = skip {
            steps.push(gone);
        }
        // Its words say how long it has waited: they move on by themselves.
        steps.push(part.curve.label_changes(at));
        cards.push((
            skip.map(|(skipped, _)| skipped),
            Card {
                title: named.title.clone(),
                context: named.context.clone(),
                label: part.curve.label(&part.kind.words(), at),
                kind: part.kind,
                priority,
                cursor: part.cursor.to_owned(),
                seen: part.seen,
                skipped: skip.is_some(),
                address: address.clone(),
            },
        ));
    }
    // The highest priority deals first: waiting rises with age, so nothing
    // starves, and a thread the user just wrote in comes ahead of mail that
    // has waited less than its bonus is worth (A1, A7). A skip is a turn at
    // the back, not a lower score: a card waiting for hours outscores any
    // fixed penalty, and skipping went back and forth between the same two
    // cards. Skipped cards go behind the rest, the longest-skipped first,
    // so every card is dealt once before any comes round again (X2).
    cards.sort_by(|(a_skipped, a), (b_skipped, b)| {
        match (a_skipped, b_skipped) {
            (Some(a_skipped), Some(b_skipped)) => a_skipped.cmp(b_skipped),
            (Some(_), None) => Ordering::Greater,
            (None, Some(_)) => Ordering::Less,
            (None, None) => b.priority.total_cmp(&a.priority),
        }
        .then_with(|| a.address.cmp(&b.address))
    });
    Hand {
        cards: cards.into_iter().map(|(_, card)| card).collect(),
        next_change: steps.into_iter().filter(|step| *step > at).min(),
    }
}

#[cfg(test)]
mod tests;
