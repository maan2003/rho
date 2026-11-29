//! The desk system: the hand every screen deals from, the verdicts, and
//! the places it owns, the desk itself and the usage charts.
//!
//! The frame holds no queue. The hand is ranked afresh when anything it
//! read moves (what any system claims, what the user said in the frame's
//! ledger, the skips) or the time its words next change comes: at once
//! after a rest, and in a run of wakes at most every
//! [`RANK_AT_MOST_EVERY`], as a host catching up writes its mail hundreds
//! of times a minute. A rank asks again only the systems whose
//! reads moved ([`Claimed`]), and the desk's [`Ranker`] reads again only
//! the claims and marks that moved. A pull passes over the card in view
//! and opens the top of the rest. A verdict
//! is a fact in the ledger; `space u` takes the last one back by
//! retracting it, and takes a skip back by forgetting it.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use dioxus_native::prelude::dioxus_vdom::{ReactiveContext, current_scope_id};
use dioxus_native::prelude::*;
use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender};
use jiff::{SignedDuration, Timestamp, Zoned};
use rho_agent_hosts::HostId;
use rho_agent_hosts::hosts::{HostsAway, Reach};
use rho_agents_client::charts::UsageChart;
use rho_dealer::awake::Awake;
use rho_dealer::facts::Seen;
use rho_dealer::focus::DealerFocus;
use rho_dealer::rank::{CardKind, Hand, Ranker};
use rho_dealer::signal::Signals;
use rho_dealer::when::{CLEAR_SNOOZE, read_snooze, snooze_preview, snooze_said};
use rho_dealer::{Address, Addressed as _, Card, Claim, Until};
use rho_gui_frame::{
    CardHere, Command, DEAL_NEXT, DESK, Dealt, Finds, FocusNote, Found, Frame, Lamp, Project,
    ScreenProps, System, Target, Via,
};
use rho_ledger::attention::{Attention, Said, Takeback, Taken, Verdict, Write};

use crate::chart::{self, Answers};
use crate::claimed::Claimed;
use crate::deal::{self, Pull};
use crate::desk::DeskScreen;
use crate::spell::{DONE, MUTE, OPEN_USAGE, SNOOZE_THREAD, UNDO, UNMUTE, UNSNOOZE_THREAD};

/// What `done` and `mute` say on a thread whose push waits: those answer
/// a push, not done.
const PUSH_WAITS: &str = "a push waits · space a approves, space x denies";

/// The longest the hand goes unranked with nobody touching anything: a
/// claim's recency bonus fades by the minute.
const RANK_AT_LEAST_EVERY: Duration = Duration::from_secs(60);
/// The least time between two ranks in a run of wakes; the first wake
/// after a rest ranks at once. What waits is seen this much late at
/// worst; a pull and a verdict rank afresh themselves.
const RANK_AT_MOST_EVERY: Duration = Duration::from_millis(250);

/// The desk's state, which its screens and its system share. Cheap to
/// copy into closures; given to the screens as context.
#[derive(Clone, Copy)]
pub(crate) struct Desk {
    pub(crate) frame: Frame,
    /// The ranking as of the last rank ([`Desk::rank`]).
    pub(crate) hand: Signal<Hand>,
    /// What the hosts answered for the charts.
    pub(crate) answers: Signal<Answers>,
    /// Whether the lamp is lit: a card waits elsewhere, past the lamp's
    /// line ([`Desk::hear`]).
    pub(crate) lamp: Signal<bool>,
    /// Sounds the chime, once for each card that crosses its line.
    chime: fn(),
    /// Hears each rank of [`Desk::rank`], for the performance report.
    ranked: fn(Ranked),
    /// What the deal, the lamp and the chime answer to, as this device
    /// keeps it ([`crate::focus`]).
    pub(crate) focus: Signal<DealerFocus>,
    /// What the status bar says of the focus while it holds, as of the
    /// last rank: a quiet's minutes count down.
    focus_note: Signal<Option<String>>,
    /// What every system claims, as they last said it.
    claimed: CopyValue<Claimed>,
    /// What the last rank read, for the next ([`Ranker`]).
    ranker: CopyValue<Ranker>,
}

