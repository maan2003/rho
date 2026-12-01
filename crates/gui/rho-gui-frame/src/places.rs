//! `space f`: `Places` (`window.Places`), every place by name and the
//! words remembered in messages and notes, as rho-gui listed them. The
//! systems list their places ([`System::find`](crate::System::find)); the
//! frame joins them with the cards that wait and the places the user
//! visited in one [`rho_places::places::Listing`], kept from one opening to
//! the next, and ranks them with it. Both are looked through on a thread
//! of their own, so typing never waits: the places by name for each line
//! typed come in first, and the rows for words in messages and notes come
//! in under them. Until a line's places come in, the rows of the line
//! before stay. A system with much to hand on, such as every thread once
//! the mail is read, has the frame take it in while the window is idle
//! (`Frame::places_moved`), so that opening finds little left to take.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use dioxus_native::prelude::dioxus_vdom::{ReactiveContext, ScopeId, current_scope_id};
use dioxus_native::prelude::*;
use futures::StreamExt as _;
use jiff::Timestamp;
use rho_agent_hosts::HostId;
use rho_agent_hosts::hosts::Reach;
use rho_dealer::Hand;
use rho_places::places::{Choice, Finds, LISTED, Listing, Matched, Said, Scoring};
use rho_places::{TextHit, TextQuery, TextSearch};

use crate::prompt::Shape;
use crate::ranking::Resolved;
use crate::system::{Found, FoundText, Label};
use crate::{Address, Answer, DESK, Dealt, Frame, Prompt, ShipIt};

/// What `Places` holds while it is open.
struct Open {
    listing: Rc<RefCell<Listing>>,
    /// Only the places with this label, when choosing one narrowed it.
    scope: Option<Address>,
    /// The rows for the line last asked, which every render asks again.
    answered: Option<(String, Vec<Answer>)>,
    /// The places by name for the line last ranked, which its search
    /// ranked: the rows take them rather than rank them again. Until the
    /// line typed since is ranked, its rows are these.
    named: Option<(String, Vec<Matched>)>,
    /// The words found in messages and notes for a line, once the search
    /// of them is done.
    found: Option<(String, Vec<(FoundText, Vec<Range<usize>>)>)>,
    /// Stops the search under way, which a new line makes stale.
    searching: Option<Arc<AtomicBool>>,
    frame: Frame,
    /// The hosts away as it opened, whose threads' rows say so.
    away: Vec<HostId>,
}

impl Frame {
    /// `space f`: `Places`.
    pub fn places(&self) {
        self.places_in(None);
    }

    /// `Places`, or with `scope` only the places with that label.
    fn places_in(&self, scope: Option<Label>) {
        let listing = listed(*self);
        let listing = match &scope {
            None => listing,
            Some(label) => {
                let within = listing.borrow().within(|place| {
                    place.found.address != label.address
                        && self.has_label(&place.found.address, &label.address)
                });
                Rc::new(RefCell::new(within))
            }
        };
        let question = match &scope {
            Some(label) => format!("places · :{}", label.name),
            None => "places:".to_owned(),
        };
        let open = Rc::new(RefCell::new(Open {
            listing,
            scope: scope.map(|label| label.address),
            answered: None,
            named: None,
            found: None,
            searching: None,
            frame: *self,
            away: away_hosts(*self),
        }));
        let answers = open.clone();
        let typed = open.clone();
        let chosen = open.clone();
        let searched = open.clone();
        let cancelled = open;
        self.ask(
            Prompt::new(
                question,
                move |line| answers.borrow_mut().answers(line),
                move |frame, line, answer| {
                    let mut index = answer.and_then(|answer| answer.key.parse::<usize>().ok());
                    let mut open = chosen.borrow_mut();
                    if let Some(searching) = open.searching.take() {
                        searching.store(true, Ordering::Relaxed);
                    }
                    let listing = open.listing.borrow();
                    // Typed faster than the places were ranked: `enter`
                    // takes the first for the line, as it would once they
                    // were.
                    if open.named.as_ref().is_some_and(|(asked, _)| *asked != line) {
                        let folded = line.trim().to_lowercase();
                        index = listing
                            .rank_query(&TextQuery::parse(&folded))
                            .first()
                            .map(|row| row.index);
                    }
                    let chosen = match index.and_then(|index| listing.choice(index)) {
                        Some(Choice::Place(place)) => Some(Ok(place.found.address.clone())),
                        Some(Choice::Words(found)) => Some(Err(found.clone())),
                        None => None,
                    };
                    drop(listing);
                    drop(open);
                    match chosen {
                        Some(Ok(address)) => frame.choose_place(address),
                        Some(Err(found)) => frame.open_found(found),
                        None if line.trim().is_empty() => {}
                        None => frame.echo("no match"),
                    }
                },
            )
            .chooses_row()
            .searching(move || searched.borrow().searching.is_some())
            .on_typed(move |frame, line| search(frame, &typed, line))
            .on_cancel(move |_| {
                if let Some(searching) = cancelled.borrow_mut().searching.take() {
                    searching.store(true, Ordering::Relaxed);
                }
            }),
        );
    }

