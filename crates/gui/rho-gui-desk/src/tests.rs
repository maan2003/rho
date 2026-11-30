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
    System, Theme, use_frame_root, use_screen,
};

use crate::spell::UNDO;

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

/// Claims what [`Claims`] holds; each place is its own card.
struct StandIn {
    claims: Signal<Vec<Claim>>,
}

impl System for StandIn {
    fn kinds(&self) -> &'static [&'static str] {
        &["stand-in"]
    }

    fn screen(&self, _address: &Address) -> Option<Component<ScreenProps>> {
        Some(CardScreen)
    }

    fn claims(&self, _marks: &Marks) -> Vec<Arc<Claim>> {
        self.claims.read().iter().cloned().map(Arc::new).collect()
    }
}

#[allow(non_snake_case)]
fn CardScreen(props: ScreenProps) -> Element {
    use_screen(|| Behaviour::new().card(|| CardHere::Itself));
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
                    let claims = Signal::new(Vec::new());
                    provide_context(Claims(claims));
                    Rc::new(StandIn { claims })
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
        Self {
            runtime,
            dom,
            frame,
            claims,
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

    fn deal_next(&mut self) {
        self.act(|frame| frame.run_named(DEAL_NEXT.name, None));
    }

    fn undo(&mut self) {
        self.act(|frame| frame.run_named(UNDO.name, None));
    }

    fn here(&mut self) -> Option<Address> {
        self.act(|frame| frame.here())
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
    assert_eq!(window.here(), Some(stand_in("ask")), "the top card opens");
    assert_eq!(window.skip_left("ask"), None, "the desk is no card to skip");

    window.deal_next();
    assert_eq!(window.here(), Some(stand_in("later")));
    assert!(
        near(window.skip_left("ask"), 5),
        "a glance holds five minutes: {:?}",
        window.skip_left("ask")
    );
    let hand = window.until("the skip", |hand| skipped(hand) == ["ask"]);
    assert_eq!(cards(&hand), ["later"], "a skipped card leaves the hand");

    window.undo();
    assert_eq!(window.skip_left("ask"), None, "the skip is taken back");
    assert_eq!(window.here(), Some(stand_in("ask")), "and its card is back");
    window.until("no skip", |hand| {
        hand.skipped.is_empty() && cards(hand) == ["ask", "later"]
    });

    window.wait(Duration::from_secs(4));
    window.deal_next();
    assert_eq!(window.here(), Some(stand_in("later")));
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
        window.here(),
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