/// One rank of the desk's hand, as a performance report
/// carries it: what woke it, and what it cost the window's thread.
#[derive(Clone, Debug)]
pub struct Ranked {
    pub at: Instant,
    /// Everything that moved since the last rank.
    pub woke: Vec<Woke>,
    /// Asking the systems whose reads moved for their claims.
    pub claimed: Duration,
    /// Ranking every claim, and hearing the hand for the lamp and chime.
    pub ranked: Duration,
}

/// What woke a rank.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Woke {
    /// The window started.
    Start,
    /// What the claims of the system that owns these kinds read.
    System(&'static [&'static str]),
    /// What the rank itself read: the ledger, the focus, the hosts, the
    /// screen in view.
    Rank,
    /// The time the hand next changes came, or the most it waits.
    Clock,
}

/// Makes the desk system at the window's root; `chime` is what sounds
/// when a card crosses the chime's line, which the binary picks for the
/// device, and `ranked` hears each rank.
pub fn make(frame: Frame, chime: fn(), ranked: fn(Ranked)) -> Rc<dyn System> {
    let (woke, moved) = futures::channel::mpsc::unbounded();
    let desk = Desk {
        frame,
        hand: Signal::new(Hand::default()),
        answers: Signal::new(Answers::default()),
        lamp: Signal::new(false),
        chime,
        ranked,
        focus: Signal::new(crate::focus::load(&frame.db())),
        focus_note: Signal::new(None),
        claimed: CopyValue::new(Claimed::new(woke.clone())),
        ranker: CopyValue::new(Ranker::default()),
    };
    provide_context(desk);
    frame.publish(Dealt(desk.hand));
    frame.publish(Lamp(desk.lamp));
    frame.publish(FocusNote(desk.focus_note));
    spawn(desk.rank(woke, moved));
    Rc::new(DeskSystem { desk })
}

/// How long a wake at `now` waits to rank: at once after a rest, and in a
/// run of wakes (the last came less than [`RANK_AT_MOST_EVERY`] ago)
/// until that long after the last rank, at `ranked_at`.
fn held_for(woke_at: Option<Instant>, ranked_at: Instant, now: Instant) -> Duration {
    let in_run = woke_at.is_some_and(|at| now.duration_since(at) < RANK_AT_MOST_EVERY);
    match in_run {
        true => RANK_AT_MOST_EVERY.saturating_sub(now.duration_since(ranked_at)),
        false => Duration::ZERO,
    }
}

/// `claims` ranked against what the user said, by `ranker`.
fn rank_claims(frame: Frame, ranker: &mut Ranker, claims: &[Rc<Claim>], now: &Zoned) -> Hand {
    let attention = frame.attention();
    let attention = attention.read();
    deal::rank(ranker, claims, &attention.marks, &attention.skips, now)
}