    /// What choosing a place does. A label has no screen of its own:
    /// choosing one narrows `Places` to the threads it tags. Any other
    /// place opens, as it was left if it was open.
    pub fn choose_place(&self, address: Address) {
        match self
            .labels_of(&address)
            .into_iter()
            .find(|label| label.address == address)
        {
            Some(label) => self.places_in(Some(label)),
            None => self.open(address),
        }
    }

    /// Opens the place a remembered line is in, and its screen lands on
    /// that line: the message in its thread, the line in a note.
    fn open_found(&self, found: FoundText) {
        self.open(found.address.clone());
        if let Some(here) = self.here().and_then(|here| self.here_of(&here)) {
            let mut at = here.at;
            at.set(Some(found.point));
        }
    }

    /// Every place `Places` lists now, as the systems list them and the
    /// user visited them.
    pub fn listed(&self) -> Vec<Rc<Found>> {
        listed(*self)
            .borrow()
            .places()
            .map(|place| place.found.clone())
            .collect()
    }

    /// The labels `address` carries, by the system that holds it.
    pub fn labels_of(&self, address: &Address) -> Vec<Label> {
        self.system_of(address)
            .map_or_else(Vec::new, |system| system.labels(address))
    }

    /// Whether `address` carries the label at `label`.
    pub fn has_label(&self, address: &Address, label: &Address) -> bool {
        self.labels_of(address)
            .iter()
            .any(|of| of.address == *label)
    }
}

impl Open {
    fn answers(&mut self, line: &str) -> Vec<Answer> {
        if let Some((asked, answers)) = &self.answered
            && asked == line
        {
            return answers.clone();
        }
        let rows = self.rank(line);
        let listing = self.listing.borrow();
        let answers: Vec<Answer> = rows
            .iter()
            .filter_map(|row| {
                let choice = listing.choice(row.index)?;
                let away = match choice {
                    Choice::Place(place) if !self.away.is_empty() => {
                        away_on(self.frame, &self.away, &place.found.address)
                    }
                    _ => false,
                };
                Some(answer(choice, row, away))
            })
            .collect();
        drop(listing);
        self.answered = Some((line.to_owned(), answers.clone()));
        answers
    }

    /// The rows for `line`: the places by name, and under them the words
    /// found for it, once they are.
    fn rank(&mut self, line: &str) -> Vec<Matched> {
        let mut listing = self.listing.borrow_mut();
        listing.clear_text();
        let mut rows = match &self.named {
            Some((_, rows)) => rows.clone(),
            None => {
                let folded = line.trim().to_lowercase();
                listing.rank_query(&TextQuery::parse(&folded))
            }
        };
        if let Some((asked, found)) = &self.found
            && asked == line
        {
            listing.append_text(&mut rows, found.clone());
        }
        rows
    }
}

