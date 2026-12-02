//! `space f`: places by name, the most recently visited first, and
//! excerpts of remembered words (`window.Places`). Commands are never
//! here; they are `:`'s (`window.Commands`).

use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use memchr::memmem::Finder;
use rho_agent_types::ThreadWork;
use rho_dealer::rank::CardKind;
use rho_dealer::{Address, Card, Hand};

use crate::matching::{Folded, Hit, hit_at, merge_marks, ordered_starts};
use crate::snippet::{snippet, unticked};
use crate::text_search::{TextQuery, TextScope};
use crate::{Found, FoundText, FoundThread, Zone};

// Eight rows are visible. Beyond this many results the user types more.
pub const LISTED: usize = 100;
const DAY_MS: u64 = 86_400_000;

/// A place as `Places` lists it: the row its system lists, and what the
/// window says of it beside.
#[derive(Clone)]
pub struct Place {
    pub found: Rc<Found>,
    pub said: Said,
}

/// What the window says of a place beside its row, as `Places` opens:
/// most places have nothing said of them.
#[derive(Clone, Default, PartialEq)]
pub struct Said {
    /// The key that reaches it without `Places`, shown flush right: `tab`
    /// for Desk.
    pub key: Option<&'static str>,
    pub waits: Option<Waits>,
    // Index in the window's visit history (most recent first).
    pub visit: Option<usize>,
    pub visited_ms: Option<u64>,
    pub current: bool,
    pub muted: bool,
    pub snoozed: bool,
    /// Out of the deal for a while by a skip that still holds.
    pub skipped: bool,
    /// Its agents hold a main-push lease that has not ended (`ship-it`).
    pub ship_it: bool,
    /// The host it works on is away, which can no longer vouch for
    /// `working`: its row does not say it, and `working:` does not find it.
    pub away: bool,
}

/// The card that waits in a place, and where the deal ranks it.
#[derive(Clone, PartialEq)]
pub struct Waits {
    /// Where it deals among the others ([`Card::order`]).
    pub order: u64,
    pub card: Card,
    /// The card's words, as of its rank ([`Card::label`]).
    pub label: String,
    /// Until when the words hold ([`Card::label_until`]).
    pub until: jiff::Timestamp,
}

impl Place {
    /// Whether `Places` finds it under `state`'s prefix: at work unless
    /// its host is away, stopped by the user, by an empty allowance, by its
    /// host's restart or by a card that says so, stuck on a model that does not
    /// answer, muted, snoozed or skipped by the user, or leased to push
    /// `main`.
    pub fn is(&self, state: PlaceState) -> bool {
        let work = self
            .found
            .thread
            .as_ref()
            .and_then(|thread| thread.work.as_ref());
        match state {
            PlaceState::Working => work == Some(&ThreadWork::Working) && !self.said.away,
            PlaceState::Stopped => {
                matches!(
                    work,
                    Some(
                        ThreadWork::StoppedByYou
                            | ThreadWork::AllowanceEmpty { .. }
                            | ThreadWork::Interrupted { .. }
                    )
                ) || self.said.waits.as_ref().is_some_and(|waits| {
                    matches!(waits.card.kind(), CardKind::Stop(_) | CardKind::NeedsYou)
                })
            }
            PlaceState::Stuck => matches!(work, Some(ThreadWork::Stuck { .. })),
            PlaceState::Muted => self.said.muted,
            PlaceState::Snoozed => self.said.snoozed,
            PlaceState::Skipped => self.said.skipped,
            PlaceState::ShipIt => self.said.ship_it,
            PlaceState::Unsent => self
                .found
                .thread
                .as_ref()
                .is_some_and(|thread| thread.unsent),
            PlaceState::Local => self
                .found
                .thread
                .as_ref()
                .is_some_and(|thread| thread.zone == Zone::Local),
        }
    }
}

/// A state `Places` narrows to by a prefix (`window.Places`): the threads
/// at work, those stopped or failed, those stuck on a model, those the
/// user muted, snoozed or skipped, so a muted thread is found again without
/// its name, those that may push `main` now; the threads still being
/// written on this device; and the `🔒` local threads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceState {
    Working,
    Stopped,
    Stuck,
    Muted,
    Snoozed,
    Skipped,
    ShipIt,
    Unsent,
    Local,
}

impl PlaceState {
    pub const ALL: [Self; 9] = [
        Self::Working,
        Self::Stopped,
        Self::Stuck,
        Self::Muted,
        Self::Snoozed,
        Self::Skipped,
        Self::ShipIt,
        Self::Unsent,
        Self::Local,
    ];

    fn bit(self) -> u16 {
        1 << self as u16
    }

    /// What the query starts with to narrow to it.
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Working => "working:",
            Self::Stopped => "stopped:",
            Self::Stuck => "stuck:",
            Self::Muted => "muted:",
            Self::Snoozed => "snoozed:",
            Self::Skipped => "skipped:",
            Self::ShipIt => "ship-it:",
            Self::Unsent => "unsent:",
            Self::Local => "local:",
        }
    }

    /// Other prefixes that narrow to it: `note:` finds the local threads,
    /// as personal notes are local threads now.
    pub fn aliases(self) -> &'static [&'static str] {
        match self {
            Self::Local => &["note:"],
            _ => &[],
        }
    }
}

#[derive(Clone, Copy)]
pub enum Choice<'a> {
    Place(&'a Place),
    Words(&'a FoundText),
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    ExactPlace,
    OtherPlace,
    Text,
    CurrentPlace,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Strength {
    ExactName,
    NamePrefix,
    WordStarts,
    WordsInOrder,
    Fuzzy,
}

impl<'a> Choice<'a> {
    pub fn name(self) -> &'a str {
        match self {
            Self::Place(place) => &place.found.title,
            Self::Words(found) => &found.title,
        }
    }

    fn detail(self) -> &'a str {
        match self {
            Self::Words(found) => &found.line,
            Self::Place(place) => detail(&place.found, &place.said),
        }
    }

    fn beside(self) -> &'a str {
        match self {
            Self::Words(_) => "",
            Self::Place(place) => &place.found.description,
        }
    }

    fn aliases(self) -> &'a [String] {
        match self {
            Self::Place(place) => &place.found.also,
            Self::Words(_) => &[],
        }
    }

    pub fn fields(self) -> [&'a str; 3] {
        [self.name(), self.detail(), self.beside()]
    }

    /// The key that reaches it without `Places`, if it has one.
    pub fn key(self) -> Option<&'static str> {
        match self {
            Self::Place(place) => place.said.key,
            Self::Words(_) => None,
        }
    }

    pub fn attention(self) -> bool {
        matches!(self, Self::Place(place) if place.said.waits.is_some())
    }
}