impl Desk {
    /// Keeps [`Desk::hand`] ranked. The first rank comes once the window
    /// runs: the systems are still being made when the desk is. `moved`
    /// hears what `woke` says: a system's claims or the rank's own reads
    /// moved.
    async fn rank(self, woke: UnboundedSender<()>, mut moved: UnboundedReceiver<()>) {
        // Set when what the rank itself read moves.
        let read_moved = Arc::new(AtomicBool::new(false));
        let watch = ReactiveContext::new_with_callback(
            {
                let read_moved = read_moved.clone();
                move || {
                    read_moved.store(true, Ordering::Relaxed);
                    let _ = woke.unbounded_send(());
                }
            },
            current_scope_id(),
            std::panic::Location::caller(),
        );
        let mut hand = self.hand;
        let mut signals = Signals::default();
        let mut awake = Awake::default();
        let mut by = vec![Woke::Start];
        // When the last wake came, the clock's included, or was let rank.
        let mut woke_at = None;
        loop {
            let (ranked, rings, focus_changes) = watch.reset_and_run_in(|| {
                let now = Zoned::now();
                let at = Instant::now();
                let claims = self.claims();
                let claimed = at.elapsed();
                let ranked = self.rank_claims(&claims, &now);
                let rings = self.hear(&mut signals, &mut awake, &ranked, &claims, &now);
                (self.ranked)(Ranked {
                    at,
                    woke: std::mem::take(&mut by),
                    claimed,
                    ranked: at.elapsed() - claimed,
                });
                // Read here, so a new focus ranks afresh.
                let focus = self.focus.read().clone();
                let note = self.focus_note(now.timestamp());
                let mut held = self.focus_note;
                if *held.peek() != note {
                    held.set(note);
                }
                (ranked, rings, focus.next_change(now.timestamp()))
            });
            if rings {
                (self.chime)();
            }
            let ranked_at = Instant::now();
            let next_change = [ranked.next_change, focus_changes]
                .into_iter()
                .flatten()
                .min();
            if *hand.peek() != ranked {
                hand.set(ranked);
            }
            let by_itself = next_change
                .and_then(|at| Duration::try_from(Timestamp::now().duration_until(at)).ok())
                .unwrap_or(RANK_AT_LEAST_EVERY)
                .min(RANK_AT_LEAST_EVERY);
            let due = ranked_at + by_itself;
            by = loop {
                let clock = self.sleep(due.saturating_duration_since(Instant::now()));
                futures::pin_mut!(clock);
                futures::future::select(moved.next(), clock).await;
                let hold = held_for(woke_at, ranked_at, Instant::now());
                if !hold.is_zero() {
                    self.sleep(hold).await;
                }
                // The wakes it held for are part of the run.
                woke_at = Some(Instant::now());
                // What moved while it rested is in this rank.
                while moved.try_recv().is_ok() {}
                let mut by: Vec<Woke> = self
                    .claimed
                    .peek()
                    .moved()
                    .into_iter()
                    .map(Woke::System)
                    .collect();
                if read_moved.swap(false, Ordering::Relaxed) {
                    by.push(Woke::Rank);
                }
                if by.is_empty() {
                    by.push(Woke::Clock);
                }
                // A system asked again that claims as it did moves nothing
                // the rank reads, such as a draft typed in a thread.
                let systems_only = by.iter().all(|woke| matches!(woke, Woke::System(_)));
                if !systems_only || self.claims_moved() {
                    break by;
                }
            };
        }
    }

    /// Every system's claims now ([`Claimed`]).
    fn claims(self) -> Vec<Rc<Claim>> {
        self.claims_moved();
        self.claimed.peek().claims()
    }

    /// Asks again the systems whose reads moved, and says whether any
    /// claims differently.
    fn claims_moved(self) -> bool {
        let mut claimed = self.claimed;
        claimed.write().refresh(self.frame)
    }

    /// `claims` ranked against what the user said, by the desk's ranker.
    fn rank_claims(self, claims: &[Rc<Claim>], now: &Zoned) -> Hand {
        let mut ranker = self.ranker;
        rank_claims(self.frame, &mut ranker.write(), claims, now)
    }

    /// Every system's claims, ranked against what the user said, now.
    fn rank_now(self) -> Hand {
        let now = Zoned::now();
        self.rank_claims(&self.claims(), &now)
    }

    /// Hears `hand` for the lamp and the chime, and says whether the chime
    /// rings. A card signals only where it cannot already be read: never
    /// on the desk, which shows the whole hand, nor the card in view, nor
    /// one an away host's cache holds, which is only what the host last
    /// said. The chime hears the hand as if the window had not slept, so a
    /// night asleep does not ring the moment the window wakes.
    fn hear(
        self,
        signals: &mut Signals,
        awake: &mut Awake,
        hand: &Hand,
        claims: &[Rc<Claim>],
        now: &Zoned,
    ) -> bool {
        awake.observe_now();
        let awake_hand = awake.has_slept().then(|| {
            let claims: Vec<Rc<Claim>> = claims
                .iter()
                .map(|claim| {
                    let mut claim = Claim::clone(claim);
                    claim.curve = claim.curve.awake(|since| awake.slept_since(since));
                    Rc::new(claim)
                })
                .collect();
            // Claims made for the hearing only: the desk's ranker keeps
            // what it read for the claims the systems keep.
            rank_claims(self.frame, &mut Ranker::default(), &claims, now)
        });
        let on_desk = self.frame.here().is_some_and(|here| here.kind() == DESK);
        let in_view = self.in_view();
        let away = self.away_hosts();
        let heard = signals.hear(hand, awake_hand.as_ref().unwrap_or(hand), |card| {
            !on_desk
                && Some(card.address()) != in_view.as_ref()
                && self.admits(card.address(), now.timestamp())
                && !self
                    .host_of(card.address())
                    .is_some_and(|host| away.contains(&host))
        });
        let mut lamp = self.lamp;
        if *lamp.peek() != heard.lamp {
            lamp.set(heard.lamp);
        }
        heard.crossed.is_some()
    }