/// Finds the place words name, as `Places` would rank it first: how the
/// words after a command that acts on a place name the place it acts on
/// (`stop agent clock`). Words looked for in every place's are looked for
/// once, on a thread of their own, so typing never waits on them: until
/// they are found they find nothing, and the prompt is drawn again when
/// they are.
pub(crate) struct PlaceFinder {
    frame: Frame,
    /// The frame's listing, brought up to date when words are first
    /// looked for: a `:` line with no words after a command that takes a
    /// place never lists the places.
    listing: OnceCell<Rc<RefCell<Listing>>>,
    /// What each words found, or found to be nothing.
    found: RefCell<HashMap<String, Option<Resolved>>>,
    /// The words asked for since the last look, to be scored.
    asked: RefCell<Vec<(String, Scoring)>>,
    /// Stops the look under way.
    looking: RefCell<Option<Arc<AtomicBool>>>,
}

impl PlaceFinder {
    pub(crate) fn new(frame: Frame) -> Rc<Self> {
        Rc::new(Self {
            frame,
            listing: OnceCell::new(),
            found: RefCell::default(),
            asked: RefCell::default(),
            looking: RefCell::default(),
        })
    }

    fn listing(&self) -> &RefCell<Listing> {
        self.listing.get_or_init(|| listed(self.frame))
    }

    /// The place `words` find, once they are found; until then nothing,
    /// and they are asked for ([`Self::look`]).
    pub(crate) fn find(&self, words: &str) -> Option<Resolved> {
        if let Some(place) = self.found.borrow().get(words) {
            return place.clone();
        }
        let listing = self.listing().borrow();
        let folded = words.trim().to_lowercase();
        let query = TextQuery::parse(&folded);
        match listing.scoring(&query) {
            Some(scoring) => {
                let mut asked = self.asked.borrow_mut();
                if !asked.iter().any(|(asked, _)| asked == words) {
                    asked.push((words.to_owned(), scoring));
                }
                None
            }
            // Nothing to score: found at once.
            None => {
                let place = resolved(&listing, listing.rank_query(&query).first());
                drop(listing);
                self.found
                    .borrow_mut()
                    .insert(words.to_owned(), place.clone());
                place
            }
        }
    }

    /// Whether some words asked for are not found yet: the rows drawn are
    /// not yet the line's.
    pub(crate) fn finding(&self) -> bool {
        !self.asked.borrow().is_empty() || self.looking.borrow().is_some()
    }

    /// The place `words` find, found now if it is not yet: what `enter`
    /// acts on, however fast it came.
    pub(crate) fn find_now(&self, words: &str) -> Option<Resolved> {
        if let Some(place) = self.found.borrow().get(words) {
            return place.clone();
        }
        let listing = self.listing().borrow();
        let folded = words.trim().to_lowercase();
        let place = resolved(
            &listing,
            listing.rank_query(&TextQuery::parse(&folded)).first(),
        );
        drop(listing);
        self.found
            .borrow_mut()
            .insert(words.to_owned(), place.clone());
        place
    }

    /// Looks for the words asked for since the last look, on a thread of
    /// their own, stopping the look before; `moved` once they are found.
    pub(crate) fn look(self: &Rc<Self>, moved: impl Fn() + 'static) {
        let asked = self.asked.take();
        if asked.is_empty() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        if let Some(stopped) = self.looking.replace(Some(stop.clone())) {
            stopped.store(true, Ordering::Relaxed);
        }
        let (done, scored) = futures::channel::oneshot::channel();
        let stopped = stop.clone();
        self.frame.runtime().spawn_blocking(move || {
            let scored: Option<Vec<_>> = asked
                .into_iter()
                .map(|(words, scoring)| Some((words, scoring.score(&stopped)?)))
                .collect();
            let _ = done.send(scored);
        });
        let finder = self.clone();
        spawn(async move {
            let Ok(Some(scored)) = scored.await else {
                return;
            };
            if stop.load(Ordering::Relaxed) {
                return;
            }
            finder.looking.take();
            let listing = finder.listing().borrow();
            let mut found = finder.found.borrow_mut();
            for (words, scored) in scored {
                // Words scored in places that moved since are asked for
                // again.
                if let Some(rows) = listing.ranked(scored) {
                    found.insert(words, resolved(&listing, rows.first()));
                }
            }
            drop((listing, found));
            moved();
        });
    }
}