/// Whether a row's `detail` already says `line`: the one starts as the
/// other does, word for word and without backticks, an excerpt's `…` and
/// a line cut short alike.
fn says_the_same(detail: &str, line: &str) -> bool {
    let words = |text: &str| {
        unticked(text)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let detail = words(detail.trim_end_matches('…'));
    let line = words(line);
    !detail.is_empty()
        && !line.is_empty()
        && (line.starts_with(&detail) || detail.starts_with(&line))
}

/// What a place's row says beside its name: the words of the card that
/// waits in it, or its status, unless that is the work of an away host,
/// which the row's `away` says instead (`window.Places`).
fn detail<'a>(found: &'a Found, said: &'a Said) -> &'a str {
    match (&said.waits, said.away, &found.thread) {
        (Some(waits), _, _) => waits.label.as_str(),
        (
            None,
            true,
            Some(FoundThread {
                work: Some(ThreadWork::Working),
                zone: Zone::Remote,
                unsent: false,
                ..
            }),
        ) => "",
        (None, _, thread) => thread
            .as_ref()
            .and_then(|thread| thread.status.as_deref())
            .unwrap_or(""),
    }
}

impl Place {
    // Blank input lists only places we have been, then places that wait,
    // in the deal's order, on the Desk too. A visited waiting place keeps
    // its card words: the places visited are pure MRU. A place with a key
    // of its own is reached by it, so it does not crowd the recent places.
    fn blank(&self) -> Option<(u8, u64)> {
        let said = &self.said;
        if said.current || said.key.is_some() {
            return None;
        }
        match (said.visit, &said.waits) {
            (Some(visit), _) => Some((0, visit as u64)),
            (None, Some(waits)) => Some((1, waits.order)),
            (None, None) => None,
        }
    }

    fn ranks(&self) -> Ranks {
        Ranks {
            current: self.said.current,
            activity: self.activity(),
            recency: self.found.recency,
            waits: self.said.waits.is_some(),
            tie: self.tie(),
            states: PlaceState::ALL
                .into_iter()
                .filter(|&state| self.is(state))
                .fold(0, |states, state| states | state.bit()),
        }
    }

    fn activity(&self) -> Option<u64> {
        self.found
            .thread
            .is_some()
            .then(|| self.found.recency.max(self.said.visited_ms.unwrap_or(0)))
    }

    /// Orders places that tie on everything else: what waits in the deal's
    /// order, then the rest in the listing's own order.
    fn tie(&self) -> u64 {
        self.said
            .waits
            .as_ref()
            .map_or(u64::MAX, |waits| waits.order)
    }
}

type FieldHit = (Hit, usize, Range<usize>);

/// A place's words, folded for matching, and the words they were folded
/// from.
struct Named {
    fields: [Folded; 3],
    aliases: Vec<Folded>,
    /// Every folded field and alias, apart by a byte no typed word holds,
    /// so that one search finds a word in all of them.
    joined: String,
    /// Where each field, then each alias, starts in `joined`.
    bounds: Vec<usize>,
    words: [String; 3],
    also: Vec<String>,
}

impl Named {
    fn new(choice: Choice<'_>) -> Self {
        let fields = choice.fields().map(Folded::new);
        let aliases: Vec<Folded> = choice
            .aliases()
            .iter()
            .map(|word| Folded::new(word))
            .collect();
        let mut joined = String::new();
        let mut bounds = Vec::with_capacity(fields.len() + aliases.len());
        for folded in fields.iter().chain(&aliases) {
            if !bounds.is_empty() {
                joined.push('\0');
            }
            bounds.push(joined.len());
            joined.push_str(&folded.text);
        }
        Self {
            fields,
            aliases,
            joined,
            bounds,
            words: choice.fields().map(str::to_owned),
            also: choice.aliases().to_vec(),
        }
    }

    /// Whether these are `choice`'s words as it says them now.
    fn names(&self, choice: Choice<'_>) -> bool {
        self.words == choice.fields() && self.also == choice.aliases()
    }

    /// Where `finder` hits these words best: the best hit in the name, and
    /// the best in any field, an earlier field first on a tie. One search
    /// runs over every field at once.
    fn hits(&self, finder: &Finder<'_>) -> (Option<Hit>, Option<FieldHit>) {
        let text = self.joined.as_str();
        let mut name = None;
        let mut best: Option<FieldHit> = None;
        let mut from = 0;
        while let Some(offset) = finder.find(&text.as_bytes()[from..]) {
            let start = from + offset;
            let end = start + finder.needle().len();
            let part = self.bounds.partition_point(|&bound| bound <= start) - 1;
            let hit = hit_at(text, start, end);
            if part == 0 && name.is_none_or(|prior| hit < prior) {
                name = Some(hit);
            }
            if best.as_ref().is_none_or(|(prior, _, _)| hit < *prior) {
                let at = self.bounds[part];
                // Every alias is one field past the shown ones.
                best = Some((hit, part.min(3), start - at..end - at));
                if hit == Hit::WholeWord {
                    break;
                }
            }
            // Both strings are UTF-8, so a nonempty needle never begins in
            // a continuation byte even when we advance only one byte.
            from = start + 1;
        }
        (name, best)
    }

    fn qualities(&self, byte: u8) -> Option<(Option<Hit>, Hit, usize)> {
        let name = self.fields[0].quality(byte);
        let mut best = name.map(|hit| (hit, 0));
        if name != Some(Hit::WholeWord) {
            for (field, text) in self
                .fields
                .iter()
                .enumerate()
                .skip(1)
                .chain(self.aliases.iter().map(|alias| (3, alias)))
            {
                if let Some(hit) = text.quality(byte)
                    && best.is_none_or(|(prior, _)| hit < prior)
                {
                    best = Some((hit, field));
                    if hit == Hit::WholeWord {
                        break;
                    }
                }
            }
        }
        let (hit, field) = best?;
        Some((name, hit, field))
    }

    fn score(&self, query: &TextQuery<'_>) -> Option<(Strength, usize)> {
        let name = self.fields[0].text.as_str();
        let mut score = 0;
        let mut all_in_name = true;
        let mut all_at_starts = true;
        // The last word is the one being typed; reject it before rescoring
        // the preceding terms. Ordered name strength is checked separately.
        for term in query.terms.iter().rev() {
            let (name_hit, quality, field) = if let &[byte] = term.needle() {
                self.qualities(byte)?
            } else {
                let (name_hit, best) = self.hits(term);
                let (quality, field, _) = best?;
                (name_hit, quality, field)
            };
            score += quality as usize * 2 + usize::from(field != 0 && field < 3);
            all_in_name &= name_hit.is_some();
            all_at_starts &= name_hit.is_some_and(|hit| hit != Hit::InsideWord);
        }
        let one_term = query.terms.len() == 1;
        // A word that finds a place but is not shown is another whole name
        // for it: `tide@lab` for `tide`, `usage` for a usage chart.
        let strength =
            if name == query.text || self.aliases.iter().any(|alias| alias.text == query.text) {
                Strength::ExactName
            } else if name.starts_with(query.text) {
                Strength::NamePrefix
            } else if all_at_starts && (one_term || ordered_starts(name, &query.terms)) {
                Strength::WordStarts
            } else if all_in_name
                && (one_term
                    || query
                        .terms
                        .iter()
                        .try_fold(name.as_bytes(), |rest, term| {
                            let at = term.find(rest)?;
                            Some(&rest[at + term.needle().len()..])
                        })
                        .is_some())
            {
                Strength::WordsInOrder
            } else {
                Strength::Fuzzy
            };
        Some((strength, score))
    }

    fn marks(&self, query: &TextQuery<'_>) -> [Vec<Range<usize>>; 3] {
        let mut marks: [Vec<Range<usize>>; 3] = Default::default();
        for term in &query.terms {
            if let Some((_, field, range)) = self.hits(term).1
                && let Some(ranges) = marks.get_mut(field)
            {
                ranges.push(self.fields[field].display(range));
            }
        }
        marks.iter_mut().for_each(merge_marks);
        marks
    }
}

#[derive(Clone)]
pub struct Matched {
    pub index: usize,
    group: Group,
    pub marks: [Vec<Range<usize>>; 3],
}

/// What a system lists in `Places` ([`Listing::list`]): every place, or,
/// for one that keeps what it handed on, only what moved since.
pub enum Finds {
    /// Every place it lists; any it listed before and not now goes.
    Every(Vec<Rc<Found>>),
    /// Since the listing last took its places: these as they are now, new
    /// or not, and these no longer listed.
    Moved {
        listed: Vec<Rc<Found>>,
        gone: Vec<Address>,
    },
    /// As [`Self::Moved`], and the system has more to hand on: it is asked
    /// again, so that a long listing is taken a piece at a time. `new` is
    /// about how many places still to come it did not list before, which
    /// the listing makes room for at once: grown a piece at a time, its
    /// tables would be copied over and over, each copy a long slice.
    Part {
        listed: Vec<Rc<Found>>,
        gone: Vec<Address>,
        new: usize,
    },
}

impl Finds {
    /// Whether the system has more to hand on ([`Self::Part`]).
    pub fn more(&self) -> bool {
        matches!(self, Self::Part { .. })
    }
}

/// Every place `Places` finds, kept from one opening to the next: each
/// system hands on only the rows that moved, and only those are folded
/// again. Rows are in no order; ranking orders them.
#[derive(Default)]
pub struct Listing {
    rows: Vec<Row>,
    /// Each row by its place's address.
    at: HashMap<Address, usize>,
    /// The rows the window says something of beside the deal
    /// ([`Self::say`]).
    said: HashSet<usize>,
    /// A deal said a piece at a time, while it lasts ([`Self::deal`]).
    dealing: Option<Dealing>,
    /// How many deals began.
    deals: u64,
    /// What a source handed on that is not taken yet ([`Self::hand_on`]).
    taking: Option<Taking>,
    /// The hand the rows say, by number ([`Hand::number`]): what moved
    /// in the next is all there is to tell them. None while a deal is
    /// under way, or was left there.
    dealt_hand: Option<u64>,
    /// The rows whose places are at work.
    working: HashSet<usize>,
    /// How many rows each source lists, by its index.
    from: Vec<usize>,
    /// The source the deal lists a place under that no other lists, once
    /// it dealt.
    dealer: Option<usize>,
    /// The words found in messages and notes for the line typed, after
    /// the rows.
    words: Vec<FoundText>,
    now_ms: u64,
    /// The places the last words typed found, every one: words that only
    /// add letters or words to them find no place they did not, so they
    /// are looked for among these.
    found: RefCell<Option<Narrowed>>,
    /// Each row's words, folded for matching, and what ranks it beside
    /// them, as another thread scores them: a row's at its index. Each
    /// line typed hands it on without a copy; a row that moves while a
    /// scoring holds it copies the table, not the words.
    scorable: Arc<Vec<Scorable>>,
    /// How many times the rows moved: a place's row, or its words, may
    /// not be what they were.
    moved: u64,
}

/// Whether its agents are at work, as its source says.
fn at_work(found: &Found) -> bool {
    found
        .thread
        .as_ref()
        .and_then(|thread| thread.work.as_ref())
        == Some(&ThreadWork::Working)
}

/// The place a card waits in, as the card names it, for the deal to list
/// when no other source does.
fn dealt_place(card: &Card) -> Found {
    Found {
        address: card.address().clone(),
        title: card.title().to_owned(),
        description: card.context().to_owned(),
        thread: None,
        recency: 0,
        also: Vec::new(),
    }
}

/// What a deal said a piece at a time has said so far.
struct Dealing {
    /// Which deal it is, as its rows know it ([`Row::dealt`]).
    number: u64,
    /// The rank of the next card.
    next: usize,
}

/// What a source handed on, taken a piece at a time.
struct Taking {
    from: usize,
    listed: std::vec::IntoIter<Rc<Found>>,
    /// The places taken so far, when the source handed on every place it
    /// lists ([`Finds::Every`]): once all are, the source's other rows go.
    every: Option<HashSet<Address>>,
}

struct Row {
    place: Place,
    /// The source that lists it: a system by its place among them.
    from: usize,
    /// The deal that last told it the card that waits in it, by number.
    dealt: u64,
}

struct Narrowed {
    scope: TextScope,
    text: String,
    places: Vec<usize>,
}

impl Listing {
    /// Takes what source `from` lists now. A place another source listed
    /// passes to this one.
    pub fn list(&mut self, from: usize, finds: Finds) {
        self.hand_on(from, finds);
        self.take_on(usize::MAX);
    }

    /// Hands on what source `from` lists now, to be taken a piece at a
    /// time ([`Self::take_on`]): folding a place's words costs some
    /// microseconds, and a source may hand on thousands. What was handed on
    /// before is taken first.
    pub fn hand_on(&mut self, from: usize, finds: Finds) {
        self.take_on(usize::MAX);
        self.moved();
        let (listed, every) = match finds {
            Finds::Every(listed) => {
                let listing = self.from.get(from).copied().unwrap_or(0);
                self.make_room(listed.len().saturating_sub(listing));
                let every = HashSet::with_capacity(listed.len());
                (listed, Some(every))
            }
            Finds::Moved { listed, gone } => {
                self.unlist_gone(from, gone);
                (listed, None)
            }
            Finds::Part { listed, gone, new } => {
                self.make_room(listed.len() + new);
                self.unlist_gone(from, gone);
                (listed, None)
            }
        };
        self.taking = Some(Taking {
            from,
            listed: listed.into_iter(),
            every,
        });
    }

    /// Takes `left` places at most of what a source handed on, and says
    /// whether some are left.
    pub fn take_on(&mut self, left: usize) -> bool {
        let Some(mut taking) = self.taking.take() else {
            return false;
        };
        self.moved();
        for found in taking.listed.by_ref().take(left) {
            let address = self.put(taking.from, found);
            if let Some(every) = &mut taking.every {
                every.insert(address);
            }
        }
        if taking.listed.len() > 0 {
            self.taking = Some(taking);
            return true;
        }
        let (Some(kept), from) = (taking.every, taking.from) else {
            return false;
        };
        // Each row is looked at only when some of the source's are no
        // longer listed.
        if self.from.get(from).copied().unwrap_or(0) == kept.len() {
            return false;
        }
        let mut index = 0;
        while index < self.rows.len() {
            let row = &self.rows[index];
            if row.from != from || kept.contains(&row.place.found.address) || !self.unlist(index) {
                index += 1;
            }
        }
        false
    }

    /// Room for `new` rows more as growing would leave it, so that a row
    /// or two more does not copy every row over again, nor do thousands
    /// taken a piece at a time copy them over and over.
    fn make_room(&mut self, new: usize) {
        let room = (self.rows.len() + new).next_power_of_two() - self.rows.len();
        self.rows.reserve(room);
        self.at.reserve(room);
        Arc::make_mut(&mut self.scorable).reserve(room);
    }

    fn unlist_gone(&mut self, from: usize, gone: Vec<Address>) {
        for address in gone {
            if let Some(&index) = self.at.get(&address)
                && self.rows[index].from == from
            {
                self.unlist(index);
            }
        }
    }

    /// The rows may move: what was found and scored in them is not kept.
    fn moved(&mut self) {
        self.found.take();
        self.moved += 1;
    }

    /// Lists `found` from `from`, folding its words only if they moved.
    fn put(&mut self, from: usize, found: Rc<Found>) -> Address {
        let address = found.address.clone();
        let working = at_work(&found);
        let index = match self.at.get(&address) {
            Some(&index) => {
                let row = &mut self.rows[index];
                self.from[row.from] -= 1;
                row.from = from;
                if !Rc::ptr_eq(&row.place.found, &found) {
                    row.place.found = found;
                    self.fold(index);
                }
                index
            }
            None => {
                let place = Place {
                    found,
                    said: Said::default(),
                };
                Arc::make_mut(&mut self.scorable).push(Scorable::new(&place));
                self.at.insert(address.clone(), self.rows.len());
                self.rows.push(Row {
                    place,
                    from,
                    dealt: 0,
                });
                self.rows.len() - 1
            }
        };
        if self.from.len() <= from {
            self.from.resize(from + 1, 0);
        }
        self.from[from] += 1;
        match working {
            true => self.working.insert(index),
            false => self.working.remove(&index),
        };
        address
    }

    /// Says of a row's place what `say` does.
    fn tell(&mut self, index: usize, say: impl FnOnce(&mut Said)) {
        say(&mut self.rows[index].place.said);
        self.fold(index);
    }

    /// Takes in what a row's place says now, folding its words again
    /// unless they are the words folded already.
    fn fold(&mut self, index: usize) {
        let place = &self.rows[index].place;
        let scorable = &mut Arc::make_mut(&mut self.scorable)[index];
        let choice = Choice::Place(place);
        if !scorable.named.names(choice) {
            scorable.named = Arc::new(Named::new(choice));
        }
        scorable.ranks = place.ranks();
    }

    fn remove(&mut self, index: usize) {
        let row = self.rows.swap_remove(index);
        self.from[row.from] -= 1;
        Arc::make_mut(&mut self.scorable).swap_remove(index);
        self.at.remove(&row.place.found.address);
        if let Some(moved) = self.rows.get(index) {
            self.at.insert(moved.place.found.address.clone(), index);
        }
        // What the window said of it went with it; the row moved into its
        // place keeps its own.
        let last = self.rows.len();
        for said in [&mut self.said, &mut self.working] {
            said.remove(&index);
            if said.remove(&last) {
                said.insert(index);
            }
        }
    }

    /// Whether a source other than `from` lists `address`.
    pub fn lists(&self, address: &Address, from: usize) -> bool {
        self.at
            .get(address)
            .is_some_and(|&index| self.rows[index].from != from)
    }

    /// The places at work, as their sources list them.
    pub fn working(&self) -> impl Iterator<Item = &Place> {
        self.working.iter().map(|&index| &self.rows[index].place)
    }

    /// Every place listed.
    pub fn places(&self) -> impl Iterator<Item = &Place> {
        self.rows.iter().map(|row| &row.place)
    }

    /// What the window says of each place beside the deal, as `Places`
    /// opens: `said` of the few it says anything of. The rest have nothing
    /// said, and a place not listed is passed over. A place is touched only
    /// if what is said of it moved.
    pub fn say(&mut self, said: HashMap<Address, Said>) {
        self.moved();
        self.now_ms = jiff::Timestamp::now().as_millisecond().max(0) as u64;
        let mut now = HashSet::with_capacity(said.len());
        for (address, said) in said {
            if let Some(&index) = self.at.get(&address) {
                now.insert(index);
                self.tell(index, |was| {
                    *was = Said {
                        waits: was.waits.take(),
                        ..said
                    }
                });
            }
        }
        for index in self.said.difference(&now).copied().collect::<Vec<_>>() {
            self.tell(index, |was| {
                *was = Said {
                    waits: was.waits.take(),
                    ..Said::default()
                }
            });
        }
        self.said = now;
    }

    /// Deals again from the first card: a deal under way was of a hand
    /// that moved since.
    pub fn deal_anew(&mut self) {
        if self.dealing.take().is_some() {
            self.dealt_hand = None;
        }
    }

    /// Says of each place a card of `hand` waits in that it does, and
    /// says whether cards are left. A hand that says what moved since the
    /// hand the rows say is told by what moved. Any other is told whole,
    /// the next `left` cards at most of a deal under way or of a new one;
    /// once no cards are left, the places no card waits in any more are
    /// told so. A place no other source lists is listed from `from`, the
    /// deal's own, and goes with its card. The rows listed meanwhile keep
    /// what was dealt them, so a deal is dealt again only when the hand
    /// moves; while the window is idle the frame deals a piece at a time.
    pub fn deal(&mut self, hand: &Hand, left: usize, from: usize) -> bool {
        self.moved();
        self.dealer = Some(from);
        let moves = hand
            .moves
            .as_ref()
            .filter(|moves| self.dealing.is_none() && self.dealt_hand == Some(moves.after));
        if let Some(moves) = moves {
            for &rank in &moves.cards {
                let card = &hand.cards[rank];
                let index = self.row_of(card, from);
                self.tell_card(index, card);
            }
            for address in &moves.gone {
                if let Some(&index) = self.at.get(address) {
                    self.undeal(index, from);
                }
            }
            self.dealt_hand = hand.number;
            return false;
        }
        let cards = &hand.cards;
        let mut dealing = self.dealing.take().unwrap_or_else(|| {
            self.deals += 1;
            self.dealt_hand = None;
            Dealing {
                number: self.deals,
                next: 0,
            }
        });
        let end = dealing.next.saturating_add(left).min(cards.len());
        for card in &cards[dealing.next..end] {
            let index = self.row_of(card, from);
            // A place's first card is the one that waits in it.
            if self.rows[index].dealt == dealing.number {
                continue;
            }
            self.rows[index].dealt = dealing.number;
            self.tell_card(index, card);
        }
        dealing.next = end;
        if end < cards.len() {
            self.dealing = Some(dealing);
            return true;
        }
        // The rows a card waited in that this deal did not tell one; from
        // the last, as a row that goes takes the last row's index.
        let undealt: Vec<usize> = (self.rows.iter().enumerate().rev())
            .filter(|(_, row)| row.place.said.waits.is_some() && row.dealt != dealing.number)
            .map(|(index, _)| index)
            .collect();
        for index in undealt {
            self.undeal(index, from);
        }
        self.dealt_hand = hand.number;
        false
    }

    /// The row of the place `card` waits in, listed from `from`, the
    /// deal's own, by the card's words as they are now when no other
    /// source lists it.
    fn row_of(&mut self, card: &Card, from: usize) -> usize {
        let listed = self.at.get(card.address()).copied();
        match listed {
            Some(index) if self.rows[index].from != from => index,
            _ => {
                let found = dealt_place(card);
                match listed {
                    Some(index) if *self.rows[index].place.found == found => index,
                    _ => {
                        self.put(from, Rc::new(found));
                        self.at[card.address()]
                    }
                }
            }
        }
    }

    /// Tells a row that `card` waits in its place. A row says the card's
    /// words and where it deals; the card's priority and time of rank move
    /// every rank, and its words are made only once they say something new.
    fn tell_card(&mut self, index: usize, card: &Card) {
        let same = self.rows[index]
            .place
            .said
            .waits
            .as_ref()
            .is_some_and(|waits| {
                waits.order == card.order() && waits.card.says_as(card, waits.until)
            });
        if !same {
            let (label, until) = (card.label(), card.label_until());
            self.tell(index, |was| {
                was.waits = Some(Waits {
                    order: card.order(),
                    card: card.clone(),
                    label,
                    until,
                })
            });
        }
    }

    /// Tells a row its card went: a place only the deal listed, from
    /// `from`, goes with it.
    fn undeal(&mut self, index: usize, from: usize) {
        if self.rows[index].place.said.waits.is_none() {
            return;
        }
        match self.rows[index].from == from {
            true => self.remove(index),
            false => self.tell(index, |was| was.waits = None),
        }
    }

    /// A row its source no longer lists goes, unless a card waits in its
    /// place: the deal lists it then. Says whether it went.
    fn unlist(&mut self, index: usize) -> bool {
        let waits = self.rows[index].place.said.waits.as_ref();
        match (waits.map(|waits| dealt_place(&waits.card)), self.dealer) {
            (Some(found), Some(dealer)) => {
                self.put(dealer, Rc::new(found));
                false
            }
            _ => {
                self.remove(index);
                true
            }
        }
    }

    /// The places for which `keep` holds, as this listing says them.
    pub fn within(&self, keep: impl Fn(&Place) -> bool) -> Self {
        let mut within = Self {
            now_ms: self.now_ms,
            ..Self::default()
        };
        let scorable = Arc::make_mut(&mut within.scorable);
        for (row, kept) in self.rows.iter().zip(self.scorable.iter()) {
            if !keep(&row.place) {
                continue;
            }
            scorable.push(kept.clone());
            let index = within.rows.len();
            within.at.insert(row.place.found.address.clone(), index);
            if (Said {
                waits: None,
                ..row.place.said.clone()
            }) != Said::default()
            {
                within.said.insert(index);
            }
            if at_work(&row.place.found) {
                within.working.insert(index);
            }
            if within.from.len() <= row.from {
                within.from.resize(row.from + 1, 0);
            }
            within.from[row.from] += 1;
            within.rows.push(Row {
                place: row.place.clone(),
                from: row.from,
                dealt: row.dealt,
            });
        }
        within
    }

    /// The choice a row's index names: a place, or words found after them.
    pub fn choice(&self, index: usize) -> Option<Choice<'_>> {
        match self.rows.get(index) {
            Some(row) => Some(Choice::Place(&row.place)),
            None => self.words.get(index - self.rows.len()).map(Choice::Words),
        }
    }

    pub fn clear_text(&mut self) {
        self.words.clear();
    }

    /// Lists the words found in messages and notes under the places in
    /// `rows`, each line as a row shows it ([`snippet`]). A line whose
    /// place's row is among them and already says its words is not listed
    /// again: a `🔒` thread whose newest entry it is, or a thread whose
    /// latest words it is.
    pub fn append_text(
        &mut self,
        rows: &mut Vec<Matched>,
        hits: Vec<(FoundText, Vec<Range<usize>>)>,
    ) {
        let at = self.text_position(rows);
        let said: HashMap<&Address, &str> = rows
            .iter()
            .filter_map(|row| match self.choice(row.index)? {
                Choice::Place(place) => {
                    Some((&place.found.address, detail(&place.found, &place.said)))
                }
                Choice::Words(_) => None,
            })
            .collect();
        let hits: Vec<_> = hits
            .into_iter()
            .filter(|(hit, _)| {
                said.get(&hit.address)
                    .is_none_or(|detail| !says_the_same(detail, &hit.line))
            })
            .collect();
        let shown = (LISTED - at).min(hits.len());
        rows.truncate(LISTED - shown);
        rows.splice(
            at..at,
            hits.into_iter().take(shown).map(|(mut hit, marks)| {
                let index = self.rows.len() + self.words.len();
                let (line, marks) = snippet(&hit.line, &marks);
                hit.line = line;
                self.words.push(hit);
                Matched {
                    index,
                    group: Group::Text,
                    marks: [Vec::new(), marks, Vec::new()],
                }
            }),
        );
    }

    pub fn text_position(&self, rows: &[Matched]) -> usize {
        rows.partition_point(|row| row.group < Group::Text)
    }

    #[cfg(test)]
    pub fn rank(&self, query: &str) -> Vec<Matched> {
        self.rank_query(&TextQuery::parse(&query.trim().to_lowercase()))
    }

    pub fn rank_query(&self, query: &TextQuery<'_>) -> Vec<Matched> {
        if let Some(scoring) = self.scoring(query) {
            let scored = scoring.rank(query, &AtomicBool::new(false));
            return self.narrow(scored);
        }
        let state = match query.scope {
            TextScope::Text(_) => return Vec::new(),
            TextScope::State(state) => Some(state),
            TextScope::All => None,
        };
        let places = || {
            self.rows
                .iter()
                .enumerate()
                .map(|(index, row)| (index, &row.place))
                .filter(move |(_, place)| state.is_none_or(|state| place.is(state)))
        };
        if state.is_some() && query.terms.is_empty() {
            // Every place in the state, what waits first, then the most
            // recently active.
            let mut rows: Vec<_> = places()
                .map(|(index, place)| {
                    let active = place.activity().unwrap_or(place.found.recency);
                    (
                        place.said.waits.is_none(),
                        Reverse(active),
                        place.tie(),
                        index,
                    )
                })
                .collect();
            keep_best(&mut rows);
            return rows
                .into_iter()
                .map(|(.., index)| Matched {
                    index,
                    group: Group::OtherPlace,
                    marks: Default::default(),
                })
                .collect();
        }
        if query.terms.is_empty() {
            // Only places something is said of are visited or wait: those
            // visited, then the first that wait, in the deal's order.
            let said = self.said.iter().filter_map(|&index| {
                let place = &self.rows[index].place;
                Some((place.blank()?, place.tie(), index))
            });
            // The others a card waits in, read off what scoring keeps of
            // each row: where its card deals, in a few bytes.
            let mut told: Vec<usize> = self.said.iter().copied().collect();
            told.sort_unstable();
            // The first that deal, of thousands, kept as they come.
            let mut first = std::collections::BinaryHeap::with_capacity(LISTED + 1);
            let waiting = (self.scorable.iter().enumerate())
                .filter(|(index, kept)| kept.ranks.waits && told.binary_search(index).is_err());
            for (index, kept) in waiting {
                let dealt = (kept.ranks.tie, index);
                if first.len() < LISTED {
                    first.push(dealt);
                } else if first.peek().is_some_and(|last| dealt < *last) {
                    first.pop();
                    first.push(dealt);
                }
            }
            let waiting = first.into_iter().map(|(tie, index)| ((1, tie), tie, index));
            let mut rows: Vec<_> = said.chain(waiting).collect();
            keep_best(&mut rows);
            return rows
                .into_iter()
                .map(|(.., index)| Matched {
                    index,
                    group: Group::OtherPlace,
                    marks: Default::default(),
                })
                .collect();
        }
        Vec::new()
    }

    /// What ranking `query` asks of another thread, when its words are
    /// looked for in every place's: scoring the places that may hold them.
    /// None when nothing is scored, which [`Self::rank_query`] ranks at
    /// once.
    pub fn scoring(&self, query: &TextQuery<'_>) -> Option<Scoring> {
        let state = match query.scope {
            TextScope::Text(_) => return None,
            TextScope::State(state) => Some(state),
            TextScope::All => None,
        };
        if query.terms.is_empty() {
            return None;
        }
        // Typing on narrows: a place must hold every word typed, and a
        // longer word only in a place that holds the shorter.
        let narrowed = self.found.borrow();
        let narrowed = narrowed.as_ref().filter(|narrowed| {
            narrowed.scope == query.scope && query.text.starts_with(&narrowed.text)
        });
        Some(Scoring {
            moved: self.moved,
            now_ms: self.now_ms,
            scope: query.scope,
            state,
            text: query.text.to_owned(),
            scorable: self.scorable.clone(),
            places: narrowed.map(|narrowed| narrowed.places.clone()),
        })
    }

    /// The rows `scored` ranks, unless the places moved since they were
    /// handed to it.
    pub fn ranked(&self, scored: Scored) -> Option<Vec<Matched>> {
        (scored.moved == self.moved).then(|| self.narrow(scored))
    }

    /// Keeps the places `scored` found to look for longer words among.
    fn narrow(&self, scored: Scored) -> Vec<Matched> {
        *self.found.borrow_mut() = Some(Narrowed {
            scope: scored.scope,
            text: scored.text,
            places: scored.found,
        });
        scored.rows
    }
}