    /// Waits `wait` on the runtime's clock: the window's thread is outside
    /// the runtime, so the timer is made on it.
    async fn sleep(self, wait: Duration) {
        let _ = self
            .frame
            .runtime()
            .spawn(async move { tokio::time::sleep(wait).await })
            .await;
    }

    /// The card the screen in view is, when it is a thread or a note: a
    /// verdict on it puts the screen away.
    fn own_card(&self) -> Option<Address> {
        match self.frame.card_here() {
            CardHere::Itself | CardHere::Reminder => self.frame.here(),
            CardHere::Inspected | CardHere::None => None,
        }
    }

    /// The card the reader is on: the screen in view's own, or the waiting
    /// card a screen that looks into one (a transcript, its terminal) was
    /// opened from. A verdict lands on it and a pull passes over it.
    fn in_view(&self) -> Option<Address> {
        match self.frame.card_here() {
            CardHere::Inspected => self
                .frame
                .inspected()
                .filter(|address| self.card(address).is_some()),
            CardHere::Itself | CardHere::Reminder | CardHere::None => self.own_card(),
        }
    }

    /// The thread the reader is on, waiting or not, or the waiting one a
    /// screen looks into; never a note.
    fn thread_here(&self) -> Option<Address> {
        match self.frame.card_here() {
            CardHere::Itself | CardHere::Inspected => self.in_view(),
            CardHere::Reminder | CardHere::None => None,
        }
    }

    fn card(&self, address: &Address) -> Option<Card> {
        self.hand
            .peek()
            .cards
            .iter()
            .find(|card| card.address() == address)
            .cloned()
    }

    /// The card in view, while it waits.
    fn waiting_here(&self) -> Option<Card> {
        self.card(&self.in_view()?)
    }

    fn snoozed(&self, address: &Address) -> bool {
        self.frame
            .attention()
            .peek()
            .marks
            .get(address)
            .facts()
            .snooze()
            .is_some_and(|snooze| snooze.until > Timestamp::now())
    }

    fn muted(&self, address: &Address) -> bool {
        self.frame
            .attention()
            .peek()
            .marks
            .get(address)
            .facts()
            .muted()
    }

    /// What the echo line calls a card: a note by its first line, anything
    /// else by the name its system gives it, or the card's title.
    pub(crate) fn called(&self, address: &Address) -> String {
        let attention = self.frame.attention();
        let title = attention.peek().marks.get(address).title().to_owned();
        if !title.is_empty() {
            return title;
        }
        self.frame
            .title(address)
            .or_else(|| self.card(address).map(|card| card.title().to_owned()))
            .unwrap_or_else(|| address.key().to_owned())
    }

    /// The host `address` lives on, if a host's.
    pub(crate) fn host_of(&self, address: &Address) -> Option<HostId> {
        self.frame
            .systems()
            .iter()
            .find_map(|system| system.host(address))
    }

    /// The hosts away now, whose cards are only what they last said.
    pub(crate) fn away_hosts(&self) -> Vec<HostId> {
        self.frame
            .hosts()
            .into_iter()
            .filter(|view| matches!(Reach::of(&view.status), Reach::Away | Reach::NeedsYou))
            .map(|view| view.id)
            .collect()
    }

    /// The project a card is in, as the window calls it: the card's
    /// context, unless that only names the host of a thread in no project.
    pub(crate) fn project(&self, address: &Address) -> Option<Project> {
        self.frame
            .systems()
            .iter()
            .find_map(|system| system.project(address))
    }