/// The place a row of `Places` is, as a command's row names it.
fn resolved(listing: &Listing, row: Option<&Matched>) -> Option<Resolved> {
    match listing.choice(row?.index)? {
        Choice::Place(place) => Some(Resolved {
            address: place.found.address.clone(),
            name: match place.found.description.is_empty() {
                true => place.found.title.clone(),
                false => format!("{} · {}", place.found.title, place.found.description),
            },
        }),
        Choice::Words(_) => None,
    }
}

/// Ranks the places by name for `line`, then starts the search of
/// remembered words for it, stopping what was under way for the line
/// before. Names are scored on a thread of their own when every place's
/// words are looked through, and words in messages and notes are searched
/// on one from snapshots of every system's indexes, so typing never waits
/// on either.
fn search(frame: Frame, open: &Rc<RefCell<Open>>, line: &str) {
    let scoring = {
        let mut held = open.borrow_mut();
        if let Some(searching) = held.searching.take() {
            searching.store(true, Ordering::Relaxed);
        }
        held.found = None;
        held.answered = None;
        let folded = line.trim().to_lowercase();
        let query = TextQuery::parse(&folded);
        let mut listing = held.listing.borrow_mut();
        listing.clear_text();
        let scoring = listing.scoring(&query);
        if scoring.is_none() {
            let rows = listing.rank_query(&query);
            drop(listing);
            held.named = Some((line.to_owned(), rows));
        }
        scoring
    };
    let Some(scoring) = scoring else {
        return find_words(frame, open, line);
    };
    let (done, scored) = futures::channel::oneshot::channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    open.borrow_mut().searching = Some(cancelled.clone());
    let stop = cancelled.clone();
    frame.runtime().spawn_blocking(move || {
        let _ = done.send(scoring.score(&stop));
    });
    let open = open.clone();
    let line = line.to_owned();
    spawn(async move {
        let Ok(Some(scored)) = scored.await else {
            return;
        };
        if cancelled.load(Ordering::Relaxed) {
            return;
        }
        let ranked = open.borrow().listing.borrow().ranked(scored);
        let Some(rows) = ranked else {
            // The places moved while they were scored: score them again.
            return search(frame, &open, &line);
        };
        {
            let mut held = open.borrow_mut();
            held.searching = None;
            held.answered = None;
            held.named = Some((line.clone(), rows));
        }
        // The words are being looked for before the prompt hears of the
        // places: an `enter` that waits for rows waits for them too.
        find_words(frame, &open, &line);
        frame.answers_moved();
    });
}

/// Starts the search of remembered words for `line`, in the rows its
/// places by name leave.
fn find_words(frame: Frame, open: &Rc<RefCell<Open>>, line: &str) {
    let batch = {
        let held = open.borrow();
        let folded = line.trim().to_lowercase();
        if !TextQuery::parse(&folded).wants_text() {
            return;
        }
        let Some((_, rows)) = &held.named else {
            return;
        };
        let slots = LISTED - held.listing.borrow().text_position(rows);
        let mut batch = TextSearch::new(folded, slots);
        if slots != 0 {
            for system in frame.systems() {
                system.text_sources(&mut batch);
            }
        }
        batch
    };
    if batch.is_empty() {
        return;
    }
    let cancelled = Arc::new(AtomicBool::new(false));
    open.borrow_mut().searching = Some(cancelled.clone());
    let (done, hits) = futures::channel::oneshot::channel();
    let stop = cancelled.clone();
    frame.runtime().spawn_blocking(move || {
        let _ = done.send(batch.find(&stop));
    });
    let open = open.clone();
    let line = line.to_owned();
    spawn(async move {
        let Ok(hits) = hits.await else {
            return;
        };
        if cancelled.load(Ordering::Relaxed) {
            return;
        }
        let scope = open.borrow().scope.clone();
        let found = describe(frame, hits, scope.as_ref());
        {
            let mut held = open.borrow_mut();
            held.searching = None;
            held.answered = None;
            held.found = Some((line, found));
        }
        frame.answers_moved();
    });
}

