//! The hand: every address that wants the user, ranked, read off what the
//! sources claim and what the user said about them.
//!
//! [`Ranker::rank`] is the whole algorithm. A source hands it [`Claim`]s:
//! for each thing of its own that wants the user, where that stands in time
//! and how it presses. The dealer holds back what the user snoozed or
//! muted, and weighs every card again each rank. Between ranks it keeps
//! only what it read, which node each claim falls to and what the user
//! said of it, and a warm ranker ranks as a cold one does (X5).
//! What a source must claim for each of its cases is that source's own test;
//! the cases the dealer itself must meet are in `cases.md`, and each has a test
//! under its name.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use jiff::{Timestamp, Zoned};

use crate::address::Address;
use crate::curve::{self, Curve};
use crate::facts::{Seen, Snooze};
use crate::marks::{Marks, MarksRevision, Moved, NodeMarks};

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

/// An address wanting the user, ranked: a view of the claims it was
/// weighed from, as of the rank. It shares them rather than copying their
/// words, and says its label only when asked: a rank makes a card for
/// every claim that waits, and most are never shown.
#[derive(Clone, Debug)]
pub struct Card {
    /// The address's first claim, which names the card.
    named: Rc<Claim>,
    /// Its strongest claim, which the card is.
    claim: Rc<Claim>,
    /// The strongest claim's curve, counted from a snooze's end (Z2).
    curve: Curve,
    /// When it was ranked: its label says its age then.
    ranked_at: Timestamp,
    pub priority: f64,
    /// Passed over this sitting: behind every card that was not, until its
    /// source moves or the skip runs out.
    pub skipped: bool,
}

/// Two cards are the same when they say the same; cards of one claim
/// tell so without reading it.
impl PartialEq for Card {
    fn eq(&self, other: &Self) -> bool {
        let same = |a: &Rc<Claim>, b: &Rc<Claim>| Rc::ptr_eq(a, b) || a == b;
        same(&self.named, &other.named)
            && same(&self.claim, &other.claim)
            && self.curve == other.curve
            && self.ranked_at == other.ranked_at
            && self.priority == other.priority
            && self.skipped == other.skipped
    }
}

impl Card {
    /// The card `claim` alone makes at `ranked_at`, weighed at `priority`.
    pub fn new(claim: Rc<Claim>, priority: f64, ranked_at: Timestamp) -> Self {
        Self {
            named: claim.clone(),
            curve: claim.curve,
            claim,
            ranked_at,
            priority,
            skipped: false,
        }
    }

    pub fn address(&self) -> &Address {
        &self.claim.address
    }

    pub fn title(&self) -> &str {
        &self.named.title
    }

    pub fn context(&self) -> &str {
        &self.named.context
    }

    pub fn kind(&self) -> CardKind {
        self.claim.kind
    }

    /// Where the source stood: a skip holds on to it, and the source
    /// moving past it voids the skip.
    pub fn cursor(&self) -> &str {
        &self.claim.cursor
    }

    /// What was visible at this ranking, captured when the card opens.
    pub fn seen(&self) -> Seen {
        self.claim.seen
    }

    /// What is waiting and for how long, as of the rank: `waits · 2h`.
    pub fn label(&self) -> String {
        self.label_at(self.ranked_at)
    }

    /// Until when its words as of its rank stay what they say then
    /// ([`Card::label`]).
    pub fn label_until(&self) -> Timestamp {
        self.curve.label_until(self.ranked_at)
    }

    /// Whether `later`, a card ranked since, says what this one did, its
    /// words holding until `until` ([`Card::label_until`]): told without
    /// making them.
    pub fn says_as(&self, later: &Card, until: Timestamp) -> bool {
        // The same claim is of the same kind, told without reading it.
        (Rc::ptr_eq(&self.claim, &later.claim) || self.kind() == later.kind())
            && self.curve == later.curve
            && (self.ranked_at..until).contains(&later.ranked_at)
    }

    /// Its words as of `now`, for a view that says ages as the clock
    /// moves on between ranks.
    pub fn label_at(&self, now: Timestamp) -> String {
        self.curve.label(&self.kind().words(), now)
    }

    /// What the card is called on one line: where it is and what it is
    /// about, or only what it is about.
    pub fn heading(&self) -> String {
        let title = self.title().lines().next().unwrap_or_default();
        match (self.context().is_empty(), title.is_empty()) {
            (true, _) => title.to_owned(),
            (false, true) => self.context().to_owned(),
            (false, false) => format!("{} › {title}", self.context()),
        }
    }
}