/// The places whose words a line is looked for in, which another thread
/// scores and ranks ([`Listing::scoring`]).
pub struct Scoring {
    moved: u64,
    now_ms: u64,
    scope: TextScope,
    state: Option<PlaceState>,
    text: String,
    scorable: Arc<Vec<Scorable>>,
    /// The rows that may hold the words, when fewer than all may.
    places: Option<Vec<usize>>,
}

/// A place as scoring sees it: its words, and what ranks it beside them.
#[derive(Clone)]
struct Scorable {
    named: Arc<Named>,
    ranks: Ranks,
}

impl Scorable {
    fn new(place: &Place) -> Self {
        Self {
            named: Arc::new(Named::new(Choice::Place(place))),
            ranks: place.ranks(),
        }
    }
}

/// What ranks a place its words find beside how well they find it, and
/// the states it is in, by [`PlaceState`] bit.
#[derive(Clone, Copy)]
struct Ranks {
    current: bool,
    activity: Option<u64>,
    recency: u64,
    waits: bool,
    tie: u64,
    states: u16,
}

impl Scoring {
    /// Scores and ranks every place, unless `stop` is set before it is done.
    pub fn score(self, stop: &AtomicBool) -> Option<Scored> {
        let query = TextQuery {
            scope: self.scope,
            text: &self.text,
            terms: terms(&self.text),
        };
        let scored = self.rank(&query, stop);
        (!stop.load(Ordering::Relaxed)).then_some(scored)
    }