/// The rows for words found in messages and notes, by the systems whose
/// they are; within a label's scope, only those in the threads it tags.
fn describe(
    frame: Frame,
    hits: Vec<TextHit>,
    scope: Option<&Address>,
) -> Vec<(FoundText, Vec<Range<usize>>)> {
    let systems = frame.systems();
    let mut presenters: Vec<_> = systems
        .iter()
        .filter_map(|system| system.text_presenter())
        .collect();
    hits.into_iter()
        .filter_map(|hit| {
            let row = presenters.iter_mut().find_map(|describe| describe(&hit))?;
            let in_scope = scope.is_none_or(|scope| frame.has_label(&row.address, scope));
            in_scope.then_some((row, hit.marks))
        })
        .collect()
}

/// A row of `Places` as the prompt draws it, `away` when its host is; its
/// key is its choice.
fn answer(choice: Choice<'_>, row: &Matched, away: bool) -> Answer {
    let [name, detail, beside] = choice.fields();
    let [name_marks, detail_marks, beside_marks] = row.marks.clone();
    let shape = match choice {
        Choice::Place(_) => Shape::Place {
            detail: detail.to_owned(),
            detail_marks,
            word_marks: beside_marks,
            waits: choice.attention(),
            away,
        },
        Choice::Words(_) => Shape::Found {
            line: detail.to_owned(),
            line_marks: detail_marks,
        },
    };
    Answer {
        text: name.to_owned(),
        more: false,
        marks: name_marks,
        word: beside.to_owned(),
        keys: choice.key().unwrap_or_default().to_owned(),
        key: row.index.to_string(),
        shape,
    }
}

/// The frame's listing of every place, brought up to what the systems
/// list and the window says now: what the systems list, what the user
/// visited, and what waits, each with its card. Each system hands on only
/// what moved, so only that is folded again, and what is left of a long
/// listing ([`Finds::Part`]) is taken now. The desk is `tab`'s, and found
/// by name like any place.
fn listed(frame: Frame) -> Rc<RefCell<Listing>> {
    let kept = frame.kept_places();
    let mut listing = kept.listing.borrow_mut();
    let systems = frame.systems();
    for (from, system) in systems.iter().enumerate() {
        while hand_on(&mut listing, from, system.find()) {}
    }
    listing.take_on(usize::MAX);
    kept.warming.through();
    // A visited place stays reachable by name, whether or not its system
    // lists it: a transcript, a terminal or a started thread. The frame lists
    // them after the systems; the deal lists the places cards wait in.
    let own = systems.len();
    let desk = Address::new(DESK, "");
    let recent = frame.recent();
    let mut more = vec![named(
        desk.clone(),
        frame.title(&desk).unwrap_or_else(|| DESK.to_owned()),
        String::new(),
    )];
    let mut known = HashSet::from([&desk]);
    for address in &recent {
        if !listing.lists(address, own)
            && known.insert(address)
            && let Some(title) = frame.title(address)
        {
            more.push(named(address.clone(), title, String::new()));
        }
    }
    listing.list(own, Finds::Every(more.into_iter().map(Rc::new).collect()));
    kept.deal(frame, &mut listing, usize::MAX);

    let mut said: HashMap<Address, Said> = HashMap::new();
    said.entry(desk).or_default().key = Some("tab");
    for (visit, address) in recent.into_iter().enumerate() {
        said.entry(address).or_default().visit = Some(visit);
    }
    let here = frame.here();
    if let Some(here) = &here {
        said.entry(here.clone()).or_default().current = true;
    }
    {
        let attention = frame.attention();
        let now = Timestamp::now();
        for (address, held) in attention.peek().marks.minded() {
            let facts = held.facts();
            let said = said.entry(address.clone()).or_default();
            said.muted = facts.muted();
            said.snoozed = facts.snooze().is_some_and(|snooze| now < snooze.until);
        }
    }
    // Whether a skip holds a place out is the deal's to say: it holds
    // only while the place still says what was skipped.
    if let Some(Dealt(hand)) = frame.published::<Dealt>() {
        for address in &hand.peek().skipped {
            said.entry(address.clone()).or_default().skipped = true;
        }
    }
    if let Some(ShipIt(leases)) = frame.published::<ShipIt>() {
        let now = Timestamp::now();
        for (address, until) in leases.peek().iter() {
            if now < *until {
                said.entry(address.clone()).or_default().ship_it = true;
            }
        }
    }
    // A host away matters to the ranking only for a place it says is at
    // work, which `working:` no longer finds, so it is asked of those only
    // while a host is away; a row's `away` is asked of the rows shown.
    let away = away_hosts(frame);
    if !away.is_empty() {
        for place in listing.working() {
            if away_on(frame, &away, &place.found.address) {
                said.entry(place.found.address.clone()).or_default().away = true;
            }
        }
    }
    listing.say(said);
    drop(listing);
    kept.listing.clone()
}