/// Every card, in deal order, and when the order next changes with
/// nobody touching anything: a skip runs out, a deadline comes into view.
/// The ages its cards say move on by themselves, and a view says them as
/// of its own clock ([`Card::label_at`]).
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
            .find(|card| exclude != Some(card.address()))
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

/// Everything [`rank`] reads. The claims are shared with their source,
/// which hands out the same one while it stands, and with the cards.
pub struct Sources<'a> {
    pub claims: &'a [Rc<Claim>],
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

/// One reason an address wants the user, as weighed: its claim, and its
/// curve as the user's word leaves it.
struct Part<'a> {
    claim: &'a Rc<Claim>,
    curve: Curve,
}

impl<'a> Part<'a> {
    fn claimed(claim: &'a Rc<Claim>) -> Self {
        Self {
            claim,
            curve: claim.curve,
        }
    }

    /// What the user having written to it adds at `at`.
    fn bonus(&self, at: Timestamp) -> f64 {
        self.claim
            .spoke
            .map_or(0.0, |spoke| crate::curve::recency_bonus(spoke, at))
    }
}

/// The hand right now, kept for nothing after.
pub fn rank(sources: &Sources<'_>, now: &Zoned) -> Hand {
    Ranker::default().rank(sources, now)
}

/// What one rank keeps for the next, so that ranking 5000 claims again
/// costs little more than weighing them: which node each claim falls to,
/// and what the user said of each node. A claim reads its node again only
/// when it is not the one the last rank had in its place, and a node reads
/// the user's word again only when the ledger moved it
/// ([`Marks::moved_since`]). The weighing itself is redone every rank: it
/// is about the time. A warm ranker ranks as a cold one does (X5).
#[derive(Default)]
pub struct Ranker {
    /// The claims the last rank weighed, in order, each with its node.
    /// Holding them keeps a new claim from taking an old one's place in
    /// memory and passing for it.
    claimed: Vec<(Rc<Claim>, usize)>,
    /// Every address that has claimed. One that stops is kept: it is one
    /// of its source's things, which the source keeps too.
    nodes: Vec<Node>,
    by_address: HashMap<Address, usize>,
    /// Where the marks stood when the nodes last read them.
    marks: Option<MarksRevision>,
    /// Counts the ranks, so a node knows whether this one heard it.
    ranks: u64,
}

/// An address that claims, as the ranker keeps it.
struct Node {
    address: Address,
    /// What the user said of it, as of [`Ranker::marks`]; `None` until read.
    said: Option<Said>,
    /// The last rank that heard a claim for it.
    heard: u64,
    /// Its claims this rank, as indexes into the sources' claims; the
    /// first names it.
    claims: Vec<usize>,
}

/// What the user's word comes to for a node, before the time is read.
enum Said {
    Deleted,
    Muted,
    /// It may show: unless a snooze, perhaps over already, holds it.
    Open(Option<Snooze>),
}

impl Said {
    fn of(held: &NodeMarks) -> Self {
        if held.deleted {
            Self::Deleted
        } else if held.facts().muted() {
            Self::Muted
        } else {
            Self::Open(held.facts().snooze())
        }
    }
}

impl Ranker {
    /// The hand right now.
    pub fn rank(&mut self, sources: &Sources<'_>, now: &Zoned) -> Hand {
        self.rank_into(sources, now, None)
    }

    /// [`Ranker::rank`], with everything it weighed, added to what the
    /// sources wrote into `trace` on their way to their claims.
    pub fn rank_traced(
        &mut self,
        sources: &Sources<'_>,
        now: &Zoned,
        mut trace: Trace,
    ) -> (Hand, Trace) {
        let hand = self.rank_into(sources, now, Some(&mut trace));
        (hand, trace)
    }