    /// What the echo line says when a pull finds nothing to deal, and,
    /// calmly, which hosts are away, so an empty deal is not taken for an
    /// empty desk.
    fn nothing_waits(&self) -> String {
        let focus = match self.focus_now(Timestamp::now()) {
            DealerFocus::Project(project) => Some(self.project_name(&project)),
            DealerFocus::All | DealerFocus::QuietUntil(_) => None,
        };
        let hosts = self.frame.hosts();
        HostsAway::from_statuses(hosts.iter().map(|host| (host.name.as_str(), &host.status)))
            .nothing_waits(focus.as_deref())
    }

    fn open_desk(&self) {
        if self.frame.here().is_none_or(|here| here.kind() != DESK) {
            self.frame.open(Address::new(DESK, ""));
        }
    }

    /// `space-j`: rank everything, pass over the card in view, and open
    /// the top of the rest. With nothing to deal, the desk opens and the
    /// echo line says so. The card in view that is all that waits stays.
    pub(crate) fn pull(self) {
        // A quiet holds every card until it ends: the desk shows, the echo
        // says how long is left, and nothing is skipped.
        if let Some(quiet) = self.focus.peek().quiet_left(Timestamp::now()) {
            self.open_desk();
            return self.frame.echo(quiet);
        }
        let in_view = self.in_view();
        // Only what the focus lets deal is dealt; the desk keeps the hand.
        let mut hand = self.rank_now();
        let now = Timestamp::now();
        hand.cards.retain(|card| self.admits(card.address(), now));
        match deal::pull(&hand, in_view.as_ref()) {
            Pull::Only(card) => self.frame.echo(format!(
                "only waiting card: {}",
                self.called(card.address())
            )),
            Pull::Deal { next, skip } => {
                let skipped = skip.map(|card| {
                    let mut attention = self.frame.attention();
                    attention.write().skips.skip(
                        card.address().clone(),
                        card.cursor().to_owned(),
                        Timestamp::now(),
                    );
                    attention.write().said.push(Said {
                        verb: "skip".to_owned(),
                        address: card.address().clone(),
                        taken: Taken::Skip,
                    });
                    self.called(card.address())
                });
                match next {
                    Some(card) => {
                        self.frame.open(card.address().clone());
                        if let Some(called) = skipped {
                            self.frame.echo(format!("skipped: {called}"));
                        }
                    }
                    None => {
                        self.open_desk();
                        self.frame.echo(self.nothing_waits());
                    }
                }
            }
        }
    }

    /// A verdict on `address`, said in `verb`'s words. When the card was
    /// the screen in view, the next card opens; anywhere else the user
    /// stays where they are.
    fn verdict(self, address: &Address, verdict: Verdict, verb: String) {
        let waited = self.card(address);
        let called = self.called(address);
        let seen = waited.as_ref().map_or(Seen::Whole, |card| card.seen());
        let fact = Attention::fact(address, &verdict, seen);
        let takeback = self.frame.say(vec![Write::Fact(fact)]);
        let mut attention = self.frame.attention();
        let mut attention = attention.write();
        attention.skips.clear(address);
        attention
            .said
            .push(Said::facts(verb.clone(), address.clone(), takeback));
        drop(attention);
        let said = format!("{verb}: {called}");
        if matches!(verdict, Verdict::Unmute) || waited.is_none() {
            return self.frame.echo(said);
        }
        self.put_away(address, said);
    }

    /// Says `said`, and when the screen in view is the card at `address`,
    /// deals the next; the last card put away says the deal is empty too.
    fn put_away(self, address: &Address, said: String) {
        if self.own_card().as_ref() != Some(address) {
            return self.frame.echo(said);
        }
        match self.rank_now().top(Some(address)) {
            Some(card) => {
                self.frame.open(card.address().clone());
                self.frame.echo(said);
            }
            None => {
                self.open_desk();
                self.frame
                    .echo(format!("{said} · {}", self.nothing_waits()));
            }
        }
    }

    fn done(self) {
        let Some(card) = self.waiting_here() else {
            return self.frame.echo("done: not waiting here");
        };
        if matches!(card.kind(), CardKind::Approve(_)) {
            return self.frame.echo(format!("done: {PUSH_WAITS}"));
        }
        self.verdict(card.address(), Verdict::Done, "done".to_owned());
    }