    /// The places `query` finds, ranked; some of them once `stop` is set.
    fn rank(&self, query: &TextQuery<'_>, stop: &AtomicBool) -> Scored {
        let every: Vec<usize>;
        let places = match &self.places {
            Some(places) => places,
            None => {
                every = (0..self.scorable.len()).collect();
                &every
            }
        };
        let mut found = Vec::with_capacity(places.len());
        let mut rows = Vec::with_capacity(places.len());
        for (at, &index) in places.iter().enumerate() {
            if at % 256 == 0 && stop.load(Ordering::Relaxed) {
                break;
            }
            let Scorable { named, ranks } = &self.scorable[index];
            if self
                .state
                .is_some_and(|state| ranks.states & state.bit() == 0)
            {
                continue;
            }
            let Some((strength, score)) = named.score(query) else {
                continue;
            };
            found.push(index);
            let effective = strength.with_recency(
                ranks
                    .activity
                    .is_some_and(|at| self.now_ms.saturating_sub(at) < DAY_MS),
            );
            let group = match strength {
                _ if ranks.current => Group::CurrentPlace,
                Strength::ExactName => Group::ExactPlace,
                _ => Group::OtherPlace,
            };
            rows.push((
                Ranked {
                    group,
                    effective,
                    lifted: effective != strength,
                    score,
                    waits: ranks.waits,
                    active: ranks.activity.unwrap_or(ranks.recency),
                    tie: ranks.tie,
                }
                .key(),
                index,
                group,
            ));
        }
        keep_best(&mut rows);
        let rows = rows
            .into_iter()
            .map(|(_, index, group)| Matched {
                index,
                group,
                marks: self.scorable[index].named.marks(query),
            })
            .collect();
        Scored {
            moved: self.moved,
            scope: self.scope,
            text: self.text.clone(),
            found,
            rows,
        }
    }
}

fn terms(text: &str) -> Vec<Finder<'_>> {
    text.split_whitespace().map(Finder::new).collect()
}

/// The places a line's words are in, as [`Scoring::score`] ranked them,
/// for [`Listing::ranked`] to take.
pub struct Scored {
    moved: u64,
    scope: TextScope,
    text: String,
    /// Every place the words are in.
    found: Vec<usize>,
    rows: Vec<Matched>,
}

/// What orders the places a line finds, first to last: the group, the
/// match as recent activity lifts it, a lifted match before one as strong
/// by its words alone, the words' score, what waits first, the most
/// recently active first, and what ties on all of that in the deal's
/// order.
struct Ranked {
    group: Group,
    effective: Strength,
    lifted: bool,
    score: usize,
    waits: bool,
    active: u64,
    tie: u64,
}

impl Ranked {
    /// The order as two numbers, so that ranking thousands of places
    /// compares numbers only.
    fn key(&self) -> (u128, u64) {
        let score = self.score.min(0xffff) as u128;
        let packed = (self.group as u128) << 116
            | (self.effective as u128) << 113
            | u128::from(!self.lifted) << 112
            | score << 96
            | u128::from(!self.waits) << 95
            | ((u64::MAX - self.active) as u128) << 31;
        (packed, self.tie)
    }
}

fn keep_best<T: Ord>(rows: &mut Vec<T>) {
    if rows.len() > LISTED {
        rows.select_nth_unstable(LISTED);
        rows.truncate(LISTED);
    }
    rows.sort_unstable();
}

impl Strength {
    // A day of activity can move a thread one rung, without turning a
    // contained word into the start of its name or crossing rank groups.
    fn with_recency(self, recent: bool) -> Self {
        match (self, recent) {
            (Self::Fuzzy, true) => Self::WordsInOrder,
            (Self::WordsInOrder, true) => Self::WordStarts,
            _ => self,
        }
    }
}

#[cfg(test)]
mod tests {
    use rho_dealer::Claim;
    use rho_dealer::curve::Curve;

    use super::*;

    /// The source the deal lists places under in these tests.
    const DEALER: usize = 9;

    /// Says `said`, and deals `cards` anew, whole.
    fn say(listing: &mut Listing, said: HashMap<Address, Said>, cards: &[Card]) {
        listing.say(said);
        listing.deal_anew();
        listing.deal(&Hand::of(cards.to_vec(), None), usize::MAX, DEALER);
    }
    use crate::SearchPoint;

    /// A card at `address` whose words are `words`, as `asks · 1h` or
    /// `asks`: `waits` is a card that waits, any other word one that stops.
    fn saying(address: &Address, title: &str, project: &str, words: &str) -> Card {
        let ranked_at = jiff::Timestamp::UNIX_EPOCH + jiff::SignedDuration::from_hours(24 * 30);
        let (word, age) = words.split_once(" · ").unwrap_or((words, "0h"));
        let (count, unit) = age.split_at(age.len() - 1);
        let hours: i64 = count.parse().unwrap();
        let hours = if unit == "d" { hours * 24 } else { hours };
        let kind = match word {
            "waits" => CardKind::Waits,
            word => CardKind::Stop(Box::leak(word.to_owned().into_boxed_str())),
        };
        let since = ranked_at - jiff::SignedDuration::from_hours(hours);
        let mut claim = Claim::new(
            address.clone(),
            Curve::Waiting {
                head_start: 1.0,
                since,
            },
            kind,
            "",
        );
        claim.title = title.into();
        claim.context = project.into();
        Card::new(std::sync::Arc::new(claim), 1., ranked_at)
    }

    fn thread(
        title: &str,
        project: &str,
        visit: Option<usize>,
        current: bool,
        card: Option<&str>,
    ) -> Place {
        let address = Address::new("thread", project);
        Place {
            found: Rc::new(Found {
                address: address.clone(),
                title: title.into(),
                description: project.into(),
                thread: Some(FoundThread {
                    status: Some("Checking timing".into()),
                    work: None,
                    zone: Zone::Remote,
                    unsent: false,
                }),
                recency: 0,
                also: Vec::new(),
            }),
            said: Said {
                waits: card.map(|words| {
                    let card = saying(&address, title, project, words);
                    Waits {
                        order: 0,
                        label: words.into(),
                        until: card.label_until(),
                        card,
                    }
                }),
                visit,
                visited_ms: visit.map(|rank| 100 - rank as u64),
                current,
                ..Said::default()
            },
        }
    }