    /// Sorts the claims to their nodes, and says which nodes claim this
    /// rank, each once.
    fn hear(&mut self, sources: &Sources<'_>) -> Vec<usize> {
        self.ranks += 1;
        let marks = sources.marks;
        match self.marks.map(|revision| marks.moved_since(revision)) {
            Some(Moved::Nodes(moved)) => {
                for address in moved {
                    if let Some(&node) = self.by_address.get(address) {
                        self.nodes[node].said = None;
                    }
                }
            }
            Some(Moved::Everything) | None => {
                for node in &mut self.nodes {
                    node.said = None;
                }
            }
        }
        self.marks = Some(marks.revision());

        let mut heard = Vec::new();
        let mut claimed = Vec::with_capacity(sources.claims.len());
        for (index, claim) in sources.claims.iter().enumerate() {
            let node = match self.claimed.get(index) {
                Some((before, node)) if Rc::ptr_eq(before, claim) => *node,
                _ => self.node(&claim.address),
            };
            let held = &mut self.nodes[node];
            if held.heard != self.ranks {
                held.heard = self.ranks;
                held.claims.clear();
                heard.push(node);
            }
            held.claims.push(index);
            claimed.push((Rc::clone(claim), node));
        }
        self.claimed = claimed;
        heard
    }

    /// The node `address` falls to, made if it has none.
    fn node(&mut self, address: &Address) -> usize {
        if let Some(&node) = self.by_address.get(address) {
            return node;
        }
        self.nodes.push(Node {
            address: address.clone(),
            said: None,
            heard: 0,
            claims: Vec::new(),
        });
        let node = self.nodes.len() - 1;
        self.by_address.insert(address.clone(), node);
        node
    }

    fn rank_into(
        &mut self,
        sources: &Sources<'_>,
        now: &Zoned,
        mut trace: Option<&mut Trace>,
    ) -> Hand {
        let at = now.timestamp();
        let marks = sources.marks;
        let heard = self.hear(sources);

        // One card per address (X1): what the user said about it decides
        // whether it shows, and its strongest part is the card.
        let mut steps = Vec::new();
        let mut cards = Vec::new();
        let mut address_parts = Vec::new();
        for node in heard {
            let Node {
                address,
                said,
                claims,
                ..
            } = &mut self.nodes[node];
            let address = &*address;
            let said = said.get_or_insert_with(|| Said::of(marks.get(address)));
            let named = &sources.claims[claims[0]];
            address_parts.clear();
            address_parts.extend(
                claims
                    .iter()
                    .map(|&claim| Part::claimed(&sources.claims[claim])),
            );
            if let Some(trace) = trace.as_deref_mut() {
                let facts = &marks.get(address).facts;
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
                            part.claim.kind,
                            part.curve,
                            part.curve.priority(at),
                            part.bonus(at),
                            part.claim.cursor,
                            part.claim.breaks_snooze_set_by,
                        )
                    })
                    .collect();
            }
            let snooze = match said {
                Said::Deleted | Said::Muted => {
                    if let Some(trace) = trace.as_deref_mut() {
                        let why = match said {
                            Said::Deleted => "deleted",
                            _ => "muted",
                        };
                        trace.outcome(address, format!("no card: {why}"));
                    }
                    continue;
                }
                Said::Open(snooze) => &*snooze,
            };
            // Z1, and Z4's way through.
            if let Some(snooze) = snooze.as_ref().filter(|snooze| at < snooze.until) {
                steps.push(snooze.until);
                let set = snooze.set.timestamp();
                address_parts.retain(|part| {
                    part.claim
                        .breaks_snooze_set_by
                        .is_some_and(|spoke| set <= spoke)
                });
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
            let skip = sources.skips.held(address, &part.claim.cursor, at);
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
            cards.push((
                skip.map(|(skipped, _)| skipped),
                Card {
                    named: Rc::clone(named),
                    claim: Rc::clone(part.claim),
                    curve: part.curve,
                    ranked_at: at,
                    priority,
                    skipped: skip.is_some(),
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
        // Each address makes one card, so no two cards tie.
        cards.sort_unstable_by(|(a_skipped, a), (b_skipped, b)| {
            match (a_skipped, b_skipped) {
                (Some(a_skipped), Some(b_skipped)) => a_skipped.cmp(b_skipped),
                (Some(_), None) => Ordering::Greater,
                (None, Some(_)) => Ordering::Less,
                (None, None) => b.priority.total_cmp(&a.priority),
            }
            .then_with(|| a.address().cmp(b.address()))
        });
        Hand {
            cards: cards.into_iter().map(|(_, card)| card).collect(),
            next_change: steps.into_iter().filter(|step| *step > at).min(),
        }
    }
}

#[cfg(test)]
mod tests;