    fn mute(self) {
        if self.frame.card_here() == CardHere::Reminder {
            return self.frame.echo("mute: a note is never muted");
        }
        let Some(thread) = self.thread_here() else {
            return self.frame.echo("mute: no thread here");
        };
        if self
            .card(&thread)
            .is_some_and(|card| matches!(card.kind(), CardKind::Approve(_)))
        {
            return self.frame.echo(format!("mute: {PUSH_WAITS}"));
        }
        self.verdict(&thread, Verdict::Mute, "mute".to_owned());
    }

    fn unmute(self) {
        match self.thread_here().filter(|thread| self.muted(thread)) {
            Some(thread) => self.verdict(&thread, Verdict::Unmute, "unmuted".to_owned()),
            None => self
                .frame
                .echo("unmute: nothing muted here · open the muted thread first"),
        }
    }

    /// The thread a `snooze thread` lands on: the thread in view, while it
    /// waits or sleeps.
    fn snoozable(&self) -> Option<Address> {
        self.thread_here()
            .filter(|thread| self.card(thread).is_some() || self.snoozed(thread))
    }

    /// `snooze thread` for as long as `typed` says, or `clear`; with
    /// nothing typed, `Commands` asks how long.
    fn snooze(self, typed: Option<String>) {
        let Some(thread) = self.snoozable() else {
            return self.frame.echo("snooze thread: nothing to snooze here");
        };
        let Some(typed) = typed.filter(|typed| !typed.trim().is_empty()) else {
            return self
                .frame
                .commands_prompt(&format!("{} ", SNOOZE_THREAD.name));
        };
        if typed.trim().eq_ignore_ascii_case(CLEAR_SNOOZE) {
            return self.unsnooze();
        }
        let now = Zoned::now();
        match read_snooze(&typed, &now) {
            Ok(until) => {
                let said =
                    snooze_said(&until.resolve(&now).to_zoned(now.time_zone().clone()), &now);
                self.verdict(&thread, Verdict::Snooze(until), said);
            }
            Err(reason) => {
                // The line comes back as it was, for the user to fix.
                self.frame
                    .commands_prompt(&format!("{} {typed}", SNOOZE_THREAD.name));
                self.frame.echo(format!("{}: {reason}", SNOOZE_THREAD.name));
            }
        }
    }

    fn unsnooze(self) {
        let Some(thread) = self.thread_here() else {
            return self.frame.echo("unsnooze thread: no thread here");
        };
        if !self.snoozed(&thread) {
            return self.frame.echo("unsnooze thread: nothing snoozed here");
        }
        self.verdict(
            &thread,
            Verdict::Snooze(Until::In(SignedDuration::ZERO)),
            "unsnoozed".to_owned(),
        );
    }

    /// `space u`: the last verdict or skip, taken back, and its card
    /// brought into view as it was.
    fn undo(self) {
        let mut attention = self.frame.attention();
        let said = attention.write().said.pop();
        let Some(Said {
            verb,
            address,
            taken,
        }) = said
        else {
            return self.frame.echo("nothing to undo");
        };
        if let Taken::Facts(takeback) = taken {
            self.frame
                .say(takeback.into_iter().map(Takeback::write).collect());
        }
        attention.write().skips.clear(&address);
        let called = self.called(&address);
        self.frame.echo(format!("undid {verb}: {called}"));
        if self.frame.here().as_ref() != Some(&address) {
            self.frame.open(address);
        }
    }

