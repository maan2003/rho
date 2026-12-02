//! The deal as the user meets it: the desk in a window beside a stand-in
//! system whose places are their own cards, as threads are. `space-j`
//! skips the card in view and opens the next, `space u` takes the skip
//! back, and a live arrival chimes once and is what `space-j` opens.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use dioxus_native::prelude::*;
use jiff::{SignedDuration, Timestamp};
use rho_dealer::curve::Curve;
use rho_dealer::facts::Seen;
use rho_dealer::rank::CardKind;
use rho_dealer::{Address, Claim, Hand, Marks};
use rho_gui_frame::{
    Behaviour, CLOSE_AND_DEAL, CardHere, DEAL_NEXT, DESK, Dealt, Font, Frame, FrameView, Line,
    ScreenProps, Start, System, Theme, use_frame_root, use_here, use_screen,
};

use crate::spell::{DONE, UNDO};

thread_local! {
    /// How often the desk chimed, on this test's thread.
    static CHIMES: Cell<u32> = const { Cell::new(0) };
}

fn chime() {
    CHIMES.with(|chimes| chimes.set(chimes.get() + 1));
}

fn chimes() -> u32 {
    CHIMES.with(Cell::get)
}

/// What the stand-in system claims, for the test to change.
#[derive(Clone, Copy)]
struct Claims(Signal<Vec<Claim>>);

/// Whether a card's column is held where it is, as a thread's is while
/// its draft is stuck and new messages land below it (`↑ new`).
#[derive(Clone, Copy)]
struct Stuck(Signal<bool>);

thread_local! {
    /// How often a screen kept what was written in it before a snooze.
    static KEEPS: Cell<u32> = const { Cell::new(0) };
}

fn keeps() -> u32 {
    KEEPS.with(Cell::get)
}

/// Claims what [`Claims`] holds; each place is its own card.
struct StandIn {
    frame: Frame,
    claims: Signal<Vec<Claim>>,
    /// Whether it is still reading what it claims from.
    reading: Signal<bool>,
}

/// Whether the stand-in system is still reading, for the test to change.
#[derive(Clone, Copy)]
struct Reading(Signal<bool>);

impl System for StandIn {
    fn kinds(&self) -> &'static [&'static str] {
        &["stand-in", Address::NOTE]
    }

    /// A note is named as a `🔒` thread its user renamed is, never by its
    /// first line.
    fn title(&self, address: &Address) -> Option<String> {
        (address.kind() == Address::NOTE).then(|| "🔒 Clinic paperwork".to_owned())
    }

    fn screen(&self, address: &Address) -> Option<Component<ScreenProps>> {
        match self.is_pane(address) {
            true => Some(PaneScreen),
            false => Some(CardScreen),
        }
    }

    fn claims(&self, _marks: &Marks) -> Option<Vec<Arc<Claim>>> {
        let reading = *self.reading.read();
        (!reading).then(|| self.claims.read().iter().cloned().map(Arc::new).collect())
    }

    /// Every card has a terminal beside it, `<card>/pane`.
    fn attached(&self, place: &Address) -> Vec<Address> {
        match self.is_pane(place) {
            true => Vec::new(),
            false => vec![pane_of(place.rest())],
        }
    }

    fn is_pane(&self, address: &Address) -> bool {
        address.rest().ends_with("/pane")
    }

    /// A card `needs/<key>` has no screen of its own, as a host's that
    /// needs the user: opening it only says so. One `for/<key>` opens the
    /// card `key` in its stead, as a model's cause opens the thread it
    /// holds up.
    fn visit(&self, address: &Address) -> bool {
        if let Some(needs) = address.rest().strip_prefix("needs/") {
            self.frame.echo(format!("{needs}: dialing again"));
            return true;
        }
        if let Some(held) = address.rest().strip_prefix("for/") {
            self.frame.open(stand_in(held));
            return true;
        }
        false
    }
}

/// The pane beside the card `key`.
fn pane_of(key: &str) -> Address {
    stand_in(&format!("{key}/pane"))
}

/// A card's screen, which shows what its claim says while it is in view,
/// as a thread's column does: how far it showed is how far a verdict
/// reads.
#[allow(non_snake_case)]
fn CardScreen(props: ScreenProps) -> Element {
    let Claims(claims) = use_context();
    let Stuck(stuck) = use_context();
    let here = use_here();
    let mut shown = use_signal(|| None::<Seen>);
    let address = props.address.clone();
    use_effect(move || {
        let says = claims
            .read()
            .iter()
            .find(|claim| claim.address == address)
            .map(|claim| claim.seen);
        if here.shown() && !stuck() && says.is_some() && *shown.peek() != says {
            shown.set(says);
        }
    });
    use_screen(move || {
        Behaviour::new()
            .card(|| CardHere::Itself)
            .seen(move || shown())
            .keep(|| {
                KEEPS.with(|keeps| keeps.set(keeps.get() + 1));
                true
            })
    });
    rsx! { "{props.address.rest()}" }
}

/// A terminal beside a card, which says nothing of a card itself.
#[allow(non_snake_case)]
fn PaneScreen(props: ScreenProps) -> Element {
    use_screen(Behaviour::new);
    rsx! { "{props.address.rest()}" }
}

struct NoLine;

impl Line for NoLine {
    fn text(&self) -> String {
        String::new()
    }

    fn start(&self, _text: &str) {}

    fn key(&self, _key: &KeyboardData) -> bool {
        false
    }

    fn view(&self) -> Element {
        rsx! {}
    }
}

