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
use std::sync::Arc;
use std::sync::atomic::{self, AtomicU64};

use jiff::{Timestamp, Zoned};

use crate::address::Address;
use crate::awake::Awake;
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
    named: Arc<Claim>,
    /// Its strongest claim, which the card is.
    claim: Arc<Claim>,
    /// The strongest claim's curve, counted from a snooze's end (Z2).
    curve: Curve,
    /// When it was ranked: its label says its age then.
    ranked_at: Timestamp,
    pub priority: f64,
    /// What it weighs as if the window had not slept through any of its
    /// waiting, which the chime's line is read on: a night asleep does not
    /// ring the moment the window wakes (`hosts.The window wakes`).
    pub awake_priority: f64,
    /// Passed over this sitting: behind every card that was not, until its
    /// source moves or the skip runs out.
    pub skipped: bool,
    /// Where it deals among the others, as a key ([`Card::order`]).
    order: u64,
}

/// Two cards are the same when they say the same; cards of one claim
/// tell so without reading it. Where a card deals is the hand's to say,
/// not the card's ([`Card::order`]).
impl PartialEq for Card {
    fn eq(&self, other: &Self) -> bool {
        let same = |a: &Arc<Claim>, b: &Arc<Claim>| Arc::ptr_eq(a, b) || a == b;
        same(&self.named, &other.named)
            && same(&self.claim, &other.claim)
            && self.curve == other.curve
            && self.ranked_at == other.ranked_at
            && self.priority == other.priority
            && self.awake_priority == other.awake_priority
            && self.skipped == other.skipped
    }
}

impl Card {
    /// The card `claim` alone makes at `ranked_at`, weighed at `priority`.
    pub fn new(claim: Arc<Claim>, priority: f64, ranked_at: Timestamp) -> Self {
        Self {
            named: claim.clone(),
            curve: claim.curve,
            claim,
            ranked_at,
            priority,
            awake_priority: priority,
            skipped: false,
            order: 0,
        }
    }

    /// Where it deals among the others in its hand, as a key that orders
    /// the hand: a card keeps its key from hand to hand while the cards
    /// around it keep their order, so a view that keeps what each card
    /// said has only the cards that moved to look at ([`Moves`]).
    pub fn order(&self) -> u64 {
        self.order
    }

    pub fn address(&self) -> &Address {
        &self.claim.address
    }

    /// The claim that names the card, and holds its address.
    pub(crate) fn named(&self) -> &Arc<Claim> {
        &self.named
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
        (Arc::ptr_eq(&self.claim, &later.claim) || self.kind() == later.kind())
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
#[derive(Clone, Debug, Default)]
pub struct Hand {
    pub cards: Vec<Card>,
    pub next_change: Option<Timestamp>,
    /// Which hand it is: each a ranker deals has a number of its own in
    /// the process, and one no ranker dealt has none.
    pub number: Option<u64>,
    /// What moved since the hand its ranker dealt before it.
    pub moves: Option<Moves>,
}

/// Two hands are the same when their cards say the same in the same
/// order: which hand each is, and what moved on the way, are not what
/// they deal.
impl PartialEq for Hand {
    fn eq(&self, other: &Self) -> bool {
        self.cards == other.cards && self.next_change == other.next_change
    }
}

/// What moved in a hand since the hand its ranker dealt before it: every
/// card not named here is in that hand too, says what it said there
/// ([`Card::says_as`]), and has the same key ([`Card::order`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Moves {
    /// The hand before it, by number.
    pub after: u64,
    /// The cards that are new, say something new, or moved among the
    /// others, by their place in the hand.
    pub cards: Vec<usize>,
    /// The places whose cards went.
    pub gone: Vec<Address>,
}

impl Hand {
    /// The hand of `cards`, in deal order, as no ranker dealt it: each
    /// keyed by its place.
    pub fn of(cards: Vec<Card>, next_change: Option<Timestamp>) -> Self {
        let mut cards = cards;
        for (rank, card) in cards.iter_mut().enumerate() {
            card.order = rank as u64;
        }
        Self {
            cards,
            next_change,
            number: None,
            moves: None,
        }
    }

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
    pub claims: &'a [Arc<Claim>],
    /// What the user said of each node, as of the marks ([`Saids`]).
    pub saids: &'a Saids,
    pub skips: &'a Skips,
    /// When the window slept, for [`Card::awake_priority`].
    pub awake: &'a Awake,
}

#[derive(Clone, Debug)]
struct Skip {
    at: Timestamp,
    cursor: String,
}

/// The cards the user passed over, in memory only: a skip is about this
/// sitting, not something to remember.
#[derive(Clone, Default)]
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
    claim: &'a Arc<Claim>,
    curve: Curve,
}