/// The hosts away now, or needing the user: their threads' rows say
/// `away`, as the desk's do.
fn away_hosts(frame: Frame) -> Vec<HostId> {
    frame
        .hosts()
        .into_iter()
        .filter(|host| matches!(Reach::of(&host.status), Reach::Away | Reach::NeedsYou))
        .map(|host| host.id)
        .collect()
}

/// Whether the place at `address` lives on a host in `away`.
fn away_on(frame: Frame, away: &[HostId], address: &Address) -> bool {
    frame
        .system_of(address)
        .and_then(|system| system.host(address))
        .is_some_and(|host| away.contains(&host))
}

/// Hands the listing what a system found, and says whether the system has
/// more to hand on.
fn hand_on(listing: &mut Listing, from: usize, finds: Finds) -> bool {
    let more = finds.more();
    listing.hand_on(from, finds);
    more
}

/// What `Places` keeps from one opening to the next.
#[derive(Default)]
pub(crate) struct Kept {
    listing: Rc<RefCell<Listing>>,
    warming: Warming,
    /// How many times the hand moved ([`follow_the_deal`]).
    hand: Arc<AtomicU64>,
    /// The hand the listing's deal is of.
    dealt: Cell<Option<Deal>>,
}

/// How far the listing dealt the hand as it was when it moved the n-th
/// time.
#[derive(Clone, Copy, PartialEq)]
enum Deal {
    Dealing(u64),
    Dealt(u64),
}

impl Kept {
    /// Deals the hand as it is now, `left` cards at most, unless the
    /// listing dealt it already, and says whether cards are left.
    fn deal(&self, frame: Frame, listing: &mut Listing, left: usize) -> bool {
        let hand = self.hand.load(Ordering::Relaxed);
        match self.dealt.get() {
            Some(Deal::Dealt(dealt)) if dealt == hand => return false,
            Some(Deal::Dealing(dealing)) if dealing == hand => {}
            _ => listing.deal_anew(),
        }
        let dealt = frame.published::<Dealt>();
        let held = dealt.as_ref().map(|Dealt(hand)| hand.peek());
        let none = Hand::default();
        let hand_now: &Hand = held.as_deref().unwrap_or(&none);
        // The deal lists its places after the frame's own.
        let more = listing.deal(hand_now, left, frame.systems().len() + 1);
        self.dealt.set(Some(match more {
            true => Deal::Dealing(hand),
            false => Deal::Dealt(hand),
        }));
        more
    }
}

/// Follows the hand: each time it moves, the count in [`Kept`] moves at
/// once, so that an open in the same tick deals it, and the listing deals
/// it again while the window is idle, so that `Places` finds it dealt.
pub(crate) fn follow_the_deal(frame: Frame) {
    let Some(Dealt(hand)) = frame.published::<Dealt>() else {
        return;
    };
    let count = frame.kept_places().hand.clone();
    let (tell, mut moved) = futures::channel::mpsc::unbounded();
    let watch = ReactiveContext::new_with_callback(
        move || {
            count.fetch_add(1, Ordering::Relaxed);
            let _ = tell.unbounded_send(());
        },
        current_scope_id(),
        std::panic::Location::caller(),
    );
    // The watch stays subscribed: a write keeps its subscribers.
    watch.run_in(|| {
        hand.read();
    });
    spawn(async move {
        let _watch = watch;
        while moved.next().await.is_some() {
            frame.warm_from(Warm::Dealing);
        }
    });
}

/// The listing taken in while the window is idle, a slice at a time:
/// through every system, each asked until it has no more to hand on, then
/// the deal, which tells the rows the cards wait in. What moved says where it
/// starts: a system that moved, at the systems; the hand, at the deal.
#[derive(Default)]
struct Warming {
    /// Where warming is; none while it is not under way.
    at: Cell<Option<Warm>>,
    /// Asked to warm again while warming: once through, again from the
    /// earliest step asked for.
    again: Cell<Option<Warm>>,
}

