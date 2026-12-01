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
    Behaviour, CardHere, DEAL_NEXT, DESK, Dealt, Font, Frame, FrameView, Line, ScreenProps, Start,
    System, Theme, use_frame_root, use_here, use_screen,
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

/// What the stand-in system claims, and the drafts its places hold, for
/// the test to change.
#[derive(Clone, Copy)]
struct Claims(Signal<Vec<Claim>>, Signal<Vec<(Address, String)>>);

/// Claims what [`Claims`] holds; each place is its own card.
struct StandIn {
    claims: Signal<Vec<Claim>>,
    drafts: Signal<Vec<(Address, String)>>,
}

impl System for StandIn {
    fn kinds(&self) -> &'static [&'static str] {
        &["stand-in"]
    }

    fn screen(&self, address: &Address) -> Option<Component<ScreenProps>> {
        match self.is_pane(address) {
            true => Some(PaneScreen),
            false => Some(CardScreen),
        }
    }

    fn claims(&self, _marks: &Marks) -> Vec<Arc<Claim>> {
        self.claims.read().iter().cloned().map(Arc::new).collect()
    }

    fn draft(&self, address: &Address) -> Option<String> {
        self.drafts
            .peek()
            .iter()
            .find(|(at, _)| at == address)
            .map(|(_, draft)| draft.clone())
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
    let Claims(claims, _) = use_context();
    let here = use_here();
    let mut shown = use_signal(|| None::<Seen>);
    let address = props.address.clone();
    use_effect(move || {
        let says = claims
            .read()
            .iter()
            .find(|claim| claim.address == address)
            .map(|claim| claim.seen);
        if here.shown() && says.is_some() && *shown.peek() != says {
            shown.set(says);
        }
    });
    use_screen(move || {
        Behaviour::new()
            .card(|| CardHere::Itself)
            .seen(move || shown())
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
                |_| {
                    let (claims, drafts) = (Signal::new(Vec::new()), Signal::new(Vec::new()));
                    provide_context(Claims(claims, drafts));
                    Rc::new(StandIn { claims, drafts })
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
    drafts: Signal<Vec<(Address, String)>>,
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
        let Claims(claims, drafts) = dom.in_scope(ScopeId::APP, consume_context);
        Self {
            runtime,
            dom,
            frame,
            claims,
            drafts,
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

    /// The user writes `draft` in the place at `key`, unsent.
    fn draft(&mut self, key: &str, draft: &str) {
        let mut drafts = self.drafts;
        let draft = (stand_in(key), draft.to_owned());
        self.act(|_| drafts.write().push(draft));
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

/// `space-j` over a card whose thread holds a half-written draft deals
/// the next card and leaves it waiting, unskipped; over the next, whose
/// draft is empty, it skips as ever. A draft of spaces is no draft.
#[test]
fn space_j_never_skips_a_half_written_thread() {
    let mut window = Window::open();
    window.claim(vec![
        waits("drafted", 3.0, 7, 10),
        waits("empty", 2.0, 2, 10),
        waits("last", 1.0, 2, 10),
    ]);
    window.until("three cards", |hand| hand.cards.len() == 3);
    window.draft("drafted", "Half an answer");
    window.draft("empty", "  \n ");

    window.deal_next();
    assert_eq!(window.in_view(), Some(stand_in("drafted")));
    window.deal_next();
    assert_eq!(
        window.in_view(),
        Some(stand_in("empty")),
        "the next card opens"
    );
    assert_eq!(
        window.skip_left("drafted"),
        None,
        "a drafted thread is not skipped"
    );
    window.deal_next();
    assert_eq!(
        window.in_view(),
        Some(stand_in("drafted")),
        "it still deals first"
    );
    assert!(
        near(window.skip_left("empty"), 5),
        "an empty draft is skipped"
    );
    let hand = window.until("the one skip", |hand| skipped(hand) == ["empty"]);
    assert_eq!(cards(&hand), ["drafted", "last"]);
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
/// a pane; opened by name it comes back on the pane.
#[test]
fn a_dealt_card_lands_on_its_column() {
    let mut window = Window::open();
    window.claim(vec![waits("ask", 3.0, 5, 10)]);
    window.until("the card", |hand| cards(hand) == ["ask"]);
    window.act(|frame| frame.open_pane(stand_in("ask"), pane_of("ask")));
    window.act(|frame| frame.open(Address::new(DESK, "")));
    window.act(|frame| frame.open(stand_in("ask")));
    assert_eq!(window.in_view(), Some(pane_of("ask")), "as it was left");
    window.act(|frame| frame.open(Address::new(DESK, "")));
    window.deal_next();
    assert_eq!(
        window.in_view(),
        Some(stand_in("ask")),
        "dealt, on the column"
    );
    assert_eq!(window.act(|frame| frame.here()), Some(stand_in("ask")));
}
