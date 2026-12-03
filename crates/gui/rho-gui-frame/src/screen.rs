//! What a screen is to the frame.

use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use dioxus_native::prelude::*;
use rho_dealer::facts::Seen;

use crate::frame::Place;
use crate::{Address, Command, Keyed, Mode, SearchPoint};

/// What every screen component takes: the place it shows. The frame
/// mounts one component per open place and keeps it mounted while the
/// place is among the recent ones, hidden when another is in view.
#[derive(Props, Clone, PartialEq)]
pub struct ScreenProps {
    pub address: Address,
}

/// What a verdict pressed over a screen is about (`window.Screen`): a
/// thread takes `space m` and `space s` whether or not it waits, and
/// `space d` while it waits; a screen with no thread takes none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CardHere {
    /// The screen is a card: a thread, a `🔒` one too.
    Itself,
    /// The screen is a pane on the strip of the place in view, a terminal
    /// or desktop beside its thread (`agents.attached tools on a thread
    /// take its verdicts`): verdicts land on that thread, and `done` reads
    /// only through what its column showed ([`Behaviour::seen`]). The
    /// frame says it of every pane; a screen never does.
    Attached,
    /// The screen reads a runtime notice at its point, such as the usage
    /// chart on the row of an account whose allowance ran empty: while
    /// the notice is a card, a pull passes over it and `space s` snoozes
    /// it; it is never done or muted.
    Notice,
    /// No card: the desk, a page, a chart.
    #[default]
    None,
}

/// A screen's keys: what it did with a key, given its mode.
pub type Keys = Rc<dyn Fn(&KeyboardData, Mode) -> Keyed>;

/// How a screen behaves, as the frame asks it. Each part is asked when
/// the frame needs it, so a closure reads the screen's signals as they
/// are then.
#[derive(Clone, Default)]
pub struct Behaviour {
    pub(crate) keys: Option<Keys>,
    pub(crate) commands: Option<Rc<dyn Fn() -> Vec<Command>>>,
    pub(crate) card: Option<Rc<dyn Fn() -> CardHere>>,
    pub(crate) point: Option<Rc<dyn Fn() -> Option<Address>>>,
    pub(crate) keep: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) selecting: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) busy: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) keeps_wheel: bool,
    pub(crate) seen: Option<Rc<dyn Fn() -> Option<Seen>>>,
    pub(crate) live: bool,
}

impl Behaviour {
    pub fn new() -> Self {
        Self::default()
    }

    /// The keys the frame passes on (see [`crate::keys`]), with the mode
    /// the screen is in. In `INS`, a key the screen passes is typed by the
    /// focused element.
    pub fn keys(mut self, keys: impl Fn(&KeyboardData, Mode) -> Keyed + 'static) -> Self {
        self.keys = Some(Rc::new(keys));
        self
    }

    /// The screen's own commands for `Commands`, for what is in view.
    pub fn commands(mut self, commands: impl Fn() -> Vec<Command> + 'static) -> Self {
        self.commands = Some(Rc::new(commands));
        self
    }

    pub fn card(mut self, card: impl Fn() -> CardHere + 'static) -> Self {
        self.card = Some(Rc::new(card));
        self
    }

    /// What the point is on, such as the message under the cursor, which
    /// another system's command acts on (`open transcript` at the step
    /// that wrote it).
    pub fn point(mut self, point: impl Fn() -> Option<Address> + 'static) -> Self {
        self.point = Some(Rc::new(point));
        self
    }

    /// Keeps what is being written in the screen before a snooze, as a
    /// `🔒` thread saves its Draft as an entry, and says whether anything
    /// is there to be reminded of.
    pub fn keep(mut self, keep: impl Fn() -> bool + 'static) -> Self {
        self.keep = Some(Rc::new(keep));
        self
    }

    /// Whether the keys in `NOR` extend the selection, as Helix's `v`
    /// does: the mode word says `SEL`.
    pub fn selecting(mut self, selecting: impl Fn() -> bool + 'static) -> Self {
        self.selecting = Some(Rc::new(selecting));
        self
    }

    /// Whether the screen still acts on keys it took, as a reader moves
    /// the point a frame later. While it does, the frame holds the keys
    /// typed in `NOR` and gives them on in order once it is done, so each
    /// lands where the ones before left the screen. Reading it follows it.
    pub fn busy(mut self, busy: impl Fn() -> bool + 'static) -> Self {
        self.busy = Some(Rc::new(busy));
        self
    }