impl<'a> Part<'a> {
    fn claimed(claim: &'a Arc<Claim>) -> Self {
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
/// is about the time. A warm ranker ranks as a cold one does (X5). It
/// also keeps what each card said and where it dealt, so that each hand
/// says what moved since the one before ([`Moves`]).
#[derive(Default)]
pub struct Ranker {
    /// The claims the last rank weighed, in order, each with its node.
    /// Holding them keeps a new claim from taking an old one's place in
    /// memory and passing for it.
    claimed: Vec<(Arc<Claim>, usize)>,
    /// Every address that has claimed. One that stops is kept: it is one
    /// of its source's things, which the source keeps too.
    nodes: Vec<Node>,
    by_address: HashMap<Address, usize>,
    /// Where what the user said stood when the nodes last read it.
    saids: Option<SaidsRevision>,
    /// Counts the ranks, so a node knows whether this one heard it.
    ranks: u64,
    /// The last hand it dealt, by number, and the nodes of its cards.
    hand: Option<u64>,
    dealt: Vec<usize>,
    /// Each node's card in the last hand, by node; none when it had none.
    /// Apart from the nodes, as each rank reads them all.
    last: Vec<Option<Dealt>>,
}

/// Each hand's number ([`Hand::number`]): the last given.
static HANDS: AtomicU64 = AtomicU64::new(0);

/// The keys a hand's cards are first given are this far apart, so cards
/// moving in between find room ([`Card::order`]).
const ORDER_SPACING: u64 = 1 << 32;

/// What a node's card said in the last hand, for the next to say what
/// moved ([`Moves`]).
struct Dealt {
    /// The card as of when its words were last made.
    card: Card,
    /// Until when those words hold ([`Card::label_until`]).
    until: Timestamp,
    order: u64,
    /// The last hand it is in, by number.
    hand: u64,
}

/// An address that claims, as the ranker keeps it.
struct Node {
    address: Address,
    /// What the user said of it, as of [`Ranker::saids`]; `None` until read.
    said: Option<Said>,
    /// The last rank that heard a claim for it.
    heard: u64,
    /// Its claims this rank, as indexes into the sources' claims; the
    /// first names it.
    claims: Vec<usize>,
}

/// What the user's word comes to for a node, before the time is read.
#[derive(Clone, Debug, PartialEq)]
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

    /// What a node the user said nothing of comes to.
    const NOTHING: Self = Self::Open(None);
}

/// What the user's word comes to for every node they said something of,
/// as a rank reads it, apart from the marks: the window keeps the marks,
/// and the rank runs on a thread of its own with this, brought up to them
/// by what moved ([`Saids::moved`]).
#[derive(Default)]
pub struct Saids {
    /// Each node whose word comes to something; any other said nothing.
    said: HashMap<Address, Said>,
    /// Which `Saids` this is, as the moves are its own.
    identity: u64,
    /// Every node it heard moved, in turn.
    moves: Vec<Address>,
}

/// What moved in the marks since a [`Saids`] last followed them.
pub struct SaidsMoved {
    /// Every node anew, the ones before forgotten.
    every: bool,
    nodes: Vec<(Address, Said)>,
}

/// Where a [`Saids`] stood: [`Saids::moved_since`] says what moved after.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SaidsRevision {
    identity: u64,
    moves: usize,
}