    /// Lists `places` from one system, each at an address of its own in
    /// their order, and what waits in their order.
    fn listed(places: Vec<Place>) -> Listing {
        let mut listing = Listing::default();
        let mut said = HashMap::new();
        let mut cards = Vec::new();
        let found = places
            .into_iter()
            .enumerate()
            .map(|(index, mut place)| {
                let address = Address::new("thread", format!("{index:03}"));
                Rc::make_mut(&mut place.found).address = address.clone();
                if let Some(waits) = place.said.waits.take() {
                    let found = &place.found;
                    cards.push(saying(
                        &address,
                        &found.title,
                        &found.description,
                        &waits.label,
                    ));
                }
                said.insert(address, place.said);
                place.found
            })
            .collect();
        listing.list(0, Finds::Every(found));
        say(&mut listing, said, &cards);
        listing
    }

    fn ids(listing: &Listing, query: &str) -> Vec<usize> {
        listing
            .rank(query)
            .into_iter()
            .map(|row| row.index)
            .collect()
    }

    fn row(address: &str, title: &str) -> Rc<Found> {
        Rc::new(Found {
            address: Address::new("thread", address),
            title: title.into(),
            description: String::new(),
            thread: None,
            recency: 0,
            also: Vec::new(),
        })
    }

    fn card(address: &str, words: &str) -> Card {
        saying(&Address::new("thread", address), "", address, words)
    }

    /// A place listed again at its address is found by the words it says
    /// now, alias included, and no longer by its old ones.
    #[test]
    fn a_place_listed_again_is_found_by_the_words_it_says_now() {
        let mut listing = Listing::default();
        let mut pins = row("a", "Brass pins");
        Rc::make_mut(&mut pins).also = vec!["fasteners".into()];
        listing.list(0, Finds::Every(vec![pins, row("b", "Lock repair")]));
        assert_eq!(titles(&listing, "fasteners"), ["Brass pins"]);

        let mut wire = row("a", "Copper wire");
        Rc::make_mut(&mut wire).also = vec!["cables".into()];
        listing.list(
            0,
            Finds::Moved {
                listed: vec![wire],
                gone: Vec::new(),
            },
        );
        assert_eq!(titles(&listing, "copper"), ["Copper wire"]);
        assert_eq!(titles(&listing, "cables"), ["Copper wire"]);
        assert!(titles(&listing, "brass").is_empty());
        assert!(titles(&listing, "fasteners").is_empty());
        assert_eq!(titles(&listing, "lock"), ["Lock repair"]);
    }

    /// A place that goes takes what was said of it along, unless a card
    /// still waits in it: the deal lists it then, by the card's words,
    /// until the hand moves on. The others keep theirs, and are moved again
    /// by their own address.
    #[test]
    fn a_place_that_goes_leaves_the_others_as_they_were() {
        let mut listing = Listing::default();
        listing.list(
            0,
            Finds::Every(vec![
                row("a", "Anchor"),
                row("b", "Buoy"),
                row("c", "Cleat"),
            ]),
        );
        let anchor = saying(&Address::new("thread", "a"), "Anchor card", "a", "asks");
        let mut visited = HashMap::new();
        visited.insert(
            Address::new("thread", "b"),
            Said {
                visit: Some(0),
                ..Said::default()
            },
        );
        say(&mut listing, visited, &[card("c", "waits"), anchor]);
        listing.list(
            0,
            Finds::Moved {
                listed: Vec::new(),
                gone: vec![Address::new("thread", "a"), Address::new("thread", "b")],
            },
        );
        assert_eq!(
            titles(&listing, ""),
            ["Cleat", "Anchor card"],
            "what was said of Buoy went with it; Anchor's card still waits"
        );
        assert_eq!(titles(&listing, "waits"), ["Cleat"]);
        listing.list(
            0,
            Finds::Moved {
                listed: vec![row("c", "Cleat hitch")],
                gone: Vec::new(),
            },
        );
        assert_eq!(titles(&listing, "cl"), ["Cleat hitch"]);
        assert!(titles(&listing, "b").is_empty());
        say(&mut listing, HashMap::new(), &[]);
        assert!(titles(&listing, "").is_empty());
        assert!(
            titles(&listing, "anchor").is_empty(),
            "the place only its card listed went with the card"
        );
        assert!(
            titles(&listing, "waits").is_empty(),
            "its card's words went with the card"
        );
    }

    /// Every place a source lists replaces what it listed, not what another
    /// lists; a place passes to the source that lists it last.
    #[test]
    fn every_place_of_one_source_leaves_the_others() {
        let mut listing = Listing::default();
        listing.list(2, Finds::Every(Vec::new()));
        listing.list(0, Finds::Every(vec![row("a", "Anchor")]));
        listing.list(1, Finds::Every(vec![row("b", "Buoy"), row("c", "Cleat")]));
        listing.list(0, Finds::Every(vec![row("a", "Anchor"), row("c", "Cleat")]));
        assert!(listing.lists(&Address::new("thread", "c"), 1));
        listing.list(1, Finds::Every(Vec::new()));
        let mut all: Vec<_> = listing
            .places()
            .map(|place| place.found.title.clone())
            .collect();
        all.sort();
        assert_eq!(all, ["Anchor", "Cleat"]);
    }

    /// A visited place a card waits in is listed once; when the deal
    /// moves on, its card goes and its visit stays.
    #[test]
    fn the_deal_and_the_visits_are_said_apart() {
        let mut listing = Listing::default();
        listing.list(0, Finds::Every(vec![row("a", "Anchor"), row("b", "Buoy")]));
        let visited = |visit| {
            HashMap::from([(
                Address::new("thread", "a"),
                Said {
                    visit: Some(visit),
                    ..Said::default()
                },
            )])
        };
        say(
            &mut listing,
            visited(0),
            &[card("a", "asks"), card("a", "again"), card("b", "waits")],
        );
        assert_eq!(titles(&listing, ""), ["Anchor", "Buoy"]);
        assert_eq!(
            titles(&listing, "asks"),
            ["Anchor"],
            "a place's first card waits in it"
        );
        assert!(titles(&listing, "again").is_empty());
        say(&mut listing, visited(0), &[]);
        assert_eq!(titles(&listing, ""), ["Anchor"]);
        assert!(
            titles(&listing, "asks").is_empty(),
            "its card's words went with the card"
        );
    }

    /// Within a project, the places it keeps say what they said.
    #[test]
    fn a_listing_within_keeps_what_was_said() {
        let mut listing = Listing::default();
        listing.list(0, Finds::Every(vec![row("a", "Anchor"), row("b", "Buoy")]));
        say(
            &mut listing,
            HashMap::new(),
            &[card("a", "asks"), card("b", "waits")],
        );
        let within = listing.within(|place| place.found.title == "Buoy");
        assert_eq!(titles(&within, ""), ["Buoy"]);
        assert_eq!(titles(&within, "waits"), ["Buoy"]);
    }

    /// Nothing typed: the places visited, most recent first, then what
    /// waits; never the place in view.
    #[test]
    fn blank_is_recent_places_then_what_waits() {
        let places = vec![
            thread("old", "ice@lab", Some(3), false, Some("asks · 1h")),
            thread("current", "reef@lab", None, true, Some("asks · 1h")),
            thread("unvisited", "floe@lab", None, false, None),
            thread("waiting", "wave@lab", None, false, Some("asks · 1h")),
            thread("recent", "foam@lab", Some(0), false, None),
        ];
        let listing = listed(places);
        assert_eq!(ids(&listing, " "), [4, 0, 3]);
        assert_eq!(ids(&listing, "urrent"), [1]);
    }

    #[test]
    fn waiting_beats_the_most_recent_visit_on_equal_subjects() {
        let listing = listed(vec![
            thread("Flaky clock", "ice@lab", Some(0), false, None),
            thread("Flaky clock", "wave@lab", None, false, Some("asks · 2h")),
            thread("Flaky clock", "reef@lab", Some(4), false, None),
        ]);
        assert_eq!(ids(&listing, "fl"), [1, 0, 2]);
        assert_eq!(ids(&listing, "ck fla"), [1, 0, 2]);
        assert_eq!(ids(&listing, "ave flaky asks"), [1]);
        assert!(ids(&listing, "asks ice").is_empty());
        assert_eq!(ids(&listing, "timing ice"), [0]);
    }

    /// A project shown as `tide`, and its threads, are still found by the
    /// address with the host, without it shown.
    #[test]
    fn a_place_is_found_by_words_it_does_not_show() {
        let mut quiet = thread("Flaky clock", "tide", None, false, None);
        Rc::make_mut(&mut quiet.found).also = vec!["tide@lab".into()];
        let listing = listed(vec![
            quiet,
            thread("Clock drift", "tide@box", None, false, None),
        ]);
        assert_eq!(ids(&listing, "tide@lab"), [0]);
        assert_eq!(ids(&listing, "tide@box"), [1]);
        assert_eq!(ids(&listing, "lab"), [0]);
        let mut both = ids(&listing, "tide");
        both.sort();
        assert_eq!(both, [0, 1]);
        let rows = listing.rank("tide@lab");
        assert!(
            rows[0].marks.iter().all(Vec::is_empty),
            "nothing shown matched"
        );
    }

    /// A card ranked again with the same words leaves its row as it was;
    /// one whose age reads on is said anew.
    #[test]
    fn a_card_ranked_again_touches_its_row_only_when_its_words_move() {
        let mut listing = listed(vec![thread("Clock", "wave@lab", None, false, None)]);
        let base = jiff::Timestamp::UNIX_EPOCH;
        let claim = std::sync::Arc::new(Claim::new(
            Address::new("thread", "000"),
            Curve::Waiting {
                head_start: 1.0,
                since: base - jiff::SignedDuration::from_hours(1),
            },
            CardKind::Stop("asks"),
            "",
        ));
        let ranked = |minutes: i64, priority: f64| {
            let at = base + jiff::SignedDuration::from_mins(minutes);
            Card::new(std::sync::Arc::clone(&claim), priority, at)
        };
        let first = ranked(0, 1.);
        let again = |minutes: i64| ranked(minutes, 2.);
        say(&mut listing, HashMap::new(), &[first.clone()]);
        let named = Arc::clone(&listing.scorable[0].named);
        say(&mut listing, HashMap::new(), &[again(1)]);
        assert!(
            Arc::ptr_eq(&named, &listing.scorable[0].named),
            "the words did not move"
        );
        say(&mut listing, HashMap::new(), &[again(120)]);
        assert_eq!(
            listing.rows[0].place.said.waits.as_ref().unwrap().label,
            "asks · 3h"
        );
        assert!(
            !Arc::ptr_eq(&named, &listing.scorable[0].named),
            "the age read on"
        );
    }