/// The steps of warming, in their order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Warm {
    /// Asking the system at this index.
    Asking(usize),
    Dealing,
    /// All is through: warming ends at its next slice, or begins again.
    Through,
}

impl Warming {
    /// All is through, as `Places` took it all, what warming was asked
    /// again for too.
    fn through(&self) {
        if self.at.get().is_some() {
            self.at.set(Some(Warm::Through));
            self.again.set(None);
        }
    }
}

/// How long one slice of warming takes at most, give or take what one ask
/// of a system takes: well under a millisecond, so a key that comes
/// meanwhile waits no longer than that.
const SLICE: Duration = Duration::from_micros(250);

impl Frame {
    /// Takes in what the systems list while the window is idle, a slice at
    /// a time, rather than when `Places` or `:` next opens: a system says
    /// so when it has much to hand on, such as every thread once the mail
    /// is read ([`Finds::Part`]).
    pub fn places_moved(&self) {
        self.warm_from(Warm::Asking(0));
    }

    /// Warms from `step`, now or once what is under way is through.
    fn warm_from(&self, step: Warm) {
        let warming = &self.kept_places().warming;
        if warming.at.get().is_some() {
            let again = warming.again.get().map_or(step, |again| again.min(step));
            warming.again.set(Some(again));
            return;
        }
        warming.at.set(Some(step));
        let frame = *self;
        // Each slice waits first, so none runs in the poll of whoever
        // moved the places, which did its own work there.
        spawn(async move {
            loop {
                let _ = frame
                    .runtime()
                    .spawn(async { tokio::time::sleep(Duration::from_millis(1)).await })
                    .await;
                match warm(frame) {
                    Slice::More => {}
                    Slice::Held => frame.unprompted().await,
                    Slice::Done => break,
                }
            }
        });
    }

    /// Waits until no prompt is open.
    async fn unprompted(&self) {
        loop {
            let (tell, mut told) = futures::channel::mpsc::unbounded();
            let watch = ReactiveContext::new_with_callback(
                move || {
                    let _ = tell.unbounded_send(());
                },
                ScopeId::ROOT,
                std::panic::Location::caller(),
            );
            if !watch.run_in(|| self.is_asking()) {
                return;
            }
            told.next().await;
        }
    }
}

/// What one slice of warming leaves.
enum Slice {
    /// More is left.
    More,
    /// An open `Places` or `:` holds the listing: more is left once it
    /// closes.
    Held,
    Done,
}

/// One slice of warming.
fn warm(frame: Frame) -> Slice {
    let kept = frame.kept_places();
    let warming = &kept.warming;
    // An open `Places` or `:` holds the listing and the rows it showed by
    // their place in it: they stay until it closes.
    if Rc::strong_count(&kept.listing) > 1 {
        return Slice::Held;
    }
    let started = Instant::now();
    let systems = frame.systems();
    let mut listing = kept.listing.borrow_mut();
    while let Some(at) = warming.at.get() {
        let next = match at {
            Warm::Through => warming.again.take(),
            _ if started.elapsed() >= SLICE => return Slice::More,
            _ if listing.take_on(TAKEN) => Some(at),
            Warm::Asking(from) => Some(match systems.get(from) {
                Some(system) if hand_on(&mut listing, from, system.find()) => at,
                Some(_) => Warm::Asking(from + 1),
                None => Warm::Dealing,
            }),
            Warm::Dealing => Some(match kept.deal(frame, &mut listing, DEALT) {
                true => at,
                false => Warm::Through,
            }),
        };
        warming.at.set(next);
    }
    Slice::Done
}

/// How many places one piece takes of what a system handed on, folding
/// the words of each, a few microseconds each.
const TAKEN: usize = 32;

/// How many cards one piece of the deal tells, a few microseconds each.
const DEALT: usize = 32;

fn named(address: Address, title: String, description: String) -> Found {
    Found {
        address,
        title,
        description,
        thread: None,
        recency: 0,
        also: Vec::new(),
    }
}