/// The last identity a [`Saids`] was given.
static SAIDS: AtomicU64 = AtomicU64::new(0);

impl Saids {
    /// What `marks` say, read whole.
    pub fn of(marks: &Marks) -> Self {
        let mut saids = Self::default();
        saids.follow(Self::moved(marks, None));
        saids
    }

    /// What moved in `marks` since `since`, where they stood when a
    /// `Saids` last followed them; all of them, when it never did or they
    /// are another `Marks` since.
    pub fn moved(marks: &Marks, since: Option<MarksRevision>) -> SaidsMoved {
        let said = |address: &Address| (address.clone(), Said::of(marks.get(address)));
        match since.map(|since| marks.moved_since(since)) {
            Some(Moved::Nodes(nodes)) => SaidsMoved {
                every: false,
                nodes: nodes.into_iter().map(said).collect(),
            },
            Some(Moved::Everything) | None => SaidsMoved {
                every: true,
                nodes: marks
                    .nodes()
                    .map(|(address, _)| said(address))
                    .filter(|(_, said)| *said != Said::NOTHING)
                    .collect(),
            },
        }
    }

    /// Brings these up to the marks `moved` was read from.
    pub fn follow(&mut self, moved: SaidsMoved) {
        if moved.every {
            self.said.clear();
            self.moves.clear();
            self.identity = SAIDS.fetch_add(1, atomic::Ordering::Relaxed) + 1;
        }
        for (address, said) in moved.nodes {
            if !moved.every {
                self.moves.push(address.clone());
            }
            match said {
                Said::NOTHING => self.said.remove(&address),
                said => self.said.insert(address, said),
            };
        }
    }

    fn revision(&self) -> SaidsRevision {
        SaidsRevision {
            identity: self.identity,
            moves: self.moves.len(),
        }
    }

