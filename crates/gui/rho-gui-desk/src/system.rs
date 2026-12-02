//! The desk system: the hand every screen deals from, the verdicts, and
//! the places it owns, the desk itself and the usage charts.
//!
//! The frame holds no queue. The hand is ranked afresh when anything it
//! read moves (what any system claims, what the user said in the frame's
//! ledger, the skips) or the time its words next change comes: at once
//! after a rest, and in a run of wakes at most every
//! [`RANK_AT_MOST_EVERY`], as a host catching up writes its mail hundreds
//! of times a minute. A rank asks again only the systems whose
//! reads moved ([`Claimed`]), and ranks on a thread of its own
//! ([`Ranking`]), which reads again only the claims and marks that moved.
//! A pull passes over the card in view and opens the top of the rest, as
//! the last hand deals with what was put aside since ([`deal::dealing`]):
//! a key never waits for a rank. A verdict, and a skip, is a fact in the
//! ledger; `space u` takes the last one back by retracting it.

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
use rho_agents_client::charts::{EmptyAllowance, UsageChart};
use rho_agents_client::protocol::QuotaSummary;
use rho_agents_client::quota::Quotas;
use rho_dealer::facts::{Dwell, Seen};
use rho_dealer::focus::{self as dealer_focus, DealerFocus};
use rho_dealer::rank::Hand;
use rho_dealer::signal::Signals;
use rho_dealer::when::{
    CLEAR_SNOOZE, UNTIL_RESET, read_snooze, reminder_said, snooze_preview, snooze_said,
};
use rho_dealer::{Address, Addressed as _, Card, Claim, Saids, Snapshot, Until};
use rho_gui_frame::{
    CLOSE_AND_DEAL, CardHere, Command, DEAL_NEXT, DESK, Dealt, Finds, FocusNote, Found, Frame,
    ScreenProps, System, Target, Via,
};
use rho_ledger::attention::{Attention, Said, Takeback, Verdict, Write};
use rho_local::EntryId;

use crate::chart::{self, Answers};
use crate::claimed::Claimed;
use crate::deal::{self, Aside, Pull};
use crate::desk::DeskScreen;
use crate::ranker::{Ask, Ranking};
use crate::spell::{DONE, MUTE, OPEN_USAGE, SNOOZE_THREAD, UNDO, UNMUTE, UNSNOOZE_THREAD};

/// The longest the hand goes unranked with nobody touching anything:
/// waiting raises each card's pressure all the time, so the order can
/// change with nothing else happening.
const RANK_AT_LEAST_EVERY: Duration = Duration::from_secs(60);
/// The least time between two ranks in a run of wakes; the first wake
/// after a rest ranks at once. What waits is seen this much late at
/// worst; a pull and a verdict deal at once from the last hand.
const RANK_AT_MOST_EVERY: Duration = Duration::from_millis(250);

/// The desk's state, which its screens and its system share. Cheap to
/// copy into closures; given to the screens as context.
#[derive(Clone, Copy)]
pub(crate) struct Desk {
    pub(crate) frame: Frame,
    /// The ranking as of the last rank ([`Desk::rank`]).
    pub(crate) hand: Signal<Hand>,
    /// Whether a system was still reading what it claims from at the last
    /// rank: the hand is not yet all that waits.
    pub(crate) reading: Signal<bool>,
    /// What the hosts answered for the charts.
    pub(crate) answers: Signal<Answers>,
    /// Sounds the chime, once for each live card that arrives
    /// ([`Desk::hear`]).
    chime: fn(),
    /// Hears each rank of [`Desk::rank`], for the performance report.
    ranked: fn(Ranked),
    /// What the deal and the chime answer to, as this device keeps it
    /// ([`crate::focus`]).
    pub(crate) focus: Signal<DealerFocus>,
    /// What the status bar says of the focus while it holds, as of the
    /// last rank: a quiet's minutes count down.
    pub(crate) focus_note: Signal<Option<String>>,
    /// What every system claims, as they last said it.
    claimed: CopyValue<Claimed>,
    /// How many hands have been asked of the rank's thread.
    asked: CopyValue<u64>,
    /// What was put aside since the hand asked for last, which [`Desk::hand`]
    /// does not know of yet ([`deal::dealing`]).
    aside: CopyValue<Vec<Aside>>,
    /// The empty allowance the usage chart was last opened for, as a card
    /// dealt it: the notice the chart is about while it is one.
    notice: CopyValue<Option<Address>>,
}

