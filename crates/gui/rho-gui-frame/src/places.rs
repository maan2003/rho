//! `space f`: `Places` (`window.Places`), every place by name and the
//! words remembered in messages and notes, as rho-gui listed them. The
//! systems list their places ([`System::find`]); the frame joins them
//! with the cards that wait and the places the user visited, and ranks
//! them with [`rho_places::places::Listing`]. Words in messages and notes
//! are searched on a thread of their own while the names show at once;
//! their rows come in under the names.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use dioxus_native::prelude::*;
use jiff::Timestamp;
use rho_agent_hosts::hosts::Reach;
use rho_agent_types::ThreadWork;
use rho_dealer::Card;
use rho_dealer::rank::CardKind;
use rho_places::places::{Choice, LISTED, Listing, Matched, Place, PlaceState};
use rho_places::{TextHit, TextQuery, TextSearch};

use crate::prompt::Shape;
use crate::ranking::Resolved;
use crate::system::{Found, FoundText, Project, System};
use crate::{Address, Answer, DESK, Dealt, Frame, HostView, Prompt};

/// What `Places` holds while it is open.
struct Open {
    listing: Listing,
    /// Only the places in this project, when choosing one narrowed it.
    scope: Option<Address>,
    /// The rows for the line last asked, which every render asks again.
    answered: Option<(String, Vec<Answer>)>,
    /// The places by name for the line just typed, which its search
    /// ranked: the rows take them rather than rank them again.
    named: Option<(String, Vec<Matched>)>,
    /// The words found in messages and notes for a line, once the search
    /// of them is done.
    found: Option<(String, Vec<(FoundText, Vec<Range<usize>>)>)>,
    /// Stops the search under way, which a new line makes stale.
    searching: Option<Arc<AtomicBool>>,
}

impl Frame {
    /// `space f`: `Places`.
    pub fn places(&self) {
        self.places_in(None);
    }