    /// The nodes that moved after `revision`.
    fn moved_since(&self, revision: SaidsRevision) -> Moved<'_> {
        match self.moves.get(revision.moves..) {
            Some(moved) if revision.identity == self.identity => {
                Moved::Nodes(moved.iter().collect())
            }
            _ => Moved::Everything,
        }
    }

    fn get(&self, address: &Address) -> Said {
        self.said.get(address).cloned().unwrap_or(Said::NOTHING)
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
        let saids = sources.saids;
        match self.saids.map(|revision| saids.moved_since(revision)) {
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
        self.saids = Some(saids.revision());

        // The first rank makes a node for nearly every claim: made room
        // for at once, the tables are not grown and copied over and over.
        if self.nodes.is_empty() {
            let claims = sources.claims.len();
            self.nodes.reserve(claims);
            self.last.reserve(claims);
            self.by_address.reserve(claims);
        }
        let mut heard = Vec::with_capacity(sources.claims.len());
        let mut claimed = Vec::with_capacity(sources.claims.len());
        for (index, claim) in sources.claims.iter().enumerate() {
            let node = match self.claimed.get(index) {
                Some((before, node)) if Arc::ptr_eq(before, claim) => *node,
                _ => self.node(&claim.address),
            };
            let held = &mut self.nodes[node];
            if held.heard != self.ranks {
                held.heard = self.ranks;
                held.claims.clear();
                heard.push(node);
            }
            held.claims.push(index);
            claimed.push((Arc::clone(claim), node));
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
        self.last.push(None);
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
        let heard = self.hear(sources);

        // One card per address (X1): what the user said about it decides
        // whether it shows, and its strongest part is the card.
        let mut steps = Vec::new();
        let mut cards = Vec::with_capacity(heard.len());
        let mut address_parts = Vec::new();
        for node in heard {
            let Node {
                address,
                said,
                claims,
                ..
            } = &mut self.nodes[node];
            let address = &*address;
            let said = said.get_or_insert_with(|| sources.saids.get(address));
            let named = &sources.claims[claims[0]];
            address_parts.clear();
            address_parts.extend(
                claims
                    .iter()
                    .map(|&claim| Part::claimed(&sources.claims[claim])),
            );
            if let Some(trace) = trace.as_deref_mut() {
                trace.input(address, "said", format!("{said:?}"));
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
            // Each part's waiting, as counted from the snooze's end, less
            // what the window slept through of it; a window that never
            // slept weighs it as it is.
            let awake_priority = if sources.awake.has_slept() {
                address_parts
                    .iter()
                    .map(|part| {
                        let curve = part.curve.awake(|since| sources.awake.slept_since(since));
                        curve.priority(at) + part.bonus(at)
                    })
                    .fold(f64::NEG_INFINITY, f64::max)
            } else {
                priority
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
                node,
                Card {
                    named: Arc::clone(named),
                    claim: Arc::clone(part.claim),
                    curve: part.curve,
                    ranked_at: at,
                    priority,
                    awake_priority,
                    skipped: skip.is_some(),
                    order: 0,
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
        // The cards' keys are sorted apart from the cards, which then move
        // once each: a card is large, and sorting the cards moved each of
        // them many times. The keys are laid in the last hand's order, the
        // cards new to it after: most keep their order, so the sort finds
        // them nearly in order.
        let mut at_last = vec![usize::MAX; self.nodes.len()];
        for (at, &node) in self.dealt.iter().enumerate() {
            at_last[node] = at;
        }
        let mut laid = vec![None; self.dealt.len()];
        let mut new = Vec::new();
        for (at, (skipped, node, card)) in cards.iter().enumerate() {
            let key = (*skipped, card.priority, at);
            match at_last[*node] {
                usize::MAX => new.push(key),
                last => laid[last] = Some(key),
            }
        }
        let mut sorted: Vec<(Option<Timestamp>, f64, usize)> =
            laid.into_iter().flatten().chain(new).collect();
        sorted.sort_by(|(a_skipped, a_priority, a), (b_skipped, b_priority, b)| {
            match (a_skipped, b_skipped) {
                (Some(a_skipped), Some(b_skipped)) => a_skipped.cmp(b_skipped),
                (Some(_), None) => Ordering::Greater,
                (None, Some(_)) => Ordering::Less,
                (None, None) => b_priority.total_cmp(a_priority),
            }
            .then_with(|| cards[*a].2.address().cmp(cards[*b].2.address()))
        });
        let mut cards: Vec<Option<(usize, Card)>> = cards
            .into_iter()
            .map(|(_, node, card)| Some((node, card)))
            .collect();
        let mut cards: Vec<(usize, Card)> = sorted
            .into_iter()
            .map(|(_, _, at)| cards[at].take().expect("each card sorts once"))
            .collect();
        let number = HANDS.fetch_add(1, atomic::Ordering::Relaxed) + 1;
        let moves = self.order(&mut cards, number);
        Hand {
            cards: cards.into_iter().map(|(_, card)| card).collect(),
            next_change: steps.into_iter().filter(|step| *step > at).min(),
            number: Some(number),
            moves,
        }
    }

    /// Keys the cards of hand `number`, each with its node, and says what
    /// moved since the last hand: the cards that keep their order among
    /// the others the most of them can keep their keys, and the rest take
    /// keys between those. Nothing is said when the hand follows none, or
    /// when no room is left between keys and every card is keyed afresh.
    fn order(&mut self, cards: &mut [(usize, Card)], number: u64) -> Option<Moves> {
        let before = self.hand.replace(number);
        let keys: Vec<Option<u64>> = cards
            .iter()
            .map(|(node, _)| self.last[*node].as_ref().map(|dealt| dealt.order))
            .collect();
        let kept = longest_rising(&keys);
        let (orders, afresh) = match between(&keys, &kept) {
            Some(orders) => (orders, false),
            None => (spaced(cards.len()), true),
        };
        let mut moved = Vec::new();
        for (rank, ((node, card), order)) in cards.iter_mut().zip(orders).enumerate() {
            card.order = order;
            let dealt = &mut self.last[*node];
            match dealt {
                Some(dealt) if !afresh && kept[rank] && dealt.card.says_as(card, dealt.until) => {
                    dealt.hand = number;
                }
                _ => {
                    moved.push(rank);
                    *dealt = Some(Dealt {
                        card: card.clone(),
                        until: card.label_until(),
                        order,
                        hand: number,
                    });
                }
            }
        }
        let mut gone = Vec::new();
        let now: Vec<usize> = cards.iter().map(|(node, _)| *node).collect();
        for node in std::mem::replace(&mut self.dealt, now) {
            let last = &mut self.last[node];
            if last.as_ref().is_some_and(|dealt| dealt.hand != number) {
                *last = None;
                gone.push(self.nodes[node].address.clone());
            }
        }
        let after = before.filter(|_| !afresh)?;
        Some(Moves {
            after,
            cards: moved,
            gone,
        })
    }
}

/// Which of `keys`, in their order, keep it: the longest run of rising
/// keys there is, read in order, skipping the others and those with none.
fn longest_rising(keys: &[Option<u64>]) -> Vec<bool> {
    // Patience: `ends[n]` is the least key that ends a rising run of n + 1
    // keys, and `places[n]` its place; each place remembers the one before
    // it in its run. Most keys keep their order, so most end the longest.
    let mut ends: Vec<u64> = Vec::new();
    let mut places: Vec<usize> = Vec::new();
    let mut before = vec![usize::MAX; keys.len()];
    for (at, key) in keys.iter().enumerate() {
        let Some(key) = *key else { continue };
        let longer = match ends.last() {
            Some(&last) if last < key => ends.len(),
            _ => ends.partition_point(|&end| end < key),
        };
        if longer > 0 {
            before[at] = places[longer - 1];
        }
        if longer == ends.len() {
            ends.push(key);
            places.push(at);
        } else {
            ends[longer] = key;
            places[longer] = at;
        }
    }
    let mut kept = vec![false; keys.len()];
    let mut at = places.last().copied().unwrap_or(usize::MAX);
    while at != usize::MAX {
        kept[at] = true;
        at = before[at];
    }
    kept
}

/// The keys for cards in order: each that is `kept` its own, each run of
/// the others spread between the kept ones around it; none when a run
/// finds no room.
fn between(keys: &[Option<u64>], kept: &[bool]) -> Option<Vec<u64>> {
    let mut orders = Vec::with_capacity(keys.len());
    let mut at = 0;
    while at < keys.len() {
        if kept[at] {
            orders.push(keys[at].expect("a kept card has a key"));
            at += 1;
            continue;
        }
        let run = kept[at..].iter().take_while(|kept| !**kept).count();
        let low = orders.last().copied();
        let high = keys.get(at + run).copied().flatten();
        let count = run as u64;
        let (start, step) = match (low, high) {
            (None, None) => return Some(spaced(keys.len())),
            (Some(low), Some(high)) => (low, (high - low) / (count + 1)),
            (None, Some(high)) => {
                let step = ORDER_SPACING.min(high / (count + 1));
                (high - step * (count + 1), step)
            }
            (Some(low), None) => (low, ORDER_SPACING.min((u64::MAX - low) / (count + 1))),
        };
        if step == 0 {
            return None;
        }
        orders.extend((1..=count).map(|n| start + step * n));
        at += run;
    }
    Some(orders)
}

/// Keys for `count` cards keyed afresh, spaced about the middle.
fn spaced(count: usize) -> Vec<u64> {
    let first = (1u64 << 63) - ORDER_SPACING * (count as u64 / 2);
    (0..count as u64)
        .map(|n| first + ORDER_SPACING * n)
        .collect()
}

#[cfg(test)]
mod tests;