/// One rank of the desk's hand, as a performance report
/// carries it: what woke it, and what it cost the window's thread and
/// the rank's.
#[derive(Clone, Debug)]
pub struct Ranked {
    pub at: Instant,
    /// Everything that moved since the last rank.
    pub woke: Vec<Woke>,
    /// Asking the systems whose reads moved for their claims, on the
    /// window's thread.
    pub claimed: Duration,
    /// Ranking every claim, on the rank's thread.
    pub ranked: Duration,
    /// Hearing the hand for the chime, on the window's thread.
    pub heard: Duration,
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
/// when a live card arrives, which the binary picks for the device, and
/// `ranked` hears each rank. `marks` is a copy of the ledger's marks as it
/// opened, which the rank reads whole on its own thread.
pub fn make(frame: Frame, chime: fn(), ranked: fn(Ranked), marks: Arc<Snapshot>) -> Rc<dyn System> {
    let (woke, moved) = futures::channel::mpsc::unbounded();
    let desk = Desk {
        frame,
        hand: Signal::new(Hand::default()),
        reading: Signal::new(true),
        answers: Signal::new(Answers::default()),
        chime,
        ranked,
        focus: Signal::new(crate::focus::load(&frame.db())),
        focus_note: Signal::new(None),
        claimed: CopyValue::new(Claimed::new(woke.clone())),
        asked: CopyValue::new(0),
        aside: CopyValue::new(Vec::new()),
        notice: CopyValue::new(None),
    };
    provide_context(desk);
    frame.publish(Dealt(desk.hand));
    frame.publish(FocusNote(desk.focus_note));
    spawn(desk.rank(woke, moved, marks));
    Rc::new(DeskSystem { desk })
}

/// What the echo line says of a skip of the card `called` that holds
/// until `until`: `skipped (20m): Flaky clock test`.
fn skipped_words(called: &str, until: Option<Timestamp>, now: Timestamp) -> String {
    match until {
        Some(until) => format!("skipped ({}): {called}", dealer_focus::left(now, until)),
        None => format!("skipped: {called}"),
    }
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

impl Desk {
    /// Keeps [`Desk::hand`] ranked. The first rank comes once the window
    /// runs: the systems are still being made when the desk is. `moved`
    /// hears what `woke` says: a system's claims or the rank's own reads
    /// moved. The rank reads `marks` whole, and then only what moved since.
    async fn rank(
        self,
        woke: UnboundedSender<()>,
        mut moved: UnboundedReceiver<()>,
        marks: Arc<Snapshot>,
    ) {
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
        // Where the ledger stood at the last ask: the next says what moved.
        let mut followed = Some(marks.revision());
        let ranking = Ranking::start(marks);
        let mut by = vec![Woke::Start];
        // When the last wake came, the clock's included, or was let rank.
        let mut woke_at = None;
        loop {
            let (ask, at, claimed, reading) = watch.reset_and_run_in(|| {
                let at = Instant::now();
                let claims = self.claims();
                let claimed = at.elapsed();
                let reading = self.claimed.peek().reading();
                let attention = self.frame.attention();
                let attention = attention.read();
                let saids = Saids::moved(&attention.marks, followed);
                followed = Some(attention.marks.revision());
                // A user back at the window, or the machine awake, ranks
                // afresh: a snooze that came due meanwhile is live now.
                let _ = self.frame.woke();
                let ask = Ask {
                    claims,
                    saids,
                    away: self.frame.away(),
                    now: Zoned::now(),
                };
                (ask, at, claimed, reading)
            });
            let now = ask.now.clone();
            let mut asked = self.asked;
            *asked.write() += 1;
            let this = *asked.peek();
            let made = ranking.ask(ask).await;
            let ranked = made.hand;
            let heard_at = Instant::now();
            // What was put aside before this ask, the hand knows of.
            let mut aside = self.aside;
            aside.write().retain(|put| put.asked >= this);
            // The rank's reads are kept: these are read as well.
            let (rings, focus_changes, ahead) = watch.run_in(|| {
                let rings = self.hear(&mut signals, &ranked, now.timestamp());
                // Read here, so a new focus ranks afresh.
                let focus = self.focus.read().clone();
                let note = self.focus_note(now.timestamp());
                let mut held = self.focus_note;
                if *held.peek() != note {
                    held.set(note);
                }
                let ahead = self.ahead(&ranked, now.timestamp());
                (rings, focus.next_change(now.timestamp()), ahead)
            });
            (self.ranked)(Ranked {
                at,
                woke: std::mem::take(&mut by),
                claimed,
                ranked: made.took,
                heard: heard_at.elapsed(),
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
            let mut held = self.reading;
            if *held.peek() != reading {
                held.set(reading);
            }
            self.frame.ready(ahead);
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

    /// The card a pull or a verdict on the card in view deals next: the
    /// top one the focus lets deal, other than the one in view. The frame
    /// makes its screen before the key comes ([`Frame::ready`]).
    fn ahead(&self, hand: &Hand, now: Timestamp) -> Option<Address> {
        let in_view = self.in_view();
        let aside = self.aside.peek();
        deal::dealing(hand, &aside)
            .find(|card| Some(card.address()) != in_view.as_ref() && self.admits(card, now))
            .map(|card| card.address().clone())
    }

    /// Every system's claims now ([`Claimed`]).
    fn claims(self) -> Arc<[Arc<Claim>]> {
        self.claims_moved();
        self.claimed.peek().claims()
    }

    /// Asks again the systems whose reads moved, and says whether any
    /// claims differently.
    fn claims_moved(self) -> bool {
        let mut claimed = self.claimed;
        claimed.write().refresh(self.frame)
    }

    /// Puts the card at `address` aside, until a hand asked for after it
    /// lands.
    fn put_aside(self, address: &Address) {
        let asked = *self.asked.peek();
        let mut aside = self.aside;
        aside.write().push(Aside {
            address: address.clone(),
            asked,
        });
    }

    /// Hears `hand` for the chime, and says whether it rings: for a live
    /// card that arrived where the user is not already reading it. While
    /// they are at the window (it has the keyboard and they are not
    /// idle), nothing rings on the desk, which shows the whole hand, nor
    /// for the card in view on its column while its column shows its
    /// newest message; one that landed below a stuck draft (`↑ new`), or
    /// beside it on a pane, rings. Nothing rings in a quiet or for a card
    /// the focus leaves out, nor for one an away host's cache holds, which
    /// is only what the host last said.
    fn hear(self, signals: &mut Signals, hand: &Hand, now: Timestamp) -> bool {
        let attended = self.frame.attended();
        let on_desk = attended && self.frame.here().is_some_and(|here| here.kind() == DESK);
        // Beside its thread on a pane, the column does not show what came.
        let in_view = match self.frame.card_here() {
            CardHere::Attached => None,
            _ => self.in_view().filter(|_| attended),
        };
        let away = self.away_hosts();
        signals
            .hear(hand, &self.frame.away(), |card| {
                !on_desk
                    && !(Some(card.address()) == in_view.as_ref() && self.shows(card))
                    && self.admits(card, now)
                    && !self
                        .host_of(card.address())
                        .is_some_and(|host| away.contains(&host))
            })
            .is_some()
    }

    /// Whether the column of `card`'s thread shows what the card says
    /// ([`Frame::seen_through`]): not while its newest message waits below
    /// a stuck draft.
    fn shows(&self, card: &Card) -> bool {
        match (card.seen(), self.frame.seen_through(card.address())) {
            (Seen::Topic(says), Some(Seen::Topic(shown))) => shown >= says,
            (Seen::Topic(_), _) => false,
            _ => true,
        }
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

    /// The card the screen in view is: a thread, a `🔒` one too, or the notice
    /// at a chart's point; or the screenless card dealt last, while the
    /// user stays ([`Self::visited`]). A verdict on it puts the screen
    /// away.
    fn own_card(&self) -> Option<Address> {
        match self.frame.card_here() {
            CardHere::Notice => self.frame.point(),
            // A pane is its thread's: put away, the thread is.
            CardHere::Itself | CardHere::Attached => self.visited().or_else(|| self.frame.here()),
            CardHere::None => self.visited(),
        }
    }

    /// The card with no screen of its own that was dealt last, such as a
    /// host that needs the user or a model's cause, while the user has not
    /// moved since ([`Frame::visited`]): what was dealt is in view, though
    /// the screen is another's, so a pull passes over it and `space s`
    /// snoozes it.
    fn visited(&self) -> Option<Address> {
        self.frame
            .visited()
            .filter(|address| self.waiting(address).is_some())
    }

    /// The card the reader is on: the screen in view's own, or the thread
    /// a pane in view is beside. A verdict lands on it, a pull passes over
    /// it, and nothing chimes for it on its column.
    fn in_view(&self) -> Option<Address> {
        self.own_card()
    }

    /// The thread the reader is on, waiting or not: the screen in view, or
    /// the thread a pane in view is beside. `space m` and `space s` land on
    /// it whatever it waits for.
    fn thread_here(&self) -> Option<Address> {
        match self.frame.card_here() {
            CardHere::Itself | CardHere::Attached => self.frame.here(),
            CardHere::Notice | CardHere::None => None,
        }
    }

    /// The notice at the point of the screen in view while it is a card,
    /// waiting or skipped: what `space s` snoozes on the usage chart.
    fn notice_here(&self) -> Option<Address> {
        match self.frame.card_here() {
            CardHere::Notice => self
                .frame
                .point()
                .filter(|notice| self.waiting(notice).is_some()),
            _ => None,
        }
    }

    /// The empty allowance the usage chart is about, while it is a card,
    /// waiting or skipped: the one the chart was opened for, or else the
    /// first the hand holds. The chart's point is on it, so a pull passes
    /// over it and `space s` snoozes it.
    pub(crate) fn allowance_here(&self) -> Option<Address> {
        let opened = self.notice.peek().clone();
        opened
            .filter(|notice| self.waiting(notice).is_some())
            .or_else(|| {
                let hand = self.hand.peek();
                hand.cards
                    .iter()
                    .map(Card::address)
                    .chain(&hand.skipped)
                    .find(|address| address.kind() == EmptyAllowance::KIND)
                    .cloned()
            })
    }

    /// When the snooze `until reset` ends for `address`: as the empty
    /// allowance there first resets, by the earliest reset any host
    /// reported for an allowance of the account that has nothing left. The
    /// card is back then, when the account may have room.
    fn resets(&self, address: &Address) -> Option<Timestamp> {
        let account = EmptyAllowance::from_address(address)?.account;
        let quotas = self.frame.published::<Signal<Quotas>>()?;
        let quotas = quotas.peek();
        let hosts = self.frame.hosts();
        first_reset(
            hosts.iter().flat_map(|host| quotas.summaries(host.id)),
            &account,
        )
    }

    fn card(&self, address: &Address) -> Option<Card> {
        self.hand
            .peek()
            .cards
            .iter()
            .find(|card| card.address() == address)
            .cloned()
    }

    /// What done on `address` reads through, while it waits: its card's,
    /// or, while a skip holds it out, what was skipped, which it still
    /// says.
    fn waiting(&self, address: &Address) -> Option<Seen> {
        if let Some(card) = self.card(address) {
            return Some(card.seen());
        }
        if !self.hand.peek().skipped.contains(address) {
            return None;
        }
        let attention = self.frame.attention();
        let skip = attention.peek().marks.get(address).facts().skip();
        skip.map(|skip| skip.seen)
    }

    /// What a verdict on `address` reads through: what its card says, but
    /// no further than its thread's column showed while in view
    /// ([`Frame::seen_through`]), so a message that came while the user was
    /// on a pane beside it, or below a stuck draft, still waits.
    fn read_through(&self, address: &Address, says: Seen) -> Seen {
        match (says, self.frame.seen_through(address)) {
            (Seen::Topic(says), Some(Seen::Topic(shown))) => Seen::Topic(says.min(shown)),
            (says, _) => says,
        }
    }

    /// The thread in view, a `🔒` one too, while it waits or a skip holds
    /// it out: what `space d` reads through. A notice is never done.
    fn waiting_here(&self) -> Option<Address> {
        self.thread_here()
            .filter(|address| self.waiting(address).is_some())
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

    /// Whether a snooze of what waited holds `address` back now, not a
    /// reminder of a quiet thread: snoozed again, it is held still.
    fn held(&self, address: &Address) -> bool {
        let attention = self.frame.attention();
        let attention = attention.peek();
        let facts = attention.marks.get(address).facts();
        let now = Timestamp::now();
        let snoozed = facts.snooze().is_some_and(|snooze| snooze.until > now);
        snoozed && facts.reminder().is_none()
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

    /// What the echo line calls a card: the name its system gives it, as
    /// the place reads now (a `🔒` thread its name or the first line of
    /// its oldest entry still there), or the card's title.
    pub(crate) fn called(&self, address: &Address) -> String {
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

    /// What the echo line says when a pull finds nothing to deal, and,
    /// calmly, which hosts are away, so an empty deal is not taken for an
    /// empty desk.
    fn nothing_waits(&self) -> String {
        let focus = match self.focus_now(Timestamp::now()) {
            DealerFocus::Label(label) => Some(format!(":{label}")),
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

    /// `space-j`: pass over the card in view, and open the top of the
    /// rest, as the cards deal now ([`deal::dealing`]). With nothing to deal,
    /// the desk opens and the echo line says so. The card in view that is
    /// all that waits stays. `space shift-j` (`close`) closes the screen
    /// in view first, and deals from it all the same: the place it
    /// uncovers is neither skipped nor in the way.
    pub(crate) fn pull(self, close: bool) {
        // A quiet holds every card until it ends: the desk shows, the echo
        // says how long is left, and nothing is skipped.
        if let Some(quiet) = self.focus.peek().quiet_left(Timestamp::now()) {
            if close {
                self.frame.close();
            }
            self.open_desk();
            return self.frame.echo(quiet);
        }
        let in_view = self.in_view();
        let now = Timestamp::now();
        let pulled = {
            let (hand, aside) = (self.hand.peek(), self.aside.peek());
            // Only what the focus lets deal is dealt; the desk keeps the hand.
            let admitted = deal::dealing(&hand, &aside).filter(|card| self.admits(card, now));
            deal::pull(admitted, in_view.as_ref())
        };
        match pulled {
            Pull::Only(card) => {
                if close {
                    self.frame.close();
                }
                self.frame.echo(format!(
                    "only waiting card: {}",
                    self.called(card.address())
                ));
            }
            Pull::Deal { next, skip } => {
                let skipped = skip.map(|card| self.skip(&card));
                if close {
                    self.frame.close();
                }
                match next {
                    Some(card) => {
                        self.frame.open(card.address().clone());
                        if let Some(skipped) = skipped {
                            self.frame.echo(skipped);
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

    /// Skips `card`, in view: a done through what it says, for as long as
    /// how long the user had it in view, and how often they skipped the
    /// same words, says ([`rho_dealer::facts::Facts::skip`]). Says what
    /// the echo line says of it: `skipped (20m): Flaky clock test`.
    fn skip(self, card: &Card) -> String {
        let address = card.address();
        let dwell = Dwell::of(self.frame.in_view_for());
        let seen = self.read_through(address, card.seen());
        let fact = Attention::fact(address, &Verdict::Skip(dwell), seen);
        let takeback = self.frame.say(vec![Write::Fact(fact)]);
        let called = self.called(address);
        let until = {
            let attention = self.frame.attention();
            let skip = attention.peek().marks.get(address).facts().skip();
            skip.map(|skip| skip.until)
        };
        let mut attention = self.frame.attention();
        attention
            .write()
            .said
            .push(Said::facts("skip", address.clone(), takeback));
        self.put_aside(address);
        skipped_words(&called, until, Timestamp::now())
    }

    /// A verdict on `address`, said in `verb`'s words. When the card was
    /// the screen in view, the next card opens; anywhere else the user
    /// stays where they are.
    fn verdict(self, address: &Address, verdict: Verdict, verb: String) {
        let waited = self.waiting(address);
        let called = self.called(address);
        // Done reads only what the column showed: a message below a stuck
        // draft (`↑ new`) still waits, and the echo says so first, so a
        // cut takes the name.
        let unseen = matches!(verdict, Verdict::Done) && self.frame.unseen(address);
        let seen = self.read_through(address, waited.unwrap_or(Seen::Whole));
        let fact = Attention::fact(address, &verdict, seen);
        let takeback = self.frame.say(vec![Write::Fact(fact)]);
        let mut attention = self.frame.attention();
        attention
            .write()
            .said
            .push(Said::facts(verb.clone(), address.clone(), takeback));
        let said = match unseen {
            true => format!("a newer message still waits · {verb}: {called}"),
            false => format!("{verb}: {called}"),
        };
        if matches!(verdict, Verdict::Unmute) || waited.is_none() {
            return self.frame.echo(said);
        }
        self.put_aside(address);
        self.put_away(address, said);
    }

    /// Says `said`, and when the screen in view is the card at `address`,
    /// deals the next the focus lets deal, as `space-j` would; in a quiet,
    /// or with the last card put away, the desk opens and says so.
    fn put_away(self, address: &Address, said: String) {
        if self.own_card().as_ref() != Some(address) {
            return self.frame.echo(said);
        }
        let now = Timestamp::now();
        if let Some(quiet) = self.focus.peek().quiet_left(now) {
            self.open_desk();
            return self.frame.echo(format!("{said} · {quiet}"));
        }
        let next = {
            let (hand, aside) = (self.hand.peek(), self.aside.peek());
            deal::dealing(&hand, &aside)
                .filter(|card| self.admits(card, now))
                .map(Card::address)
                .find(|next| *next != address)
                .cloned()
        };
        match next {
            Some(next) => {
                self.frame.open(next);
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
        let Some(address) = self.waiting_here() else {
            return self.frame.echo("done: not waiting here");
        };
        // From a pane, done reads only what the column showed: with more
        // waiting, the column comes back to show it instead.
        if self.frame.card_here() == CardHere::Attached && self.frame.unseen(&address) {
            self.frame.open(address.clone());
            return self.frame.echo(format!(
                "done: a newer message waits in {}",
                self.called(&address)
            ));
        }
        self.verdict(&address, Verdict::Done, "done".to_owned());
    }

    fn mute(self) {
        let Some(thread) = self.thread_here() else {
            return self.frame.echo("mute: no thread here");
        };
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

    /// What a `snooze thread` lands on: the thread in view, waiting or
    /// not (a quiet one deals when the snooze ends), or the notice at the
    /// chart's point while it is a card.
    fn snoozable(&self) -> Option<Address> {
        self.visited()
            .or_else(|| self.thread_here())
            .or_else(|| self.notice_here())
    }

    /// What `unsnooze thread` wakes: the thread in view, or the notice at
    /// the chart's point, while a snooze holds it.
    fn snoozed_here(&self) -> Option<Address> {
        let notice = match self.frame.card_here() {
            CardHere::Notice => self.frame.point(),
            _ => None,
        };
        self.thread_here()
            .or(notice)
            .filter(|address| self.snoozed(address))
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
        match self.until(&thread, &typed, &now) {
            Ok(until) => {
                // A `🔒` thread keeps its Draft as an entry once the time
                // is known, not before: what it reminds of.
                if !self.frame.keep() {
                    return self.frame.echo("nothing to remind");
                }
                let at = until.resolve(&now).to_zoned(now.time_zone().clone());
                // What waits, or a notice, is held back, and so is what a
                // snooze holds already; a quiet thread is dealt when the
                // snooze ends.
                let (verdict, said) = match self.waiting(&thread).is_some() || self.held(&thread) {
                    true => (Verdict::Snooze(until), snooze_said(&at, &now)),
                    false => (Verdict::Remind(until), reminder_said(&at, &now)),
                };
                self.verdict(&thread, verdict, said);
            }
            Err(reason) => {
                // The line comes back as it was, for the user to fix.
                self.frame
                    .commands_prompt(&format!("{} {typed}", SNOOZE_THREAD.name));
                self.frame.echo(format!("{}: {reason}", SNOOZE_THREAD.name));
            }
        }
    }

    /// When a snooze of `thread` for as long as `typed` says ends: `until
    /// reset` is when its allowance resets.
    fn until(&self, thread: &Address, typed: &str, now: &Zoned) -> Result<Until, &'static str> {
        match typed.trim().eq_ignore_ascii_case(UNTIL_RESET) {
            true => self
                .resets(thread)
                .map(|at| Until::At(at.to_zoned(now.time_zone().clone()).datetime()))
                .ok_or("no reset time is known here"),
            false => read_snooze(typed, now),
        }
    }

    /// What `snooze thread` with `typed` after it comes to, as its row
    /// says on every key: `→ today 23:38 · Flaky clock test`, or why the
    /// words are no time yet.
    fn snooze_lands(&self, thread: &Address, typed: &str) -> String {
        let now = Zoned::now();
        let lands = match typed.trim().eq_ignore_ascii_case(CLEAR_SNOOZE) {
            true => "→ no snooze".to_owned(),
            false => match self.until(thread, typed, &now) {
                Ok(until) => snooze_preview(&until, &now),
                Err(reason) => reason.to_owned(),
            },
        };
        format!("{lands} · {}", self.called(thread))
    }

    fn unsnooze(self) {
        let Some(thread) = self.snoozed_here() else {
            return self.frame.echo("unsnooze thread: nothing snoozed here");
        };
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
            entry,
            taken,
        }) = said
        else {
            return self.frame.echo("nothing to undo");
        };
        self.frame
            .say(taken.into_iter().map(Takeback::write).collect());
        let mut aside = self.aside;
        aside.write().retain(|put| put.address != address);
        // A `🔒` entry that comes back is named by its own words.
        let words = entry.and_then(|entry| {
            let attention = self.frame.attention();
            let marks = &attention.peek().marks;
            rho_local::entry_words(marks, EntryId::from_address(&entry)?)
        });
        let called = words.unwrap_or_else(|| self.called(&address));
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
        let waiting = self.waiting_here();
        let thread = self.thread_here();
        let snoozable = self.snoozable();
        let snoozed = self.snoozed_here();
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
        let snooze = Command::new(&SNOOZE_THREAD, move |_, _, typed| self.snooze(typed))
            .target(snooze_target)
            .keys("space s");
        let snooze = match snoozable.clone() {
            Some(thread) => snooze.preview(move |typed| self.snooze_lands(&thread, typed)),
            None => snooze,
        };
        [
            Command::new(&DEAL_NEXT, move |_, _, _| self.pull(false)).keys("space j"),
            Command::new(&CLOSE_AND_DEAL, move |_, _, _| self.pull(true)).keys("space shift-j"),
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
        &[DESK, UsageChart::KIND, EmptyAllowance::KIND]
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
            EmptyAllowance::KIND => EmptyAllowance::from_address(address).map(|e| e.title()),
            _ => UsageChart::from_address(address).map(UsageChart::title),
        }
    }

    /// An empty allowance opens the rate limit chart about it, where the
    /// user reads what is left and switches Claude to an account with
    /// room; it is never a place of its own.
    fn visit(&self, address: &Address) -> bool {
        if EmptyAllowance::from_address(address).is_none() {
            return false;
        }
        let mut notice = self.desk.notice;
        notice.set(Some(address.clone()));
        self.desk.frame.open(UsageChart::FIRST.address());
        true
    }

    fn commands(&self, _frame: Frame) -> Vec<Command> {
        self.desk.commands()
    }

    /// A usage chart reads the hosts whose answers it shows: one away is
    /// red while it is in view ([`chart::reads`]).
    fn reads(&self, address: &Address) -> Vec<HostId> {
        UsageChart::from_address(address)
            .map(|chart| chart::reads(self.desk, chart))
            .unwrap_or_default()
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

    /// The echo says how long the skip holds, in the words every age is
    /// said in.
    #[test]
    fn a_skip_says_how_long_it_holds() {
        let now: Timestamp = "2026-11-30T12:00:00Z".parse().unwrap();
        let at = |mins| Some(now + SignedDuration::from_mins(mins));
        assert_eq!(
            skipped_words("Flaky clock test", at(20), now),
            "skipped (20m): Flaky clock test"
        );
        assert_eq!(skipped_words("a", at(5), now), "skipped (5m): a");
        assert_eq!(skipped_words("a", at(120), now), "skipped (2h): a");
        assert_eq!(skipped_words("a", None, now), "skipped: a");
    }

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

/// The earliest reset of an allowance of `account` that has nothing left,
/// among what the hosts reported.
pub(crate) fn first_reset<'a>(
    reported: impl IntoIterator<Item = &'a QuotaSummary>,
    account: &str,
) -> Option<Timestamp> {
    reported
        .into_iter()
        .filter(|summary| summary.auth_namespace.as_deref() == Some(account))
        .filter(|summary| summary.remaining_percent == 0)
        .filter_map(|summary| summary.reset_at_unix)
        .min()
        .and_then(|at| Timestamp::from_second(at).ok())
}