    fn commands(self) -> Vec<Command> {
        let words = |card: Option<Address>, none: &str| match card {
            Some(address) => Target::Here(self.called(&address)),
            None => Target::Shown(none.to_owned()),
        };
        let waiting = self.waiting_here().map(|card| card.address().clone());
        let thread = self.thread_here();
        let snoozable = self.snoozable();
        let snoozed = thread.clone().filter(|thread| self.snoozed(thread));
        let muted = thread.clone().filter(|thread| self.muted(thread));
        let here = |command: Command, target: bool| match target {
            true => command.here(),
            false => command,
        };
        let now = Zoned::now();
        let snooze_target = match &snoozable {
            Some(address) => Target::Here(format!(
                "{} · 1h is {}",
                self.called(address),
                snooze_preview(&Until::In(SignedDuration::from_hours(1)), &now)
            )),
            None => Target::Shown("nothing to snooze".to_owned()),
        };
        // A note takes `space s` as `snooze note`, from the notes system.
        let mut snooze = Command::new(&SNOOZE_THREAD, move |_, _, typed| self.snooze(typed))
            .target(snooze_target);
        if self.frame.card_here() != CardHere::Reminder {
            snooze = snooze.keys("space s");
        }
        [
            Command::new(&DEAL_NEXT, move |_, _, _| self.pull()).keys("space j"),
            here(
                Command::new(&DONE, move |_, _, _| self.done())
                    .keys("space d")
                    .target(words(waiting.clone(), "not waiting here")),
                waiting.is_some(),
            ),
            here(
                Command::new(&MUTE, move |_, _, _| self.mute())
                    .keys("space m")
                    .target(words(thread.clone(), "no thread here")),
                thread.is_some(),
            ),
            here(snooze, snoozable.is_some()),
            here(
                Command::new(&UNSNOOZE_THREAD, move |_, _, _| self.unsnooze())
                    .target(words(snoozed.clone(), "nothing snoozed here")),
                snoozed.is_some(),
            ),
            here(
                Command::new(&UNMUTE, move |_, _, _| self.unmute())
                    .target(words(muted.clone(), "nothing muted here")),
                muted.is_some(),
            ),
            Command::new(&UNDO, move |_, _, _| self.undo()).keys("space u"),
            Command::new(&OPEN_USAGE, move |frame: Frame, _: Via, _| {
                frame.open(UsageChart::FIRST.address())
            })
            .target(Target::Shown(UsageChart::FIRST.title())),
        ]
        .into_iter()
        .chain(self.focus_commands())
        .collect()
    }
}

struct DeskSystem {
    desk: Desk,
}

impl System for DeskSystem {
    fn kinds(&self) -> &'static [&'static str] {
        &[DESK, UsageChart::KIND]
    }

    fn screen(&self, address: &Address) -> Option<Component<ScreenProps>> {
        match address.kind() {
            DESK => Some(DeskScreen),
            _ => UsageChart::from_address(address).map(|_| chart::ChartScreen as Component<_>),
        }
    }

    fn title(&self, address: &Address) -> Option<String> {
        match address.kind() {
            DESK => Some("desk".to_owned()),
            _ => UsageChart::from_address(address).map(UsageChart::title),
        }
    }

    fn commands(&self, _frame: Frame) -> Vec<Command> {
        self.desk.commands()
    }

    /// The eight charts, each found by `usage` too, as rho-gui listed
    /// them: in order, so typing `usage` puts `rate limit · 7d` first.
    fn find(&self) -> Finds {
        Finds::Every(
            UsageChart::all()
                .map(|chart| Found {
                    address: chart.address(),
                    title: chart.title(),
                    description: String::new(),
                    thread: None,
                    recency: 0,
                    also: vec!["usage".to_owned()],
                })
                .map(Rc::new)
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first wake after a rest ranks at once, even soon after the
    /// window's first rank; a wake in a run waits out the rest of the
    /// least time since the last rank, and a run long after it does not.
    #[test]
    fn a_wake_after_a_rest_ranks_at_once_and_a_run_is_held() {
        let ms = Duration::from_millis;
        let ranked = Instant::now();
        let at = |offset| ranked + ms(offset);
        assert_eq!(
            held_for(None, ranked, at(100)),
            Duration::ZERO,
            "first wake"
        );
        assert_eq!(
            held_for(Some(at(0)), ranked, at(400)),
            Duration::ZERO,
            "after a rest"
        );
        assert_eq!(held_for(Some(at(50)), ranked, at(100)), ms(150), "in a run");
        assert_eq!(
            held_for(Some(at(300)), ranked, at(350)),
            Duration::ZERO,
            "a run, ranked long ago"
        );
    }
}