fn window() -> Element {
    use_frame_root(NoLine, || {
        let db = rho_db::RhoDb::in_memory();
        Start {
            attention: rho_ledger::attention::Attention::open(db.clone()),
            db,
            runtime: tokio::runtime::Handle::current(),
            systems: vec![
                |frame| {
                    let claims = Signal::new(Vec::new());
                    provide_context(Claims(claims));
                    provide_context(Stuck(Signal::new(false)));
                    let reading = Signal::new(false);
                    provide_context(Reading(reading));
                    Rc::new(StandIn {
                        frame,
                        claims,
                        reading,
                    })
                },
                |frame| crate::make(frame, chime, |_| {}, Arc::new(Marks::default().snapshot())),
            ],
            hosts: Vec::new(),
            first: Address::new(DESK, ""),
            font: Font {
                family: "Rho Font".to_owned(),
                weight: 400,
            },
            theme: Theme::OkSolarP3,
        }
    });
    rsx! { FrameView {} }
}

fn stand_in(key: &str) -> Address {
    Address::new("stand-in", key)
}

/// A thread that waits through message `seq`, which its agent wrote
/// `ago` minutes ago, weighted `head_start`.
fn waits(key: &str, head_start: f64, seq: u64, ago: i64) -> Claim {
    let since = start() - SignedDuration::from_mins(ago);
    let mut claim = Claim::new(
        stand_in(key),
        Curve::Waiting { head_start, since },
        CardKind::Waits,
        "",
    );
    claim.title = key.to_owned();
    claim.seen = Seen::Topic(seq);
    claim
}

/// The same, live: the user wrote in it half an hour ago.
fn live(key: &str, seq: u64, ago: i64) -> Claim {
    let mut claim = waits(key, 0.1, seq, ago);
    claim.spoke = Some(start() - SignedDuration::from_mins(30));
    claim
}

/// When the test began, which every claim's times are from: a claim made
/// again as it was says the same.
fn start() -> Timestamp {
    thread_local! {
        static START: Timestamp = Timestamp::now();
    }
    START.with(|start| *start)
}

struct Window {
    runtime: tokio::runtime::Runtime,
    dom: VirtualDom,
    frame: Frame,
    claims: Signal<Vec<Claim>>,
    stuck: Signal<bool>,
}

impl Window {
    fn open() -> Self {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        let mut dom = {
            let _entered = runtime.enter();
            let mut dom = VirtualDom::new(window);
            dom.rebuild_in_place();
            dom
        };
        dom.render_immediate_to_vec();
        let frame: Frame = dom.in_scope(ScopeId::APP, consume_context);
        let Claims(claims) = dom.in_scope(ScopeId::APP, consume_context);
        let Stuck(stuck) = dom.in_scope(ScopeId::APP, consume_context);
        Self {
            runtime,
            dom,
            frame,
            claims,
            stuck,
        }
    }

    fn act<T>(&mut self, act: impl FnOnce(Frame) -> T) -> T {
        let _entered = self.runtime.enter();
        let frame = self.frame;
        let made = self.dom.in_scope(ScopeId::APP, || act(frame));
        self.dom.render_immediate_to_vec();
        made
    }

    fn claim(&mut self, claims: Vec<Claim>) {
        let mut held = self.claims;
        self.act(|_| held.set(claims));
    }

    fn hand(&mut self) -> Hand {
        self.act(|frame| {
            let Dealt(hand) = frame.published().expect("the desk deals");
            hand.peek().clone()
        })
    }

    /// Runs the window, the rank's thread with it, until `done` holds of
    /// the hand it published.
    fn until(&mut self, what: &str, done: impl Fn(&Hand) -> bool) -> Hand {
        for _ in 0..400 {
            {
                let _entered = self.runtime.enter();
                let dom = &mut self.dom;
                self.runtime.block_on(async {
                    let wait = dom.wait_for_work();
                    let _ = tokio::time::timeout(Duration::from_millis(10), wait).await;
                });
                self.dom.render_immediate_to_vec();
            }
            let hand = self.hand();
            if done(&hand) {
                return hand;
            }
        }
        panic!("the hand never came to {what}: {:?}", self.hand());
    }

    /// Runs the command spelled `name`, with `typed` after it.
    fn run(&mut self, name: &str, typed: Option<&str>) {
        self.act(|frame| frame.run_named(name, typed.map(str::to_owned)));
    }