    /// The screen scrolls with every wheel itself, sideways too: a
    /// sideways swipe over it never slides the strip; `alt-h` and `alt-l`
    /// still do.
    pub fn keeps_wheel(mut self) -> Self {
        self.keeps_wheel = true;
        self
    }

    /// How far the screen showed its card while it was in view: a thread,
    /// the newest message its column showed (`deal.Verdict.done`), kept
    /// while a pane beside it is in view. `None` until it has shown any.
    /// A verdict reads no further than this, and from a pane `done` slides
    /// back to the column while the card says more.
    pub fn seen(mut self, seen: impl Fn() -> Option<Seen> + 'static) -> Self {
        self.seen = Some(Rc::new(seen));
        self
    }

    /// The screen is a raw place (a page, a terminal, a desktop): in `INS`
    /// its guest takes `ctrl-j`, `ctrl-shift-j` and `ctrl-shift-backspace`
    /// too, which elsewhere deal and close (see [`crate::keys`]).
    pub fn live(mut self) -> Self {
        self.live = true;
        self
    }

    /// Each part, run in `scope`: the frame asks from its own, but what a
    /// part reads and writes (the screen's signals) belongs to the screen.
    fn in_scope(self, scope: ScopeId) -> Self {
        fn run<T>(scope: ScopeId, f: impl FnOnce() -> T) -> T {
            dioxus_vdom::Runtime::current().in_scope(scope, f)
        }
        let Self {
            keys,
            commands,
            card,
            point,
            keep,
            selecting,
            busy,
            seen,
            live,
            keeps_wheel,
        } = self;
        Self {
            keys: keys
                .map(|keys| -> Keys { Rc::new(move |key, mode| run(scope, || keys(key, mode))) }),
            commands: commands.map(|commands| -> Rc<dyn Fn() -> Vec<Command>> {
                Rc::new(move || run(scope, || commands()))
            }),
            card: card
                .map(|card| -> Rc<dyn Fn() -> CardHere> { Rc::new(move || run(scope, || card())) }),
            point: point.map(|point| -> Rc<dyn Fn() -> Option<Address>> {
                Rc::new(move || run(scope, || point()))
            }),
            keep: keep
                .map(|keep| -> Rc<dyn Fn() -> bool> { Rc::new(move || run(scope, || keep())) }),
            selecting: selecting.map(|selecting| -> Rc<dyn Fn() -> bool> {
                Rc::new(move || run(scope, || selecting()))
            }),
            busy: busy
                .map(|busy| -> Rc<dyn Fn() -> bool> { Rc::new(move || run(scope, || busy())) }),
            seen: seen.map(|seen| -> Rc<dyn Fn() -> Option<Seen>> {
                Rc::new(move || run(scope, || seen()))
            }),
            live,
            keeps_wheel,
        }
    }
}

/// One open screen, as its component and the frame both hold it. The
/// frame makes it when the place is opened, so what reads the screen in
/// view (the mode word) follows it from the start. The frame lets go of
/// it when the place is no longer kept; the screen's component gives it
/// back when it leaves the document (`Here::drop_all`), so nothing it
/// draws reads a hold that is gone. A place closed and opened again in
/// one tick gets a new hold, and with it a new component.
#[derive(Clone, Copy)]
pub struct Here {
    /// Which hold this is: the screen's component is keyed by it.
    pub(crate) serial: u64,
    pub(crate) address: CopyValue<Address>,
    /// The mode the keys are in on this screen. The screen sets `Insert`
    /// when it starts typing (and focuses what types); the frame sets
    /// `Normal` on an `escape` the screen's keys pass, and puts the focus
    /// back on its root.
    pub mode: Signal<Mode>,
    pub(crate) behaviour: CopyValue<Behaviour>,
    pub(crate) recent: Signal<Vec<Place>>,
    /// Keys that came after the place opened and before its screen said
    /// how it takes them; [`use_screen`] hands them over, in order.
    pub(crate) early: CopyValue<Vec<Rc<KeyboardData>>>,
    /// The line to land on, which the frame sets when it opens the screen
    /// for a line `Places` found in it, open already or not. The screen takes
    /// it: `here.at.take()`.
    pub at: Signal<Option<SearchPoint>>,
    /// How many times the user has brought the place into view
    /// ([`Frame::open`](crate::Frame::open)). A place restored at start,
    /// or shown because the one in front of it closed, has not been
    /// opened: a screen that takes the keys when opened leaves those in
    /// `NOR`, so keys typed after a restart reach no page. A pane is never
    /// opened so: it always comes into view in `NOR`.
    pub opened: Signal<u64>,
}