    #[test]
    fn matching_marks_the_display_bytes_in_all_fields() {
        let listing = listed(vec![thread(
            "İstanbul clock",
            "wave@lab",
            None,
            false,
            Some("asks · 2h"),
        )]);
        let rows = listing.rank("la 2h I clo lock");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].marks, [vec![0..2, 10..15], vec![8..10], vec![5..7]]);
    }

    #[test]
    fn scoped_results_find_unprinted_words_and_rank_older_draft_first() {
        let mut listing = listed(vec![thread("Brass pins", "reef@lab", Some(0), false, None)]);
        let mut results = Vec::new();
        for point in [SearchPoint::Draft(2), SearchPoint::Line(19)] {
            results.push(FoundText {
                address: Address::new("thread", "reef@lab"),
                title: "Message · Failing lever · reef@lab".into(),
                line: "a brass pin sticks".into(),
                point,
            });
        }
        let query = TextQuery::parse("chat: pin brass");
        let mut rows = listing.rank_query(&query);
        listing.append_text(
            &mut rows,
            results.into_iter().map(|hit| (hit, Vec::new())).collect(),
        );
        assert_eq!(rows.iter().map(|row| row.index).collect::<Vec<_>>(), [1, 2]);
        assert!(ids(&listing, "chat:").is_empty());
        assert_eq!(ids(&listing, "brass pin"), [0]);
    }

    /// A line the row of its own place already says is not listed again
    /// under it; another line of that place, or the same words in another
    /// place, are. Lines are shown without backticks.
    #[test]
    fn a_line_its_place_s_row_says_is_listed_once() {
        let mut plan = thread("Clock test plan", "local", None, false, None);
        Rc::make_mut(&mut plan.found)
            .thread
            .as_mut()
            .unwrap()
            .status = Some("Per-test ManualClock everywhere a test reads time.…".into());
        let listing = &mut listed(vec![
            plan,
            thread("Flaky clock", "wave@lab", None, false, None),
        ]);
        let plan = Address::new("thread", "000");
        let flaky = Address::new("thread", "001");
        let found = |address: &Address, line: &str| {
            let start = line.find("ManualClock").unwrap();
            (
                FoundText {
                    address: address.clone(),
                    title: "Message".into(),
                    line: line.into(),
                    point: SearchPoint::Line(0),
                },
                vec![start..start + "ManualClock".len()],
            )
        };
        let mut rows = listing.rank("manualclock");
        assert_eq!(rows.iter().map(|row| row.index).collect::<Vec<_>>(), [0]);
        listing.append_text(
            &mut rows,
            vec![
                found(
                    &plan,
                    "Per-test `ManualClock` everywhere a test reads time. SystemClock stays",
                ),
                found(&plan, "Give each test its own `ManualClock`"),
                found(&flaky, "Per-test ManualClock everywhere a test reads time."),
            ],
        );
        let lines: Vec<String> = rows
            .iter()
            .map(|row| listing.choice(row.index).unwrap().fields()[1].to_owned())
            .collect();
        assert_eq!(
            lines,
            [
                "Per-test ManualClock everywhere a test reads time.…",
                "Give each test its own ManualClock",
                "Per-test ManualClock everywhere a test reads time.",
            ]
        );
        assert_eq!(rows[1].marks[1], [23..34]);
    }

    #[test]
    fn the_current_place_is_last_among_matches() {
        let listing = listed(vec![
            thread("clock", "wave@lab", Some(0), true, Some("asks · 1h")),
            thread("Broken Clock Test", "ice@lab", None, false, None),
            thread("Clockwork Build", "reef@lab", None, false, None),
        ]);
        assert_eq!(ids(&listing, "clock"), [2, 1, 0]);
        assert_eq!(ids(&listing, "wave"), [0]);
    }

    /// Text that once picked commands (`>`) is ordinary words now: no
    /// place is called that.
    #[test]
    fn a_greater_than_sign_is_no_command_scope() {
        let listing = listed(vec![thread("Lock repair", "tide@lab", None, false, None)]);
        assert!(ids(&listing, "> lock").is_empty());
        assert!(ids(&listing, "/ lock").is_empty(), "text only");
    }

    #[test]
    fn activity_lifts_a_weaker_match_one_rung_but_not_over_a_name_start() {
        let now = DAY_MS * 20;
        let week_ago = now - DAY_MS * 7;
        let at = |title, mail, visit| {
            let mut place = thread(title, "tide@lab", None, false, None);
            Rc::make_mut(&mut place.found).recency = mail;
            place.said.visited_ms = visit;
            place
        };
        let mut listing = listed(vec![
            at("Check the lock later", week_ago, None),
            at("Airlock cleanup", week_ago, Some(now - 1)),
            at("Lock repair", week_ago, None),
            at("Lock", week_ago, None),
        ]);
        listing.now_ms = now;
        assert_eq!(ids(&listing, "lock"), [3, 2, 1, 0]);
        listing.now_ms = now + DAY_MS - 1;
        assert_eq!(ids(&listing, "lock"), [3, 2, 0, 1]);
    }

    #[test]
    fn equal_thread_matches_rank_waiting_then_the_later_of_visit_or_project_mail() {
        let mut waiting = thread("Clock check", "pond@lab", None, false, Some("asks · 7d"));
        let mut most_recent_mail = thread("Clock check", "tide@lab", None, false, None);
        let mut most_recent_visit = thread("Clock check", "reef@lab", None, false, None);
        let mut newer_of_two_old_events = thread("Clock check", "wave@lab", None, false, None);
        Rc::make_mut(&mut waiting.found).recency = 1;
        Rc::make_mut(&mut most_recent_mail.found).recency = 93;
        most_recent_mail.said.visited_ms = Some(8);
        Rc::make_mut(&mut most_recent_visit.found).recency = 3;
        most_recent_visit.said.visited_ms = Some(95);
        Rc::make_mut(&mut newer_of_two_old_events.found).recency = 39;
        newer_of_two_old_events.said.visited_ms = Some(80);
        let listing = listed(vec![
            newer_of_two_old_events,
            most_recent_mail,
            waiting,
            most_recent_visit,
        ]);
        assert_eq!(ids(&listing, "clock check"), [2, 3, 1, 0]);
    }

    #[test]
    fn a_serial_word_start_cannot_begin_again_inside_the_same_word() {
        let listing = listed(vec![
            thread("Fix notebook handling", "wave@lab", None, false, None),
            thread("Fix note bookkeeping", "reef@lab", None, false, None),
            thread("Fix Bookkeeping by note", "clock@lab", None, false, None),
        ]);
        assert_eq!(ids(&listing, "note book"), [1, 0, 2]);
    }

    /// `usage` is another name for every chart, so it finds them all before
    /// a place whose shown name only holds the word, in the order the
    /// system lists them: `rate limit · 7d` first, even after another
    /// chart was visited.
    #[test]
    fn typing_on_finds_what_a_fresh_listing_finds() {
        let names = [
            "Mail test 01",
            "mail test 10",
            "Soak log of 4300 runs",
            "tide",
            "Tidy up the tests",
            "lamp",
            "Maple",
            "a mail",
            "test mail",
            "café table",
        ];
        let places = || {
            names
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    thread(
                        name,
                        &format!("p{i}"),
                        (i % 3 == 0).then_some(i),
                        false,
                        None,
                    )
                })
                .collect::<Vec<_>>()
        };
        let typing = listed(places());
        // Typing on, back to a shorter line, and over again.
        for query in [
            "m", "ma", "mai", "mail", "mail ", "mail t", "mail te", "mail tes", "t", "ti", "tid",
            "tidy", "", "ta", "tab", "caf", "café", "mail", "mails", "mai",
        ] {
            let fresh = listed(places());
            assert_eq!(ids(&typing, query), ids(&fresh, query), "{query:?}");
        }
    }

    /// Words scored on another thread rank as they would at once, unless
    /// the rows moved under them or the scoring was stopped.
    #[test]
    fn words_scored_apart_rank_only_in_the_rows_they_were_scored_in() {
        let places = || {
            vec![
                thread("tidy clock", "p0", None, false, None),
                thread("clock", "p1", Some(0), false, None),
                thread("lamp", "p2", None, false, None),
            ]
        };
        let listing = listed(places());
        let query = TextQuery::parse("clo");
        let scored = listing
            .scoring(&query)
            .expect("words to score")
            .score(&AtomicBool::new(false))
            .expect("not stopped");
        let apart: Vec<usize> = listing
            .ranked(scored)
            .expect("the same rows")
            .iter()
            .map(|row| row.index)
            .collect();
        assert_eq!(apart, ids(&listed(places()), "clo"));
        assert_eq!(apart, [1, 0]);

        let stopped = listing.scoring(&query).expect("words to score");
        assert!(stopped.score(&AtomicBool::new(true)).is_none());

        let mut listing = listed(places());
        let scoring = listing.scoring(&query).expect("words to score");
        // The rows move before the scores come back: a row's index may
        // name another place now.
        listing.list(
            0,
            Finds::Moved {
                listed: Vec::new(),
                gone: vec![Address::new("thread", "000")],
            },
        );
        let scored = scoring.score(&AtomicBool::new(false)).expect("not stopped");
        assert!(listing.ranked(scored).is_none());
        assert!(listing.scoring(&TextQuery::parse("")).is_none());
    }

    #[test]
    fn usage_finds_the_charts_with_rate_limit_first() {
        let chart = |title: &str, visit| Place {
            found: Rc::new(Found {
                address: Address::new("usage", title),
                title: title.into(),
                description: String::new(),
                thread: None,
                recency: 0,
                also: vec!["usage".into()],
            }),
            said: Said {
                visit,
                ..Said::default()
            },
        };
        let mut listing = listed(vec![
            chart("rate limit · 7d", None),
            chart("model usage share · 30d", Some(0)),
        ]);
        assert_eq!(ids(&listing, "usage"), [0, 1]);
        assert_eq!(ids(&listing, "usage 30d"), [1]);
        assert_eq!(ids(&listing, "rate"), [0]);
        listing = listed(vec![
            thread("Usage alerts for tide", "tide@lab", Some(0), false, None),
            chart("rate limit · 7d", None),
        ]);
        assert_eq!(
            ids(&listing, "usage"),
            [1, 0],
            "the chart's own name beats a prefix"
        );
    }

    /// A place in `states`, at work as `work` says.
    fn stated(
        title: &str,
        project: &str,
        work: Option<ThreadWork>,
        states: &[PlaceState],
        recency: u64,
    ) -> Place {
        let mut place = thread(title, project, None, false, None);
        Rc::make_mut(&mut place.found).address =
            Address::new("thread", format!("{project}/{title}"));
        Rc::make_mut(&mut place.found).thread = Some(FoundThread {
            status: work.as_ref().map(|work| work.words().to_owned()),
            work,
            zone: Zone::Remote,
            unsent: false,
        });
        Rc::make_mut(&mut place.found).recency = recency;
        place.said.muted = states.contains(&PlaceState::Muted);
        place.said.snoozed = states.contains(&PlaceState::Snoozed);
        place.said.skipped = states.contains(&PlaceState::Skipped);
        place.said.ship_it = states.contains(&PlaceState::ShipIt);
        place
    }

    fn states_listing() -> Listing {
        use PlaceState::{Muted, ShipIt, Skipped, Snoozed, Stopped, Stuck};
        use ThreadWork::StoppedByYou;
        const AT_WORK: Option<ThreadWork> = Some(ThreadWork::Working);
        const WORKING: PlaceState = PlaceState::Working;
        let allowance_empty = ThreadWork::AllowanceEmpty {
            account: "work".into(),
            since: rho_agent_types::UnixMs(1),
        };
        let mut note = stated("Call the plumber", "", None, &[Snoozed], 5);
        Rc::make_mut(&mut note.found).thread = None;
        listed(vec![
            stated("Flaky clock test", "tide", AT_WORK, &[WORKING, ShipIt], 10),
            stated("Clock drift", "reef", AT_WORK, &[WORKING, Muted], 30),
            stated("Retry window", "tide", Some(StoppedByYou), &[Stopped], 20),
            stated(
                "Big refactor",
                "kelp",
                Some(allowance_empty),
                &[Stopped],
                25,
            ),
            stated(
                "Lost turn",
                "reef",
                Some(ThreadWork::Interrupted {
                    since: rho_agent_types::UnixMs(1),
                }),
                &[Stopped],
                22,
            ),
            // Its model is out of reach: neither at work nor stopped.
            stated(
                "Model outage",
                "kelp",
                Some(ThreadWork::Stuck {
                    provider: "gpt".into(),
                    trouble: rho_agent_types::ModelTrouble::Unreachable,
                    since: rho_agent_types::UnixMs(1),
                }),
                &[Stuck],
                60,
            ),
            stated("Lint the docs", "tide", None, &[Muted], 40),
            stated("Old clock idea", "reef", None, &[Snoozed], 1),
            stated("Clock skew", "tide", None, &[Skipped], 3),
            note,
            stated("Quiet one", "kelp", None, &[], 50),
        ])
    }

    fn titles(listing: &Listing, query: &str) -> Vec<String> {
        listing
            .rank(query)
            .into_iter()
            .map(|row| listing.choice(row.index).unwrap().name().to_owned())
            .collect()
    }

    /// Each prefix alone lists every place in its state, the most
    /// recently active first; nothing in another state.
    #[test]
    fn a_state_prefix_lists_the_places_in_that_state() {
        let listing = states_listing();
        assert_eq!(
            titles(&listing, "working:"),
            ["Clock drift", "Flaky clock test"]
        );
        assert_eq!(
            titles(&listing, "stopped:"),
            ["Big refactor", "Lost turn", "Retry window"]
        );
        assert_eq!(
            titles(&listing, "muted:"),
            ["Lint the docs", "Clock drift"],
            "a muted thread is found again without its name"
        );
        assert_eq!(
            titles(&listing, "snoozed:"),
            ["Call the plumber", "Old clock idea"],
            "notes as well as threads"
        );
        assert_eq!(
            titles(&listing, "skipped:"),
            ["Clock skew"],
            "what a skip holds out of the deal is found again"
        );
        assert_eq!(
            titles(&listing, "stuck:"),
            ["Model outage"],
            "a thread its model does not answer, and nothing else"
        );
        assert_eq!(
            titles(&listing, "ship-it:"),
            ["Flaky clock test"],
            "a thread that may push main now"
        );
        assert_eq!(titles(&listing, " Muted:  "), titles(&listing, "muted:"));
    }

    /// `unsent:` lists the threads still being written on this device,
    /// `local:` and `note:` the `🔒` local threads, an unsent local one
    /// under both; a sent remote thread under neither.
    #[test]
    fn unsent_and_local_prefixes_list_threads_by_where_and_whether_they_are_sent() {
        let zoned = |title: &str, zone: Zone, unsent: bool, recency: u64| {
            let mut place = stated(title, "", None, &[], recency);
            let thread = Rc::make_mut(&mut place.found).thread.as_mut().unwrap();
            (thread.zone, thread.unsent) = (zone, unsent);
            place
        };
        let listing = listed(vec![
            zoned("Fix the clock test", Zone::Remote, false, 40),
            zoned("Audit retries", Zone::Remote, true, 30),
            zoned("Bring signed copy", Zone::Local, false, 20),
            zoned("Groceries", Zone::Local, true, 10),
        ]);
        assert_eq!(titles(&listing, "unsent:"), ["Audit retries", "Groceries"]);
        assert_eq!(
            titles(&listing, "local:"),
            ["Bring signed copy", "Groceries"]
        );
        assert_eq!(titles(&listing, "note:"), titles(&listing, "local:"));
        assert_eq!(titles(&listing, "local: copy"), ["Bring signed copy"]);
        assert!(titles(&listing, "unsent: clock").is_empty());
    }

    /// Words after the prefix narrow its places as any query does, by
    /// subject or by project.
    #[test]
    fn a_state_prefix_composes_with_words() {
        let listing = states_listing();
        assert_eq!(
            titles(&listing, "working: clock"),
            ["Clock drift", "Flaky clock test"]
        );
        assert_eq!(titles(&listing, "working: flaky"), ["Flaky clock test"]);
        assert_eq!(titles(&listing, "working:tide"), ["Flaky clock test"]);
        assert_eq!(titles(&listing, "muted: tide"), ["Lint the docs"]);
        assert_eq!(titles(&listing, "muted: reef drift"), ["Clock drift"]);
        assert_eq!(titles(&listing, "snoozed: clock"), ["Old clock idea"]);
        assert_eq!(titles(&listing, "stopped: retry"), ["Retry window"]);
        assert!(titles(&listing, "stopped: clock").is_empty());
        assert!(titles(&listing, "muted: kelp").is_empty());
        assert_eq!(titles(&listing, "skipped: skew"), ["Clock skew"]);
        assert!(titles(&listing, "skipped: drift").is_empty());
        // Without the prefix, `clock` finds them all, whatever their state.
        assert_eq!(titles(&listing, "clock").len(), 4);
    }

    /// A state is about places, not remembered words: no text search
    /// runs behind it, and a prefix later in the line is ordinary words.
    #[test]
    fn a_state_prefix_searches_places_only() {
        for typed in ["working:", "working: clock", "muted: tide", "snoozed:x"] {
            let query = TextQuery::parse(typed);
            assert!(!query.wants_text(), "{typed}");
            assert!(matches!(query.scope, TextScope::State(_)), "{typed}");
        }
        assert!(TextQuery::parse("clock working:").wants_text());
        assert!(matches!(
            TextQuery::parse("/working: clock").scope,
            TextScope::Text(None)
        ));
        assert!(titles(&states_listing(), "clock working:").is_empty());
    }

    /// A thread its host last said is at work does not say `working`
    /// while that host is away, nor does `working:` find it; its card's
    /// words, when it waits, still show, and another status stays.
    #[test]
    fn work_on_an_away_host_is_not_said() {
        let mut working = stated(
            "Flaky clock test",
            "tide",
            Some(ThreadWork::Working),
            &[],
            1,
        );
        working.said.away = true;
        let mut idle = stated("Lint the docs", "tide", None, &[], 1);
        Rc::make_mut(&mut idle.found).thread = Some(FoundThread {
            status: Some("Docs pass".into()),
            work: None,
            zone: Zone::Remote,
            unsent: false,
        });
        idle.said.away = true;
        let mut waiting = thread("Retry window", "tide", None, false, Some("waits · 2h"));
        waiting.said.away = true;
        Rc::make_mut(&mut waiting.found).thread = Some(FoundThread {
            status: Some("working".into()),
            work: Some(ThreadWork::Working),
            zone: Zone::Remote,
            unsent: false,
        });
        let listing = listed(vec![working, idle, waiting]);
        let details: Vec<&str> = (0..3)
            .map(|index| listing.choice(index).unwrap().fields()[1])
            .collect();
        assert_eq!(details, ["", "Docs pass", "waits · 2h"]);
        assert!(titles(&listing, "working:").is_empty());
    }

    #[test]
    #[ignore = "performance benchmark"]
    fn bench_places_rank() {
        let places = (0..2_000)
            .map(|index| {
                let title = match index % 4 {
                    0 => format!("Clock behavior followup {index}"),
                    1 => format!("Repairing the Clockwork {index}"),
                    2 => format!("Budget report {index}"),
                    _ => format!("Stopwatch clock readings {index}"),
                };
                thread(&title, &format!("project-{index}@lab"), None, false, None)
            })
            .collect();
        let listing = listed(places);
        let mut bench = criterion::Criterion::default().without_plots();
        for query in ["c", "clock", "clock beh"] {
            bench.bench_function(&format!("places/rank-2000/{query}"), |b| {
                b.iter(|| listing.rank(std::hint::black_box(query)))
            });
        }
        bench.final_summary();
    }

    /// A hand of 6500 cards ranked again a minute on, one card gone to
    /// the top: what telling the rows costs each time the hand moves, by
    /// what moved and whole.
    #[test]
    #[ignore = "performance benchmark"]
    fn bench_deal_again() {
        use rho_dealer::rank::{Ranker, Sources};
        let count = 6_500;
        let places = (0..count)
            .map(|index| thread(&format!("Thread {index}"), "project", None, false, None))
            .collect();
        let mut listing = listed(places);
        // The window says nothing of them but that their cards wait.
        listing.say(HashMap::new());
        let base = jiff::Timestamp::UNIX_EPOCH + jiff::SignedDuration::from_hours(24 * 30);
        let claim = |index: usize, minutes: i64| {
            std::sync::Arc::new(Claim::new(
                Address::new("thread", format!("{index:03}")),
                Curve::Waiting {
                    head_start: 1.0,
                    since: base - jiff::SignedDuration::from_mins(minutes),
                },
                CardKind::Waits,
                "",
            ))
        };
        // Waiting from minutes to a month.
        let mut claims: Vec<Arc<Claim>> = (0..count)
            .map(|index| claim(index, index as i64 * 7))
            .collect();
        let marks = rho_dealer::Saids::default();
        let mut ranker = Ranker::default();
        let mut rank = |claims: &[Arc<Claim>], minutes: i64| {
            let now = (base + jiff::SignedDuration::from_mins(minutes))
                .in_tz("UTC")
                .unwrap();
            let sources = Sources {
                claims,
                saids: &marks,
                away: &rho_dealer::Away::default(),
            };
            ranker.rank(&sources, &now)
        };
        listing.deal(&rank(&claims, 0), usize::MAX, DEALER);
        let (mut moved, mut whole) = (std::time::Duration::MAX, std::time::Duration::MAX);
        let mut moves_seen = Vec::new();
        let mut ranking = std::time::Duration::MAX;
        for round in 1..30 {
            let top = (round as usize * 97) % count;
            claims[top] = claim(top, 100_000 + round);
            let started = std::time::Instant::now();
            let hand = rank(&claims, round);
            ranking = ranking.min(started.elapsed());
            let moves = hand.moves.as_ref().map_or(0, |moves| moves.cards.len());
            // Scoring holds the rows, as an open `Places` does.
            let _held = Arc::clone(&listing.scorable);
            let started = std::time::Instant::now();
            listing.deal(&hand, usize::MAX, DEALER);
            moved = moved.min(started.elapsed());
            assert!(moves < count / 10, "{moves} cards moved");
            assert_eq!(listing.dealt_hand, hand.number, "told by what moved");
            moves_seen.push(moves);
            let mut told = listing.within(|_| true);
            let started = std::time::Instant::now();
            told.deal_anew();
            told.dealt_hand = None;
            told.deal(&hand, usize::MAX, DEALER);
            whole = whole.min(started.elapsed());
        }
        let mut blank = std::time::Duration::MAX;
        for _ in 0..30 {
            let started = std::time::Instant::now();
            let rows = listing.rank("");
            blank = blank.min(started.elapsed());
            assert_eq!(rows.len(), LISTED);
        }
        let ms = |time: std::time::Duration| time.as_secs_f64() * 1e3;
        println!("blank: {:.3} ms", ms(blank));
        println!(
            "rank: {:.3} ms, deal again by what moved: {:.3} ms, whole: {:.3} ms; cards moved: {moves_seen:?}",
            ms(ranking),
            ms(moved),
            ms(whole)
        );
    }

    /// Typing a line key by key into 8000 places with sentences for
    /// names, as `Places` does on a scale rig: each key's rank, the
    /// slowest of each over repeats being noise, the fastest is printed.
    #[test]
    #[ignore = "performance benchmark"]
    fn bench_places_typing() {
        let words = [
            "what",
            "another",
            "soak",
            "retry",
            "past",
            "warms",
            "cache",
            "node",
            "saw",
            "deadline",
            "while",
            "watermark",
            "test",
            "scheduler",
            "fresh",
            "epoch",
            "moves",
            "parks",
            "drifts",
            "runner",
            "shard",
            "before",
            "restarts",
            "flaky",
            "clock",
            "lint",
            "docs",
            "build",
        ];
        let mut seed = 7u64;
        let mut next = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize
        };
        let mut sentence = |count: usize| {
            let words: Vec<&str> = (0..count).map(|_| words[next() % words.len()]).collect();
            words.join(" ")
        };
        let places = (0..8_000)
            .map(|index| {
                let title = match index % 400 {
                    0 => format!("Mail test {:02}: report each soak run here.", index / 400),
                    _ => sentence(12),
                };
                let mut place = thread(
                    &title,
                    &format!("project-{:02}", index % 12),
                    None,
                    false,
                    None,
                );
                let found = Rc::make_mut(&mut place.found);
                found.recency = (index * 7919 % 8000) as u64;
                found.thread = Some(FoundThread {
                    status: Some(sentence(14)),
                    work: None,
                    zone: Zone::Remote,
                    unsent: false,
                });
                place
            })
            .collect();
        let listing = listed(places);
        let line = std::env::var("PLACES_LINE").unwrap_or_else(|_| "mail test 00".to_owned());
        let line = line.as_str();
        let mut best = vec![std::time::Duration::MAX; line.len()];
        for _ in 0..30 {
            listing.found.take();
            for (at, best) in best.iter_mut().enumerate() {
                let typed = &line[..=at];
                let started = std::time::Instant::now();
                std::hint::black_box(listing.rank(typed));
                *best = (*best).min(started.elapsed());
            }
        }
        for (at, best) in best.iter().enumerate() {
            println!("{:>12} {:>8.3} ms", &line[..=at], best.as_secs_f64() * 1e3);
        }
    }

    /// A deal told a piece at a time and then said whole with the hand as
    /// it is by then says what saying that hand at once does: the places
    /// a piece told of a card no longer dealt are told it is gone, even one
    /// whose row moved when another went meanwhile.
    #[test]
    fn a_deal_told_in_pieces_ends_as_the_hand_said_whole() {
        let mut pieces = Listing::default();
        pieces.list(
            0,
            Finds::Every(vec![
                row("a", "Anchor"),
                row("b", "Buoy"),
                row("c", "Cleat"),
                row("d", "Davit"),
            ]),
        );
        let hand = Hand::of(
            vec![card("d", "asks"), card("b", "waits"), card("c", "blocks")],
            None,
        );
        assert!(pieces.deal(&hand, 2, DEALER), "a card is left");
        assert_eq!(titles(&pieces, "asks"), ["Davit"]);
        // Davit's row takes the place of Anchor's, and the hand moves on.
        pieces.list(
            0,
            Finds::Moved {
                listed: Vec::new(),
                gone: vec![Address::new("thread", "a")],
            },
        );
        let now = [card("c", "blocks")];
        say(&mut pieces, HashMap::new(), &now);
        let mut whole = Listing::default();
        whole.list(
            0,
            Finds::Every(vec![row("b", "Buoy"), row("c", "Cleat"), row("d", "Davit")]),
        );
        say(&mut whole, HashMap::new(), &now);
        for words in ["", "asks", "waits", "blocks"] {
            assert_eq!(titles(&pieces, words), titles(&whole, words), "{words:?}");
        }
        assert_eq!(titles(&pieces, ""), ["Cleat"]);
    }

    /// Telling the rows by what moved in each hand leaves them as telling
    /// each hand whole does, over hands whose cards come, go, move about
    /// and age, some for places no system lists.
    /// What sources hand on, taken a few places at a time, lists what
    /// taking each whole lists: a source's every place sends its other
    /// rows away only once all are taken, and what is handed on next waits
    /// for what is left.
    #[test]
    fn places_taken_a_piece_at_a_time_are_the_places_taken_whole() {
        let mut seed = 5u64;
        let mut next = move |below: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize % below
        };
        let state = |listing: &Listing| {
            let mut places: Vec<_> = (listing.places())
                .map(|place| {
                    let address = &place.found.address;
                    let lists: Vec<bool> =
                        (0..3).map(|from| listing.lists(address, from)).collect();
                    (address.to_string(), place.found.title.clone(), lists)
                })
                .collect();
            places.sort();
            places
        };
        let (mut whole, mut pieced) = (Listing::default(), Listing::default());
        let mut compared = 0;
        for round in 0..400 {
            let from = next(3);
            let some = |next: &mut dyn FnMut(usize) -> usize| -> Vec<Rc<Found>> {
                let count = next(12);
                (0..count)
                    .map(|_| {
                        row(
                            &format!("{:02}", next(30)),
                            &format!("t{round} {}", next(3)),
                        )
                    })
                    .collect()
            };
            let listed = some(&mut next);
            let gone: Vec<Address> = (0..next(4))
                .map(|_| Address::new("thread", format!("{:02}", next(30))))
                .collect();
            let finds = |listed: Vec<Rc<Found>>, kind: usize| match kind {
                0 => Finds::Every(listed),
                1 => Finds::Moved {
                    listed,
                    gone: gone.clone(),
                },
                _ => Finds::Part {
                    listed,
                    gone: gone.clone(),
                    new: 3,
                },
            };
            let kind = next(3);
            whole.list(from, finds(listed.clone(), kind));
            pieced.hand_on(from, finds(listed, kind));
            for _ in 0..next(3) {
                pieced.take_on(1 + next(4));
            }
            if next(3) == 0 {
                while pieced.take_on(1 + next(4)) {}
                assert_eq!(state(&pieced), state(&whole), "round {round}");
                compared += 1;
            }
        }
        assert!(compared > 100);
    }

    #[test]
    fn a_hand_told_by_what_moved_is_the_hand_told_whole() {
        use rho_dealer::rank::{Ranker, Sources};
        let mut seed = 11u64;
        let mut next = move |below: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize % below
        };
        let base = jiff::Timestamp::UNIX_EPOCH + jiff::SignedDuration::from_hours(24 * 30);
        let claim = |index: usize, minutes: usize, kind: usize| {
            let mut claim = Claim::new(
                Address::new("thread", format!("{index:03}")),
                Curve::Waiting {
                    head_start: 1.0,
                    since: base - jiff::SignedDuration::from_mins(minutes as i64),
                },
                [CardKind::Waits, CardKind::Stop("asks")][kind],
                "",
            );
            claim.title = format!("Card {index}");
            std::sync::Arc::new(claim)
        };
        // Half the places a system lists; the deal lists the others.
        let places = (0..20)
            .map(|index| thread(&format!("Thread {index}"), "project", None, false, None))
            .collect();
        let mut moved = listed(places);
        let mut whole = moved.within(|_| true);
        let mut by_moves = 0;
        let marks = rho_dealer::Saids::default();
        let mut ranker = Ranker::default();
        let mut claims: Vec<Option<Arc<Claim>>> = vec![None; 40];
        let said = |listing: &Listing| {
            let mut rows: Vec<_> = listing
                .places()
                .map(|place| {
                    let waits = place.said.waits.as_ref();
                    (
                        place.found.address.clone(),
                        waits.map(|waits| (waits.order, waits.label.clone())),
                    )
                })
                .collect();
            rows.sort();
            rows
        };
        for round in 0..200 {
            for _ in 0..1 + next(4) {
                let index = next(claims.len());
                claims[index] = match next(3) {
                    0 => None,
                    _ => Some(claim(index, next(3_000), next(2))),
                };
            }
            let now = (base + jiff::SignedDuration::from_mins(round))
                .in_tz("UTC")
                .unwrap();
            let held: Vec<Arc<Claim>> = claims.iter().flatten().cloned().collect();
            let hand = ranker.rank(
                &Sources {
                    claims: &held,
                    saids: &marks,
                    away: &rho_dealer::Away::default(),
                },
                &now,
            );
            let follows = hand.moves.as_ref().map(|moves| moves.after) == moved.dealt_hand;
            by_moves += usize::from(follows && moved.dealt_hand.is_some());
            moved.deal(&hand, usize::MAX, DEALER);
            whole.dealt_hand = None;
            whole.deal(&hand, usize::MAX, DEALER);
            assert_eq!(said(&moved), said(&whole), "round {round}");
            for words in ["", "waits", "asks", "card 1"] {
                assert_eq!(
                    titles(&moved, words),
                    titles(&whole, words),
                    "{words:?} in round {round}"
                );
            }
        }
        assert!(by_moves > 190, "{by_moves} hands told by what moved");
    }

    /// A place a card waits in and no source lists is listed by the deal;
    /// a source that lists it takes it, card and all, and when the source
    /// no longer does, the deal lists it again while the card waits.
    #[test]
    fn a_place_only_a_card_names_passes_between_the_deal_and_its_source() {
        let mut listing = Listing::default();
        listing.list(0, Finds::Every(vec![row("a", "Anchor")]));
        let hand = [saying(
            &Address::new("thread", "x"),
            "Xebec card",
            "x",
            "asks",
        )];
        say(&mut listing, HashMap::new(), &hand);
        assert_eq!(titles(&listing, ""), ["Xebec card"]);
        listing.list(0, Finds::Every(vec![row("a", "Anchor"), row("x", "Xebec")]));
        assert_eq!(
            titles(&listing, ""),
            ["Xebec"],
            "the source's row keeps the card"
        );
        assert!(listing.lists(&Address::new("thread", "x"), DEALER));
        listing.list(0, Finds::Every(vec![row("a", "Anchor")]));
        assert_eq!(titles(&listing, ""), ["Xebec card"], "the card still waits");
        assert!(!listing.lists(&Address::new("thread", "x"), DEALER));
        say(&mut listing, HashMap::new(), &[]);
        assert!(titles(&listing, "xebec").is_empty());
        assert_eq!(titles(&listing, "a"), ["Anchor"]);
    }

    /// Blank lists what waits in the deal's order, also once a row no card
    /// waits in goes and another takes its index.
    #[test]
    fn blank_keeps_the_deal_s_order_when_a_row_goes() {
        let mut listing = Listing::default();
        listing.list(
            0,
            Finds::Every(vec![
                row("a", "Anchor"),
                row("b", "Buoy"),
                row("c", "Cleat"),
                row("d", "Davit"),
            ]),
        );
        say(
            &mut listing,
            HashMap::new(),
            &[card("d", "waits"), card("b", "waits"), card("c", "waits")],
        );
        assert_eq!(titles(&listing, ""), ["Davit", "Buoy", "Cleat"]);
        listing.list(
            0,
            Finds::Moved {
                listed: Vec::new(),
                gone: vec![Address::new("thread", "a")],
            },
        );
        assert_eq!(titles(&listing, ""), ["Davit", "Buoy", "Cleat"]);
    }
}