    /// What the user said of `key`, as the ledger reads it.
    fn facts<T>(&mut self, key: &str, read: impl FnOnce(rho_dealer::facts::Facts<'_>) -> T) -> T {
        self.act(|frame| {
            let attention = frame.attention();
            let attention = attention.peek();
            read(attention.marks.get(&stand_in(key)).facts())
        })
    }

    /// Runs the window until `done` holds of its frame.
    fn until_frame(&mut self, what: &str, done: impl Fn(Frame) -> bool) {
        for _ in 0..400 {
            {
                let _entered = self.runtime.enter();
                let dom = &mut self.dom;
                self.runtime.block_on(async {
                    let wait = dom.wait_for_work();
                    let _ = tokio::time::timeout(Duration::from_millis(10), wait).await;
                });
                self.dom.render_immediate_to_vec();
            }
            if self.act(&done) {
                return;
            }
        }
        panic!("the window never came to {what}");
    }

    /// `key`'s column has shown through `seq`.
    fn column_shows(&mut self, key: &str, seq: u64) {
        let address = stand_in(key);
        self.until_frame(&format!("{key} shown through {seq}"), |frame| {
            frame.seen_through(&address) == Some(Seen::Topic(seq))
        });
    }

    fn done(&mut self) {
        self.act(|frame| frame.run_named(DONE.name, None));
    }

    /// How far a verdict said `key` was read.
    fn read_through(&mut self, key: &str) -> Option<u64> {
        self.act(|frame| {
            let attention = frame.attention();
            let read = attention
                .peek()
                .marks
                .get(&stand_in(key))
                .facts()
                .seen_topic();
            read
        })
    }

    fn echoed(&mut self) -> Option<String> {
        self.act(|frame| frame.echo_line())
    }

    fn deal_next(&mut self) {
        self.act(|frame| frame.run_named(DEAL_NEXT.name, None));
    }

    fn close_and_deal(&mut self) {
        self.act(|frame| frame.run_named(CLOSE_AND_DEAL.name, None));
    }

    /// Holds the columns where they are, as a stuck draft does.
    fn stick(&mut self, stuck: bool) {
        let mut held = self.stuck;
        self.act(|_| held.set(stuck));
    }

    fn undo(&mut self) {
        self.act(|frame| frame.run_named(UNDO.name, None));
    }

    /// The screen in view: a pane, when one is.
    fn in_view(&mut self) -> Option<Address> {
        self.act(|frame| frame.in_view())
    }

    /// The skip that holds `key` out, and how long it has left.
    fn skip_left(&mut self, key: &str) -> Option<SignedDuration> {
        self.act(|frame| {
            let attention = frame.attention();
            let skip = attention.peek().marks.get(&stand_in(key)).facts().skip();
            skip.map(|skip| Timestamp::now().duration_until(skip.until))
        })
    }

    /// Moves the window's clock on by `by`, as time in view passes.
    fn wait(&mut self, by: Duration) {
        self.runtime.block_on(async {
            tokio::time::pause();
            tokio::time::advance(by).await;
            tokio::time::resume();
        });
    }
}

fn cards(hand: &Hand) -> Vec<&str> {
    hand.cards
        .iter()
        .map(|card| card.address().rest())
        .collect()
}

fn skipped(hand: &Hand) -> Vec<&str> {
    hand.skipped.iter().map(Address::rest).collect()
}

fn near(left: Option<SignedDuration>, mins: i64) -> bool {
    left.is_some_and(|left| {
        let expected = SignedDuration::from_mins(mins);
        left <= expected && left > expected - SignedDuration::from_mins(1)
    })
}

/// From the desk, `space-j` opens the top card and skips nothing. Over a
/// card in view a moment, it skips that card for five minutes and opens
/// the next; the skipped card leaves the hand for its skipped list.
/// `space u` takes the skip back and brings the card back into view. A
/// card read three seconds or more is skipped for 20 minutes, and a new
/// message in it breaks the skip.
#[test]
fn space_j_skips_the_card_in_view_and_space_u_takes_it_back() {
    let mut window = Window::open();
    window.claim(vec![waits("ask", 3.0, 7, 10), waits("later", 1.0, 2, 10)]);
    window.until("both cards", |hand| cards(hand) == ["ask", "later"]);

    window.deal_next();
    assert_eq!(
        window.in_view(),
        Some(stand_in("ask")),
        "the top card opens"
    );
    assert_eq!(window.skip_left("ask"), None, "the desk is no card to skip");

    window.deal_next();
    assert_eq!(window.in_view(), Some(stand_in("later")));
    assert!(
        near(window.skip_left("ask"), 5),
        "a glance holds five minutes: {:?}",
        window.skip_left("ask")
    );
    let hand = window.until("the skip", |hand| skipped(hand) == ["ask"]);
    assert_eq!(cards(&hand), ["later"], "a skipped card leaves the hand");

    window.undo();
    assert_eq!(window.skip_left("ask"), None, "the skip is taken back");
    assert_eq!(
        window.in_view(),
        Some(stand_in("ask")),
        "and its card is back"
    );
    window.until("no skip", |hand| {
        hand.skipped.is_empty() && cards(hand) == ["ask", "later"]
    });

    window.wait(Duration::from_secs(4));
    window.deal_next();
    assert_eq!(window.in_view(), Some(stand_in("later")));
    assert!(
        near(window.skip_left("ask"), 20),
        "a card read is skipped for 20 minutes: {:?}",
        window.skip_left("ask")
    );
    window.until("the read skip", |hand| skipped(hand) == ["ask"]);

    // Its agent says more: what was skipped is no longer all it says.
    window.claim(vec![waits("ask", 3.0, 8, 1), waits("later", 1.0, 2, 10)]);
    window.until("the new message", |hand| {
        hand.skipped.is_empty() && cards(hand).contains(&"ask")
    });
}

/// A card with no screen of its own, as a host's that needs the user,
/// above a thread: `space-j` deals it, which only says so, and the next
/// `space-j` skips it and opens the thread below, as it would a thread.
#[test]
fn space_j_passes_over_a_card_with_no_screen() {
    let mut window = Window::open();
    window.claim(vec![
        waits("needs/lab", 3.0, 1, 10),
        waits("ask", 1.0, 2, 10),
    ]);
    window.until("both cards", |hand| cards(hand) == ["needs/lab", "ask"]);

    window.deal_next();
    assert_eq!(window.in_view(), Some(Address::new(DESK, "")), "no screen");
    assert_eq!(window.echoed().as_deref(), Some("lab: dialing again"));
    window.deal_next();
    assert_eq!(
        window.in_view(),
        Some(stand_in("ask")),
        "the card below opens"
    );
    assert!(
        near(window.skip_left("needs/lab"), 5),
        "the host card is skipped"
    );
    assert_eq!(window.skip_left("ask"), None);
    window.until("the skip", |hand| skipped(hand) == ["needs/lab"]);

    // Once the user moves on, it is no longer what is in view.
    window.undo();
    window.until("the card back", |hand| cards(hand) == ["needs/lab", "ask"]);
    window.act(|frame| frame.open(stand_in("ask")));
    window.act(|frame| frame.open(Address::new(DESK, "")));
    window.deal_next();
    assert_eq!(
        window.skip_left("needs/lab"),
        None,
        "dealt again, not skipped"
    );
}

/// A card that opens another screen in its stead, as a model's cause
/// opens the thread it holds up, is what `space-j` passes over there, and
/// what `space s` snoozes, not the thread in view, and the next card
/// opens.
#[test]
fn a_card_that_opens_another_is_the_one_passed_over_and_snoozed() {
    use crate::spell::SNOOZE_THREAD;
    let mut window = Window::open();
    window.claim(vec![
        waits("for/held", 3.0, 1, 10),
        waits("ask", 1.0, 2, 10),
    ]);
    window.until("both cards", |hand| cards(hand) == ["for/held", "ask"]);

    window.deal_next();
    assert_eq!(window.in_view(), Some(stand_in("held")), "its thread opens");
    window.deal_next();
    assert_eq!(window.in_view(), Some(stand_in("ask")), "the next card");
    assert!(
        near(window.skip_left("for/held"), 5),
        "the cause is skipped"
    );

    window.undo();
    window.until("the cause back", |hand| hand.cards.len() == 2);
    window.act(|frame| frame.open(Address::new(DESK, "")));
    window.deal_next();
    assert_eq!(window.in_view(), Some(stand_in("held")));
    window.run(SNOOZE_THREAD.name, Some("1h"));
    assert!(window.facts("for/held", |facts| facts.snooze().is_some()));
    assert!(
        window.facts("held", |facts| facts.0.is_empty()),
        "the thread is neither snoozed nor reminded of"
    );
    assert_eq!(
        window.in_view(),
        Some(stand_in("ask")),
        "the next card opens"
    );
}

/// A thread the user wrote in within the hour, that has a new answer,
/// deals first and chimes once, and `space-j` opens it. Nothing rings on
/// the desk, which shows the whole hand, nor for a card not live, nor
/// for an answer in the thread in view.
#[test]
fn a_live_answer_chimes_once_and_space_j_opens_it() {
    let mut window = Window::open();
    window.claim(vec![waits("old", 3.0, 4, 120), live("before", 1, 20)]);
    window.until("the first hand", |hand| hand.cards.len() == 2);
    assert_eq!(chimes(), 0, "the desk shows the whole hand: nothing rings");

    window.act(|frame| frame.open(stand_in("old")));
    window.claim(vec![
        waits("old", 3.0, 4, 120),
        live("before", 1, 20),
        live("answer", 3, 1),
    ]);
    let hand = window.until("the answer", |hand| hand.cards.len() == 3);
    assert_eq!(
        cards(&hand),
        ["answer", "before", "old"],
        "live first, the newest first, ahead of a heavier card"
    );
    assert_eq!(chimes(), 1, "the answer rings once");
    window.claim(vec![
        waits("old", 3.0, 5, 0),
        live("before", 1, 20),
        live("answer", 3, 1),
    ]);
    window.until("more in a card not live", |hand| {
        hand.cards.iter().any(|card| card.seen() == Seen::Topic(5))
    });
    assert_eq!(chimes(), 1, "a card not live rings nothing");

    window.deal_next();
    assert_eq!(
        window.in_view(),
        Some(stand_in("answer")),
        "space-j opens what chimed"
    );

    // An answer in the thread in view is read where it lands.
    window.claim(vec![
        waits("old", 3.0, 5, 0),
        live("before", 1, 20),
        live("answer", 4, 0),
    ]);
    window.until("the answer in view", |hand| {
        hand.cards.iter().any(|card| card.seen() == Seen::Topic(4))
    });
    assert_eq!(chimes(), 1, "the card in view rings nothing");

    // On the desk the whole hand shows: nothing rings.
    window.act(|frame| frame.open(Address::new(DESK, "")));
    window.claim(vec![
        waits("old", 3.0, 5, 0),
        live("before", 2, 0),
        live("answer", 4, 0),
    ]);
    window.until("the answer on the desk", |hand| {
        hand.cards.iter().any(|card| card.seen() == Seen::Topic(2))
    });
    assert_eq!(chimes(), 1, "nothing rings on the desk");

    // Away from the desk, the next answer rings.
    window.act(|frame| frame.open(stand_in("old")));
    window.claim(vec![
        waits("old", 3.0, 5, 0),
        live("before", 3, -1),
        live("answer", 4, 0),
    ]);
    window.until("the next answer", |hand| {
        hand.cards.iter().any(|card| card.seen() == Seen::Topic(3))
    });
    assert_eq!(chimes(), 2, "and the next answer rings");
}

/// `space-j` over a card whose thread holds a half-written draft skips it
/// like any other: the drafted card deals first, its boost outweighing a
/// wait two units heavier, and once passed over
/// stays out for its skip, so two cards never deal each other back and
/// forth (`Flaky → Retry → Flaky…`).
#[test]
fn space_j_skips_a_half_written_thread_like_any() {
    let mut window = Window::open();
    let mut flaky = waits("flaky", 1.0, 7, 10);
    flaky.drafted = true;
    window.claim(vec![waits("retry", 3.0, 2, 10), flaky]);
    window.until("two cards", |hand| hand.cards.len() == 2);
    assert_eq!(
        cards(&window.hand()),
        ["flaky", "retry"],
        "the drafted card deals first, its boost over a heavier wait"
    );

    window.deal_next();
    assert_eq!(window.in_view(), Some(stand_in("flaky")));
    window.deal_next();
    assert_eq!(window.in_view(), Some(stand_in("retry")));
    assert!(
        window.skip_left("flaky").is_some(),
        "a drafted thread is skipped"
    );
    window.until("the skip", |hand| skipped(hand) == ["flaky"]);
    window.deal_next();
    assert_eq!(
        window.in_view(),
        Some(stand_in("retry")),
        "the drafted thread does not deal back"
    );
}

/// `space m` and `space s` land on a thread in view whether or not it
/// waits: a snooze of a quiet one is a reminder, which deals it then,
/// and the user stays where they are. `space d` there is no verdict.
#[test]
fn a_quiet_thread_takes_mute_and_snooze_but_not_done() {
    use crate::spell::{DONE, MUTE, SNOOZE_THREAD};
    let mut window = Window::open();
    window.claim(vec![waits("ask", 3.0, 7, 10)]);
    window.until("the card", |hand| hand.cards.len() == 1);
    window.act(|frame| frame.open(stand_in("quiet")));

    window.run(DONE.name, None);
    assert!(
        window.facts("quiet", |facts| facts.0.is_empty()),
        "done says nothing"
    );

    window.run(SNOOZE_THREAD.name, Some("3h"));
    assert_eq!(window.in_view(), Some(stand_in("quiet")), "the user stays");
    let reminder = window.facts("quiet", |facts| facts.reminder());
    let left = reminder.map(|reminder| Timestamp::now().duration_until(reminder.until));
    assert!(near(left, 180), "a reminder three hours on: {left:?}");

    window.run(MUTE.name, None);
    assert!(window.facts("quiet", |facts| facts.muted()));
    assert_eq!(window.in_view(), Some(stand_in("quiet")));

    // Over a card that waits, a snooze holds it back, and is no reminder.
    window.act(|frame| frame.open(stand_in("ask")));
    window.run(SNOOZE_THREAD.name, Some("1h"));
    assert!(window.facts("ask", |facts| facts.snooze().is_some()
        && facts.reminder().is_none()));

    // Snoozed again, it no longer waits, and is held still, not reminded of.
    window.until("the snooze", |hand| hand.cards.is_empty());
    window.act(|frame| frame.open(stand_in("ask")));
    window.run(SNOOZE_THREAD.name, Some("3h"));
    let snooze = window.facts("ask", |facts| (facts.snooze(), facts.reminder()));
    let left = snooze
        .0
        .map(|snooze| Timestamp::now().duration_until(snooze.until));
    assert!(near(left, 180), "held three hours on: {left:?}");
    assert_eq!(snooze.1, None, "no reminder");
}

/// The echo line calls a place what its system calls it, as it is now:
/// a renamed `🔒` thread its name, never the first line of its oldest
/// entry, deleted or not, that its note still holds.
#[test]
fn a_verdict_and_its_undo_name_the_place_as_its_system_does() {
    use crate::spell::MUTE;
    let mut window = Window::open();
    let address = Address::new(Address::NOTE, "0123456789abcdef0123456789abcdef");
    let note = address.as_note().expect("a note's address");
    window.act(|frame| {
        frame.say(vec![rho_ledger::attention::Write::Note {
            note,
            body: Some("stale first line\nmore".to_owned()),
            deleted: None,
        }]);
        frame.open(address.clone());
    });
    window.run(MUTE.name, None);
    assert_eq!(
        window.echoed().as_deref(),
        Some("mute: 🔒 Clinic paperwork")
    );
    window.undo();
    assert_eq!(
        window.echoed().as_deref(),
        Some("undid mute: 🔒 Clinic paperwork")
    );
    window.act(|frame| {
        frame.say(vec![rho_ledger::attention::Write::Note {
            note,
            body: None,
            deleted: Some(true),
        }]);
    });
    window.run(MUTE.name, None);
    assert_eq!(
        window.echoed().as_deref(),
        Some("mute: 🔒 Clinic paperwork")
    );
}

/// `space u` after a `🔒` entry was deleted names the entry it brings
/// back by its own words, never its thread's name or first line.
#[test]
fn undoing_a_deleted_entry_names_its_words() {
    let mut window = Window::open();
    let thread = Address::new(Address::NOTE, "0123456789abcdef0123456789abcdef");
    let entry = Address::new(Address::NOTE, "fedcba9876543210fedcba9876543210");
    let note = |address: &Address| address.as_note().expect("a note's address");
    let write = |address: &Address, body: Option<&str>| rho_ledger::attention::Write::Note {
        note: note(address),
        body: body.map(str::to_owned),
        deleted: body.is_none().then_some(true),
    };
    window.act(|frame| {
        frame.say(vec![
            write(&thread, Some("stale first line")),
            rho_ledger::attention::Write::Fact(rho_dealer::facts::Fact::About {
                node: entry.clone(),
                about: Some(thread.clone()),
            }),
            write(&entry, Some("pack the big bag\nand the charger")),
        ]);
        frame.open(thread.clone());
        let taken = frame.say(vec![write(&entry, None)]);
        let mut attention = frame.attention();
        let said = rho_ledger::attention::Said::deleted(thread.clone(), entry.clone(), taken);
        attention.write().said.push(said);
    });
    window.undo();
    assert_eq!(
        window.echoed().as_deref(),
        Some("undid delete entry: pack the big bag and the charger")
    );
    let back = window.act(|frame| frame.attention().peek().marks.note(&entry).is_some());
    assert!(back, "the entry is back");
}

/// `space d` on a column held below a stuck draft reads what it showed,
/// and says a newer message (`↑ new`) still waits.
#[test]
fn done_below_a_stuck_draft_says_the_newer_message_still_waits() {
    let mut window = Window::open();
    window.claim(vec![waits("ask", 3.0, 5, 10), waits("later", 1.0, 2, 10)]);
    window.until("both cards", |hand| cards(hand) == ["ask", "later"]);
    window.deal_next();
    window.column_shows("ask", 5);
    window.stick(true);
    window.claim(vec![waits("ask", 3.0, 7, 10), waits("later", 1.0, 2, 10)]);
    window.until("the new message", |hand| {
        hand.cards.iter().any(|card| card.seen() == Seen::Topic(7))
    });
    window.done();
    assert_eq!(
        window.echoed().as_deref(),
        Some("done: ask · a newer message still waits")
    );
    assert_eq!(window.read_through("ask"), Some(5));

    window.stick(false);
    window.act(|frame| frame.open(stand_in("later")));
    window.column_shows("later", 2);
    window.done();
    let echoed = window.echoed().unwrap_or_default();
    assert!(
        echoed.starts_with("done: later") && !echoed.contains("newer"),
        "nothing newer waits: {echoed}"
    );
}

/// A message that came while the user was on a pane beside its thread is
/// not settled by `space d` there: the column comes back to show it, and
/// says so, and the card still waits with it. Seen in the column, `space
/// d` settles it.
#[test]
fn done_on_a_pane_settles_nothing_the_column_has_not_shown() {
    let mut window = Window::open();
    window.claim(vec![waits("ask", 3.0, 5, 10), waits("later", 1.0, 2, 10)]);
    window.until("both cards", |hand| cards(hand) == ["ask", "later"]);
    window.deal_next();
    window.column_shows("ask", 5);
    window.act(|frame| frame.open_pane(stand_in("ask"), pane_of("ask")));
    assert_eq!(window.in_view(), Some(pane_of("ask")));
    window.claim(vec![waits("ask", 3.0, 7, 10), waits("later", 1.0, 2, 10)]);
    window.until("the new message", |hand| {
        hand.cards.iter().any(|card| card.seen() == Seen::Topic(7))
    });
    assert_eq!(
        window.act(|frame| frame.seen_through(&stand_in("ask"))),
        Some(Seen::Topic(5)),
        "the hidden column showed nothing new"
    );
    assert!(window.act(|frame| frame.unseen(&stand_in("ask"))), "↑ new");

    window.done();
    assert_eq!(
        window.in_view(),
        Some(stand_in("ask")),
        "back on the column"
    );
    assert_eq!(
        window.echoed().as_deref(),
        Some("done: a newer message waits in ask")
    );
    assert_eq!(window.read_through("ask"), None, "nothing settled");

    window.column_shows("ask", 7);
    assert!(!window.act(|frame| frame.unseen(&stand_in("ask"))));
    window.done();
    assert_eq!(window.in_view(), Some(stand_in("later")), "the next card");
    assert_eq!(window.read_through("ask"), Some(7));
}

/// What the column showed before the user slid onto its pane is what
/// `space d` there settles, and the thread is put away as if from its
/// column: the next card opens.
#[test]
fn done_on_a_pane_settles_what_the_column_showed() {
    let mut window = Window::open();
    window.claim(vec![waits("ask", 3.0, 5, 10), waits("later", 1.0, 2, 10)]);
    window.until("both cards", |hand| cards(hand) == ["ask", "later"]);
    window.deal_next();
    window.column_shows("ask", 5);
    window.act(|frame| frame.open_pane(stand_in("ask"), pane_of("ask")));
    assert!(!window.act(|frame| frame.unseen(&stand_in("ask"))));
    window.done();
    assert_eq!(window.in_view(), Some(stand_in("later")));
    assert_eq!(window.read_through("ask"), Some(5));
}

/// A pane's thread is the card `space-j` passes over: skipped through what
/// its column showed, not the message that came while on the pane, which
/// breaks through at once.
#[test]
fn a_skip_from_a_pane_reads_only_what_the_column_showed() {
    let mut window = Window::open();
    window.claim(vec![waits("ask", 3.0, 5, 10), waits("later", 1.0, 2, 10)]);
    window.until("both cards", |hand| cards(hand) == ["ask", "later"]);
    window.deal_next();
    window.column_shows("ask", 5);
    window.act(|frame| frame.open_pane(stand_in("ask"), pane_of("ask")));
    window.claim(vec![waits("ask", 3.0, 7, 10), waits("later", 1.0, 2, 10)]);
    window.until("the new message", |hand| {
        hand.cards.iter().any(|card| card.seen() == Seen::Topic(7))
    });
    window.deal_next();
    assert_eq!(window.in_view(), Some(stand_in("later")));
    let skipped_through = window.act(|frame| {
        let attention = frame.attention();
        let skip = attention.peek().marks.get(&stand_in("ask")).facts().skip();
        skip.map(|skip| skip.seen)
    });
    assert_eq!(skipped_through, Some(Seen::Topic(5)));
}

/// A card dealt opens on its column, though its thread was last left on
/// a pane.
#[test]
fn a_dealt_card_lands_on_its_column() {
    let mut window = Window::open();
    window.claim(vec![waits("ask", 3.0, 5, 10)]);
    window.until("the card", |hand| cards(hand) == ["ask"]);
    window.act(|frame| frame.open_pane(stand_in("ask"), pane_of("ask")));
    window.act(|frame| frame.open(Address::new(DESK, "")));
    window.deal_next();
    assert_eq!(
        window.in_view(),
        Some(stand_in("ask")),
        "dealt, on the column"
    );
    assert_eq!(window.act(|frame| frame.here()), Some(stand_in("ask")));
}

/// `space shift-j` deals from the screen it closes: the card closed is
/// skipped and not dealt again at once, and the card it uncovers is
/// neither skipped nor in the way.
#[test]
fn close_and_deal_deals_from_the_card_it_closes() {
    let mut window = Window::open();
    window.claim(vec![
        waits("a", 3.0, 5, 10),
        waits("b", 2.0, 2, 10),
        waits("c", 1.0, 2, 10),
    ]);
    window.until("three cards", |hand| cards(hand) == ["a", "b", "c"]);
    window.act(|frame| frame.open(stand_in("c")));
    window.act(|frame| frame.open(stand_in("a")));

    window.close_and_deal();
    assert_eq!(window.in_view(), Some(stand_in("b")), "the next after a");
    assert!(near(window.skip_left("a"), 5), "the card closed is skipped");
    assert_eq!(window.skip_left("c"), None, "the card uncovered is not");
    let recent = window.act(|frame| frame.recent());
    assert!(!recent.contains(&stand_in("a")), "a is closed: {recent:?}");
}

/// A verdict on the card in view deals the next card the focus lets deal,
/// as `space-j` does, not the top of the whole hand; in a quiet the desk
/// opens and says how long it holds.
#[test]
fn a_verdict_deals_only_what_the_focus_lets_deal() {
    use rho_dealer::focus::DealerFocus;
    let labelled = |mut claim: Claim, label: &str| {
        claim.labels = vec![label.to_owned()];
        claim
    };
    let mut window = Window::open();
    window.claim(vec![
        labelled(waits("tide", 3.0, 5, 10), "tide"),
        labelled(waits("rho", 2.0, 2, 10), "rho"),
        labelled(waits("rho too", 1.0, 2, 10), "rho"),
    ]);
    window.until("three cards", |hand| hand.cards.len() == 3);
    let focus = |window: &mut Window, focus: DealerFocus| {
        window.act(|_| {
            let desk: crate::system::Desk = consume_context();
            let mut held = desk.focus;
            held.set(focus);
        });
    };
    focus(&mut window, DealerFocus::Label("rho".to_owned()));
    window.act(|frame| frame.open(stand_in("rho")));
    window.done();
    assert_eq!(
        window.in_view(),
        Some(stand_in("rho too")),
        "the next in focus, not the top of the hand"
    );

    let until = Timestamp::now() + SignedDuration::from_mins(45);
    focus(&mut window, DealerFocus::QuietUntil(until));
    window.done();
    assert_eq!(window.in_view(), Some(Address::new(DESK, "")));
    assert_eq!(
        window.echoed().as_deref(),
        Some("done: rho too · quiet 45m")
    );
}

/// While the user is at the window, a live answer they can already read
/// rings nothing: in the thread in view, at its newest message. One that
/// lands below a stuck draft (`↑ new`) rings, as does any answer while
/// the window is without the keyboard or the user is idle, on the desk
/// too.
#[test]
fn a_live_answer_rings_unless_the_user_reads_it_where_it_lands() {
    let mut window = Window::open();
    window.claim(vec![live("answer", 1, 20)]);
    window.until("the first hand", |hand| hand.cards.len() == 1);
    window.act(|frame| frame.open(stand_in("answer")));
    window.column_shows("answer", 1);
    let rings = |window: &mut Window, seq: u64| {
        let before = chimes();
        // Each message newer than the last.
        window.claim(vec![live("answer", seq, -(seq as i64))]);
        window.until(&format!("message {seq}"), |hand| {
            hand.cards
                .iter()
                .any(|card| card.seen() == Seen::Topic(seq))
        });
        chimes() > before
    };
    assert!(!rings(&mut window, 2), "read where it lands");

    window.stick(true);
    assert!(rings(&mut window, 3), "below a stuck draft");
    window.stick(false);
    window.column_shows("answer", 3);
    assert!(!rings(&mut window, 4));

    window.act(|frame| frame.focused(false));
    assert!(rings(&mut window, 5), "the window is without the keyboard");
    window.act(|frame| frame.focused(true));
    window.column_shows("answer", 5);
    assert!(!rings(&mut window, 6));

    window.act(|frame| frame.idled(std::time::SystemTime::now()));
    assert!(rings(&mut window, 7), "the user is idle");
    window.act(|frame| frame.resumed());

    window.act(|frame| frame.open(Address::new(DESK, "")));
    assert!(!rings(&mut window, 8), "the desk shows the whole hand");
    window.act(|frame| frame.focused(false));
    assert!(rings(&mut window, 9), "but no one is looking at it");
}

/// `space s` keeps what the screen holds, as a `🔒` thread saves its
/// Draft as an entry, only once the time is known: not as the prompt
/// asks, nor for words that name no time.
#[test]
fn a_snooze_keeps_the_draft_only_once_its_time_is_known() {
    use crate::spell::SNOOZE_THREAD;
    let mut window = Window::open();
    window.claim(vec![waits("ask", 3.0, 7, 10)]);
    window.until("the card", |hand| hand.cards.len() == 1);
    window.act(|frame| frame.open(stand_in("ask")));

    window.run(SNOOZE_THREAD.name, None);
    assert_eq!(keeps(), 0, "the prompt asks how long first");
    window.run(SNOOZE_THREAD.name, Some("soon-ish"));
    assert_eq!(keeps(), 0, "no time, nothing kept");
    assert!(window.facts("ask", |facts| facts.snooze().is_none()));
    window.run(SNOOZE_THREAD.name, Some("1h"));
    assert_eq!(keeps(), 1);
    assert!(window.facts("ask", |facts| facts.snooze().is_some()));
}

/// `snooze thread`'s row says where the words typed after it land, anew
/// on every key, and why words that name no time do not; `tomorrow ·
/// 09:00`, as rho writes a time, reads back.
#[test]
fn the_snooze_row_previews_what_is_typed() {
    use jiff::Zoned;

    use crate::spell::SNOOZE_THREAD;
    let mut window = Window::open();
    window.claim(vec![waits("ask", 3.0, 7, 10)]);
    window.until("the card", |hand| hand.cards.len() == 1);
    window.act(|frame| frame.open(stand_in("ask")));
    let row = |window: &mut Window, typed: &str| {
        window.act(|frame| {
            let snooze = frame
                .commands()
                .into_iter()
                .find(|command| command.spelling.name == SNOOZE_THREAD.name)
                .expect("snooze thread is listed");
            let preview = snooze.preview.expect("it previews what is typed");
            preview(typed)
        })
    };
    // Where `hours` from now lands, said apart from the code under test;
    // either side of a minute turning.
    let lands = |hours: i64| {
        let now = Zoned::now();
        let at = now.checked_add(SignedDuration::from_hours(hours)).unwrap();
        let day = match at.date() == now.date() {
            true => "today",
            false => "tomorrow",
        };
        format!("→ {day} {}", at.strftime("%H:%M"))
    };
    let (before, said, after) = (lands(3), row(&mut window, "3h"), lands(3));
    assert!(
        said.starts_with(&format!("{before} · ")) || said.starts_with(&format!("{after} · ")),
        "{said:?} for 3h, not {before:?}"
    );
    assert!(said.ends_with(" · ask"), "{said:?}");
    let one = row(&mut window, "1h");
    assert_ne!(one, said, "a key typed moves the preview");
    for typed in ["tomorrow 9:00", "tomorrow · 09:00"] {
        assert_eq!(
            row(&mut window, typed),
            "→ tomorrow 09:00 · ask",
            "{typed:?}"
        );
    }
    let wrong = row(&mut window, "soon-ish");
    assert!(wrong.starts_with("say how long"), "{wrong:?}");
    assert_eq!(row(&mut window, "clear"), "→ no snooze · ask");
    // And it runs as it reads.
    window.run(SNOOZE_THREAD.name, Some("tomorrow · 09:00"));
    let until = window.facts("ask", |facts| facts.snooze().map(|snooze| snooze.until));
    let tomorrow = Zoned::now().date().tomorrow().unwrap().at(9, 0, 0, 0);
    assert_eq!(
        until,
        Some(
            tomorrow
                .to_zoned(jiff::tz::TimeZone::system())
                .unwrap()
                .timestamp()
        )
    );
}

/// While a system is still reading what it claims from, the desk says it
/// is reading, not that nothing waits; once it has read, the hand is all
/// that waits.
#[test]
fn the_desk_says_it_is_reading_until_every_system_has_read() {
    let mut window = Window::open();
    let Reading(mut reading) = window.act(|_| consume_context());
    window.act(|_| reading.set(true));
    window.claim(vec![waits("ask", 3.0, 7, 10)]);
    let desk_reads = |window: &mut Window| {
        window.act(|_| {
            let desk: crate::system::Desk = consume_context();
            let reading = *desk.reading.peek();
            reading
        })
    };
    window.until_frame("the desk reading", |_| {
        let desk: crate::system::Desk = consume_context();
        let reading = *desk.reading.peek();
        reading
    });
    assert!(window.hand().cards.is_empty());
    window.act(|_| reading.set(false));
    window.until("the card", |hand| cards(hand) == ["ask"]);
    assert!(!desk_reads(&mut window));
}

/// `until reset` ends as the account's empty allowance first resets: the
/// earliest reset reported for an allowance of it with nothing left, not
/// one with room nor another account's.
#[test]
fn until_reset_is_the_first_reset_of_what_is_empty() {
    use rho_agents_client::protocol::QuotaSummary;
    let summary = |account: &str, remaining_percent: u8, reset: i64| QuotaSummary {
        model: "opus".to_owned(),
        auth_namespace: Some(account.to_owned()),
        remaining_percent,
        burn_10m: 0,
        burn_2h: 0,
        burn_1d: 0,
        burn_3d: 0,
        reset_at_unix: Some(reset),
    };
    let reported = [
        summary("work", 0, 9_000),
        summary("work", 0, 5_000),
        summary("work", 40, 1_000),
        summary("home", 0, 2_000),
        summary("work", 0, 7_000),
    ];
    assert_eq!(
        crate::system::first_reset(&reported, "work"),
        Some(Timestamp::from_second(5_000).unwrap())
    );
}