    /// `Places`, or with `scope` only the places in that project.
    fn places_in(&self, scope: Option<Project>) {
        let places = place_rows(*self, scope.as_ref());
        let mut listing = self.with_folds(|folds| Listing::new(places, folds));
        listing.desk = self.here().is_some_and(|here| here.kind() == DESK);
        let question = match &scope {
            Some(project) => format!("places · {}:", project.name),
            None => "places:".to_owned(),
        };
        let open = Rc::new(RefCell::new(Open {
            listing,
            scope: scope.map(|project| project.address),
            answered: None,
            named: None,
            found: None,
            searching: None,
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
                    let index = answer.and_then(|answer| answer.key.parse::<usize>().ok());
                    let mut open = chosen.borrow_mut();
                    if let Some(searching) = open.searching.take() {
                        searching.store(true, Ordering::Relaxed);
                    }
                    match index.and_then(|index| open.listing.choices.get(index)) {
                        Some(Choice::Place(place)) => {
                            let address = place.found.address.clone();
                            drop(open);
                            frame.choose_place(address);
                        }
                        Some(Choice::Words(found)) => {
                            let found = found.clone();
                            drop(open);
                            frame.open_found(found);
                        }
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

    /// What choosing a place does. A project has no screen of its own:
    /// choosing one narrows `Places` to its threads. Any other place
    /// opens, as it was left if it was open.
    fn choose_place(&self, address: Address) {
        match self.project_of(&address) {
            Some(project) if project.address == address => self.places_in(Some(project)),
            _ => self.open(address),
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

    /// The project `address` is in, by the system that holds it.
    pub fn project_of(&self, address: &Address) -> Option<Project> {
        self.system_of(address)?.project(address)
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
        let answers: Vec<Answer> = rows
            .iter()
            .map(|row| answer(&self.listing.choices[row.index], row))
            .collect();
        self.answered = Some((line.to_owned(), answers.clone()));
        answers
    }

    /// The rows for `line`: the places by name, and under them the words
    /// found for it, once they are.
    fn rank(&mut self, line: &str) -> Vec<Matched> {
        self.listing.clear_text();
        let mut rows = match self.named.take() {
            Some((asked, rows)) if asked == line => rows,
            _ => {
                let folded = line.trim().to_lowercase();
                self.listing.rank_query(&TextQuery::parse(&folded))
            }
        };
        if let Some((asked, found)) = &self.found
            && asked == line
        {
            self.listing.append_text(&mut rows, found.clone());
        }
        rows
    }
}

/// Finds the place words name, as `Places` would rank it first: how the
/// words after a command that acts on a place name the place it acts on
/// (`stop agent clock`). Each line is answered once.
pub(crate) fn find_place(frame: Frame) -> impl Fn(&str) -> Option<Resolved> {
    let places = place_rows(frame, None);
    let listing = frame.with_folds(|folds| Listing::new(places, folds));
    let found = RefCell::new(HashMap::<String, Option<Resolved>>::new());
    move |words| {
        if let Some(place) = found.borrow().get(words) {
            return place.clone();
        }
        let query = words.trim().to_lowercase();
        let place = listing
            .rank_query(&TextQuery::parse(&query))
            .into_iter()
            .next()
            .and_then(|row| match &listing.choices[row.index] {
                Choice::Place(place) => Some(Resolved {
                    address: place.found.address.clone(),
                    name: match place.found.description.is_empty() {
                        true => place.found.title.clone(),
                        false => format!("{} · {}", place.found.title, place.found.description),
                    },
                }),
                Choice::Words(_) => None,
            });
        found.borrow_mut().insert(words.to_owned(), place.clone());
        place
    }
}

/// Starts the search of remembered words for `line`, stopping the one
/// before: on a thread of its own, from snapshots of every system's
/// indexes, so typing never waits on it.
fn search(frame: Frame, open: &Rc<RefCell<Open>>, line: &str) {
    let batch = {
        let mut held = open.borrow_mut();
        if let Some(searching) = held.searching.take() {
            searching.store(true, Ordering::Relaxed);
        }
        held.found = None;
        held.answered = None;
        let folded = line.trim().to_lowercase();
        let query = TextQuery::parse(&folded);
        if !query.wants_text() {
            return;
        }
        held.listing.clear_text();
        let rows = held.listing.rank_query(&query);
        let slots = LISTED - held.listing.text_position(&rows);
        held.named = Some((line.to_owned(), rows));
        let mut batch = TextSearch::new(folded.clone(), slots);
        if slots != 0 {
            let here = frame.here();
            for system in frame.systems() {
                system.text_sources(&mut batch, here.as_ref());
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
/// they are; within a project's scope, only those in its threads.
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
            let in_scope = scope.is_none_or(|scope| {
                frame
                    .project_of(&row.address)
                    .is_some_and(|project| project.address == *scope)
            });
            in_scope.then_some((row, hit.marks))
        })
        .collect()
}

/// A row of `Places` as the prompt draws it; its key is its choice.
fn answer(choice: &Choice, row: &Matched) -> Answer {
    let [name, detail, beside] = choice.fields();
    let [name_marks, detail_marks, beside_marks] = row.marks.clone();
    let shape = match choice {
        Choice::Place(_) => Shape::Place {
            detail: detail.to_owned(),
            detail_marks,
            word_marks: beside_marks,
            waits: choice.attention(),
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

/// Every place `Places` lists, or with `scope` only those in that
/// project: what the systems list, what the user visited, and what waits,
/// each with its card and its states. The desk is `tab`'s, and found by
/// name like any place.
fn place_rows(frame: Frame, scope: Option<&Project>) -> Vec<Place> {
    let desk = Address::new(DESK, "");
    let in_scope = |address: &Address| {
        *address != desk
            && scope.is_none_or(|scope| {
                *address != scope.address
                    && frame
                        .project_of(address)
                        .is_some_and(|project| project.address == scope.address)
            })
    };
    // Each row with the system it is from, which says what host it is on.
    let mut found: Vec<(Rc<Found>, Option<Rc<dyn System>>)> = Vec::new();
    for system in frame.systems() {
        found.extend(
            system
                .find()
                .into_iter()
                .filter(|place| in_scope(&place.address))
                .map(|place| (place, Some(system.clone()))),
        );
    }
    // A visited place stays reachable by name, whether or not its system
    // lists it: a transcript, a terminal or a sent idea; so does a place a
    // card waits in.
    let recent = frame.recent();
    let hand = frame
        .published::<Dealt>()
        .map(|Dealt(hand)| hand.read().clone())
        .unwrap_or_default();
    let mut more = Vec::new();
    {
        let mut known: HashSet<&Address> = found.iter().map(|(place, _)| &place.address).collect();
        for address in &recent {
            if in_scope(address)
                && !known.contains(address)
                && let Some(title) = frame.title(address)
            {
                known.insert(address);
                more.push(named(address.clone(), title, String::new()));
            }
        }
        for card in &hand.cards {
            if in_scope(&card.address) && known.insert(&card.address) {
                more.push(named(
                    card.address.clone(),
                    card.title.clone(),
                    card.context.clone(),
                ));
            }
        }
    }
    if scope.is_none() {
        more.insert(
            0,
            named(
                desk.clone(),
                frame.title(&desk).unwrap_or_else(|| DESK.to_owned()),
                String::new(),
            ),
        );
    }
    found.extend(more.into_iter().map(|place| {
        let system = frame.system_of(&place.address);
        (Rc::new(place), system)
    }));
    let cards: HashMap<&Address, (usize, &Card)> = hand
        .cards
        .iter()
        .enumerate()
        .map(|(rank, card)| (&card.address, (rank, card)))
        .collect();
    let visits: HashMap<&Address, usize> = recent
        .iter()
        .enumerate()
        .map(|(rank, address)| (address, rank))
        .collect();
    // Which host a place is on is asked only while one is away.
    let away_hosts: Vec<HostView> = frame
        .hosts()
        .into_iter()
        .filter(|host| matches!(Reach::of(&host.status), Reach::Away | Reach::NeedsYou))
        .collect();
    let here = frame.here();
    let attention = frame.attention();
    let attention = attention.peek();
    let now = Timestamp::now();
    // With nothing typed, waiting places keep the deal's own order, ahead
    // of the rest in the order their systems gave them.
    let mut waiting = Vec::new();
    let mut rest = Vec::with_capacity(found.len());
    for (found, system) in found {
        let card = cards.get(&found.address).copied();
        // A host away matters only to a place it says is at work.
        let working = found.thread.as_ref().and_then(|thread| thread.work) == Some(ThreadWork::Working);
        let away = (working && !away_hosts.is_empty())
            .then(|| system?.host(&found.address))
            .flatten()
            .and_then(|host| away_hosts.iter().find(|view| view.id == host))
            .map(|host| format!("{} away", host.name));
        let facts = attention.marks.get(&found.address).facts();
        let work = found.thread.as_ref().and_then(|thread| thread.work);
        let states = states(
            work,
            card.map(|(_, card)| card),
            away.is_some(),
            facts.muted(),
            facts.snooze().is_some_and(|snooze| now < snooze.until),
        );
        let place = Place {
            key: (found.address == desk).then_some("tab"),
            visit: visits.get(&found.address).copied(),
            visited_ms: None,
            current: here.as_ref() == Some(&found.address),
            card: card.map(|(_, card)| card.clone()),
            found,
            states,
            away,
        };
        match card {
            Some((rank, _)) => waiting.push((rank, place)),
            None => rest.push(place),
        }
    }
    waiting.sort_by_key(|(rank, _)| *rank);
    waiting.into_iter().map(|(_, place)| place).chain(rest).collect()
}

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

/// The states `Places` finds a place under (`working:`, `stopped:`,
/// `muted:`, `snoozed:`): what its host last said its agents do, unless
/// that host is away, what the deal holds of it, and what the user said
/// about it.
fn states(
    work: Option<ThreadWork>,
    card: Option<&Card>,
    away: bool,
    muted: bool,
    snoozed: bool,
) -> Vec<PlaceState> {
    let stopped = work == Some(ThreadWork::StoppedByYou)
        || card.is_some_and(|card| matches!(card.kind, CardKind::Stop(_)));
    [
        (
            PlaceState::Working,
            work == Some(ThreadWork::Working) && !away,
        ),
        (PlaceState::Stopped, stopped),
        (PlaceState::Muted, muted),
        (PlaceState::Snoozed, snoozed),
    ]
    .into_iter()
    .filter_map(|(state, holds)| holds.then_some(state))
    .collect()
}