impl Here {
    pub(crate) fn new(address: Address, recent: Signal<Vec<Place>>) -> Self {
        static SERIAL: AtomicU64 = AtomicU64::new(0);
        // Owned by the window, not by whatever handler opened the place.
        Self {
            serial: SERIAL.fetch_add(1, Ordering::Relaxed),
            address: CopyValue::new_in_scope(address, ScopeId::ROOT),
            mode: Signal::new_in_scope(Mode::Normal, ScopeId::ROOT),
            behaviour: CopyValue::new_in_scope(Behaviour::default(), ScopeId::ROOT),
            recent,
            early: CopyValue::new_in_scope(Vec::new(), ScopeId::ROOT),
            at: Signal::new_in_scope(None, ScopeId::ROOT),
            opened: Signal::new_in_scope(0, ScopeId::ROOT),
        }
    }

    pub fn address(&self) -> Address {
        self.address.read().clone()
    }

    /// Whether the screen is the one in view: the place in front, or the
    /// pane on its strip in view, never both. Reading it in a component or
    /// effect follows it.
    pub fn shown(&self) -> bool {
        self.recent.read().first().map(Place::in_view) == Some(&*self.address.read())
    }

    /// Gives back what the window held for the screen, once its component
    /// has left the document.
    pub(crate) fn drop_all(self) {
        self.address.manually_drop();
        self.mode.manually_drop();
        self.behaviour.manually_drop();
        self.early.manually_drop();
        self.at.manually_drop();
        self.opened.manually_drop();
    }

    /// Holds a key for the screen until it says how it takes keys; a
    /// screen that never does gets no more than a few.
    pub(crate) fn hold(&self, key: Rc<KeyboardData>) {
        let mut early = self.early;
        let mut early = early.write();
        if early.len() < HELD {
            early.push(key);
        }
    }
}

/// The screen's hold on the frame, from inside a screen component (or any
/// component under it).
pub fn use_here() -> Here {
    use_hook(consume_context::<Here>)
}

/// A memo for a screen's data that does no work while the screen is
/// hidden: in view it follows what `f` reads, as `use_memo` does; hidden,
/// it keeps the value it had and follows only whether the screen is in
/// view, and when the screen comes back it runs `f` once. Use it for what
/// grows with the data (a thread's messages, a transcript, a list), so a
/// kept screen costs nothing while another is in view.
///
/// A screen first opened hidden (restored behind another) runs `f` once,
/// for its first value.
#[track_caller]
pub fn use_shown_memo<T: Clone + PartialEq + 'static>(
    mut f: impl FnMut() -> T + 'static,
) -> Memo<T> {
    let shown = use_shown();
    // The memo itself, once made: hidden, it gives back what it holds.
    let made = use_hook(|| Rc::new(std::cell::Cell::new(None::<Memo<T>>)));
    let memo = use_memo({
        let made = made.clone();
        move || match made.get() {
            Some(memo) if !shown() => memo.peek().clone(),
            _ => f(),
        }
    });
    made.set(Some(memo));
    memo
}

/// An effect that does no work while the screen is hidden: in view it
/// reruns when what `f` reads changes, as `use_effect` does; hidden, it
/// waits, and runs once when the screen comes back into view.
#[track_caller]
pub fn use_shown_effect(mut f: impl FnMut() + 'static) {
    let shown = use_shown();
    use_effect(move || {
        if shown() {
            f();
        }
    });
}

/// Whether the screen this is in is the one in view, as a memo: it
/// changes only when that does, not with every place the frame opens.
fn use_shown() -> Memo<bool> {
    let here = use_here();
    use_memo(move || here.shown())
}

/// Says once how the screen behaves; call it at the top of the screen
/// component.
pub fn use_screen(behaviour: impl FnOnce() -> Behaviour) -> Here {
    let here = use_here();
    use_hook(move || {
        let mut slot = here.behaviour;
        *slot.write() = behaviour().in_scope(dioxus_vdom::current_scope_id());
    });
    // The keys held while it acted on the ones before them, once it is
    // done.
    let frame = crate::use_frame();
    use_effect(move || {
        let busy = here.behaviour.peek().busy.clone();
        if here.shown() && !busy.is_some_and(|busy| busy()) {
            frame.hand_on();
        }
    });
    // The keys typed while it was coming, once it is in the document.
    use_effect(move || {
        let early = std::mem::take(&mut *here.early.write_unchecked());
        let keys = here.behaviour.peek().keys.clone();
        if let Some(keys) = keys {
            for key in early {
                keys(&key, *here.mode.peek());
            }
        }
    });
    here
}

/// How many keys a screen that is still coming holds.
const HELD: usize = 32;
