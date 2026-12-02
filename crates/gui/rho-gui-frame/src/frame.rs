//! The frame: the recent places, the screens kept for them, the prompt,
//! the echo and status, the keys, and the attached hosts.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use dioxus_native::prelude::dioxus_html::input_data::keyboard_types::NamedKey;
use dioxus_native::prelude::*;
use futures::StreamExt as _;
use futures::channel::mpsc::UnboundedReceiver;
use jiff::{SignedDuration, Timestamp};
use rho_agent_hosts::connection::ConnEvent;
use rho_agent_hosts::hosts::{HostStatus, Hosts};
use rho_agent_hosts::{HostEvent, HostId, HostSpec, Link};
use rho_ledger::attention::{Attention, Takeback, Write};
use rho_ledger::stream::LedgerEvent;

use crate::command::{Command, Spelling, Target, Via};
use crate::keys::{self, Next, Route};
use crate::macros::{self, Macros, Named};
use crate::presence::{Clocks, Presence};
use crate::prompt::{Answer, Line, Prompt, Shape, Takes};
use crate::screen::{Behaviour, CardHere, Here};
use crate::system::{Make, System};
use crate::{Address, Mode, Theme, place, ranking};

/// The address kind of the desk, which `tab` goes to.
pub const DESK: &str = "desk";

/// How many recent places stay mounted, keeping their state; older ones
/// are still listed by `Places` and open afresh.
const KEPT: usize = 24;
/// How many recent places the window remembers, in `Places`' visit order
/// and across a restart; the oldest are forgotten, and every place a
/// system lists is still found by name.
const REMEMBERED: usize = 100;

/// Whether the mask over the notch is drawn, as this device was left
/// (`toggle notch mask`).
const NOTCH_MASK: redb::TableDefinition<(), bool> =
    redb::TableDefinition::new("gui_frame_notch_mask_v1");

/// Whether this device draws the mask over the notch: on, until the user
/// turned it off.
pub(crate) fn notch_mask(db: &rho_db::RhoDb) -> bool {
    use redb::TableHandle as _;
    let read = db.read();
    if !read.has_table(NOTCH_MASK.name()) {
        return true;
    }
    read.open_table(NOTCH_MASK)
        .get(())
        .is_none_or(|on| on.value())
}

/// How long an echo stays before the status comes back.
const ECHO: Duration = Duration::from_secs(4);
/// How long the window rests before the screen ahead is made: making it
/// in the frame of the key that asked would slow that key's own frame.
const AHEAD_AFTER: Duration = Duration::from_millis(300);

/// What the window starts with.
pub struct Start {
    pub db: rho_db::RhoDb,
    /// The user's ledger in `db`, read out ([`Attention::open`]), and what
    /// it hears from now on. A long ledger takes a while to read, so the
    /// binary reads it while it makes the window.
    pub attention: (Attention, UnboundedReceiver<LedgerEvent>),
    pub runtime: tokio::runtime::Handle,
    /// Every system, in the order the frame asks them.
    pub systems: Vec<Make>,
    pub hosts: Vec<HostSpec>,
    /// The place in view when this device kept none to return to.
    pub first: Address,
    /// The user's font.
    pub font: Font,
    /// The user's theme.
    pub theme: Theme,
}

/// The font everything is set in: the family the user chose, at the
/// weight they read it at. The binary loads the faces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Font {
    pub family: String,
    pub weight: u16,
}

/// A host as the frame shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct HostView {
    pub id: HostId,
    /// Which machine it is, the same on every device.
    pub key: rho_agent_hosts::HostKey,
    pub name: String,
    pub status: HostStatus,
    /// When `status` last changed.
    pub since: std::time::SystemTime,
}

struct Shared {
    systems: Vec<Rc<dyn System>>,
    hosts: Hosts,
    links: HashMap<HostId, Link>,
    db: rho_db::RhoDb,
    runtime: tokio::runtime::Handle,
    root: Option<Rc<MountedData>>,
    font: Font,
    theme: Theme,
    /// The window's shell, for the clipboard; none in a test.
    shell: Option<crate::hosts::Shell>,
    /// Writes down where the user is, for the next start.
    place: place::Writer,
    /// The commands run last, by name, most recent first.
    ran: Vec<String>,
    /// What the echo line said lately, oldest first, for `show messages`.
    said: VecDeque<Said>,
    /// Keys typed while the screen in view still acted on the ones before
    /// them ([`Behaviour::busy`](crate::Behaviour::busy)), oldest first.
    held: VecDeque<Rc<KeyboardData>>,
    /// Whether an editor asked for the next key whole.
    next_key: crate::NextKey,
    /// What `Places` keeps from one opening to the next.
    places: Rc<crate::places::Kept>,
}

/// How many echoes `show messages` keeps.
const SAID_KEPT: usize = 100;

/// One echo as `show messages` lists it: what it said, and when.
struct Said {
    text: String,
    at: Timestamp,
}

/// The prompt while it is open.
#[derive(Clone)]
pub(crate) struct Asking {
    pub(crate) prompt: Prompt,
    pub(crate) chosen: usize,
    /// The line as the prompt was last told of it ([`Frame::line_moved`]):
    /// a paste changes it after its key.
    told: String,
    /// `enter` came while no row answered yet and more may come in
    /// (`searching…`): the first row to come answers it.
    entered: bool,
}

/// The window, as every system and screen holds it. Cheap to copy into
/// closures.
#[derive(Clone, Copy)]
pub struct Frame {
    /// Most recent first; the first is in view.
    recent: Signal<Vec<Place>>,
    echo: Signal<Option<String>>,
    echoes: Signal<u64>,
    asking: Signal<Option<Asking>>,
    /// Whether a prompt is open, from [`Self::asking`]: it moves as the
    /// prompt opens or closes, not with each key typed in it.
    prompting: Memo<bool>,
    /// The open prompt's line, one for the window that each prompt starts
    /// anew.
    line: CopyValue<Rc<dyn Line>>,
    hosts: Signal<Vec<HostView>>,
    armed: Signal<bool>,
    /// `Q` and `@`; the status bar says while one records.
    macros: Signal<Macros>,
    /// Whether the black mask over the notch is drawn (`toggle notch
    /// mask`); on a display without a notch the screen can have the room.
    notch_mask: Signal<bool>,
    /// Each kept place's screen, made when the place is opened.
    heres: Signal<HashMap<Address, Here>>,
    /// The place a key is about to bring, such as the card a verdict
    /// deals next: its screen is kept behind the one in view, made and
    /// laid out, so it comes up within the key's frame ([`Frame::ready`]).
    ahead: Signal<Option<Address>>,
    /// Counts `ready` calls, so only the latest one is made after the rest.
    readies: CopyValue<u64>,
    /// When a key last came: the screen ahead waits for a rest from them.
    keyed: CopyValue<Option<tokio::time::Instant>>,
    /// The place in view, and since when it has been; or the card a
    /// visit answered for ([`System::visit`]), which has no screen of its
    /// own, from when it was dealt until the places next move
    /// ([`Frame::visited`]).
    shown: CopyValue<Option<(Address, tokio::time::Instant)>>,
    /// The user's own facts and marks, synced sealed between devices.
    attention: Signal<Attention>,
    /// The place a command typed with a place after its name runs at
    /// (`stop agent clock`), while it runs: it is here, with no screen.
    acting: CopyValue<Option<Address>>,
    /// The sideways gesture under way, which slides along a strip once.
    swipe: CopyValue<crate::strip::Swipe>,
    /// Whether the user is at the window ([`Frame::attended`]), and when
    /// they were away ([`Frame::away`]).
    presence: Signal<Presence>,
    /// The clocks as an input or a tick last looked at them: a jump of
    /// the wall clock since is a sleep ([`Frame::look_at_clocks`]).
    clocks: CopyValue<Clocks>,
    shared: CopyValue<RefCell<Shared>>,
}

/// A recent place.
///
/// A place may have a strip: its own screen, the column, then the panes
/// attached to it ([`System::attached`]), such as a thread's terminals.
/// `pane` is the one in view, `None` on the column. A pane is never a
/// place of its own: it is in no `Places` and closing it shows its column.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Place {
    pub(crate) address: Address,
    pane: Option<Address>,
    /// The panes shown on the strip and not closed since: each stays
    /// mounted with the place while it is attached, so sliding away from
    /// a terminal and back keeps its scrollback and its attachment.
    shown: Vec<Address>,
}

impl Place {
    fn new(address: Address) -> Self {
        Self {
            address,
            pane: None,
            shown: Vec::new(),
        }
    }

    /// The screen of the place in view while it is in front: its pane, or
    /// its column.
    pub(crate) fn in_view(&self) -> &Address {
        self.pane.as_ref().unwrap_or(&self.address)
    }
}

/// Makes the frame at the window's root component, from what `start`
/// gives, with `line` for its prompts, and provides it to every component
/// under it.
pub fn use_frame_root(line: impl Line + 'static, start: impl FnOnce() -> Start) -> Frame {
    let frame = use_hook(move || {
        let start = start();
        let (sink, mut events) = futures::channel::mpsc::unbounded::<HostEvent>();
        let (attention, mut ledger_events) = start.attention;
        let place = place::Writer::spawn(start.db.clone());
        let ran = place::ran(&start.db);
        // The frame is the window's: what it holds is owned by the topmost
        // scope, as a screen's hold is, so a task anywhere in the window
        // may read it.
        let window = ScopeId::ROOT;
        let asking = Signal::new_in_scope(None::<Asking>, window);
        // Made in the root component, which the window lives as long as.
        let prompting = Memo::new(move || asking.read().is_some());
        let frame = Frame {
            recent: Signal::new_in_scope(Vec::new(), window),
            echo: Signal::new_in_scope(None, window),
            echoes: Signal::new_in_scope(0, window),
            asking,
            prompting,
            line: CopyValue::new_in_scope(Rc::new(line) as Rc<dyn Line>, window),
            hosts: Signal::new_in_scope(Vec::new(), window),
            armed: Signal::new_in_scope(false, window),
            macros: Signal::new_in_scope(Macros::default(), window),
            notch_mask: Signal::new_in_scope(notch_mask(&start.db), window),
            heres: Signal::new_in_scope(HashMap::new(), window),
            ahead: Signal::new_in_scope(None, window),
            readies: CopyValue::new_in_scope(0, window),
            keyed: CopyValue::new_in_scope(None, window),
            shown: CopyValue::new_in_scope(None, window),
            attention: Signal::new_in_scope(attention, window),
            acting: CopyValue::new_in_scope(None, window),
            swipe: CopyValue::new_in_scope(Default::default(), window),
            presence: Signal::new_in_scope(
                Presence::opened(place::last_input(&start.db), SystemTime::now()),
                window,
            ),
            clocks: CopyValue::new_in_scope(Clocks::now(), window),
            shared: CopyValue::new_in_scope(
                RefCell::new(Shared {
                    systems: Vec::new(),
                    hosts: Hosts::new(Arc::new(sink)),
                    links: HashMap::new(),
                    db: start.db,
                    runtime: start.runtime,
                    root: None,
                    font: start.font,
                    theme: start.theme,
                    shell: try_consume_context::<crate::hosts::Shell>(),
                    ran,
                    place,
                    said: VecDeque::new(),
                    held: VecDeque::new(),
                    next_key: crate::NextKey::of_window(),
                    places: Default::default(),
                }),
                window,
            ),
        };
        provide_context(frame);
        // The hosts that need the user are cards of the frame's own.
        let systems: Vec<_> = start
            .systems
            .iter()
            .map(|make| make(frame))
            .chain([crate::hosts::cards(frame)])
            .collect();
        frame.shared.read().borrow_mut().systems = systems;
        crate::places::follow_the_deal(frame);
        // A pane is never a place of its own: a terminal an older window
        // kept among the places is left out.
        let places = place::load(&frame.db(), start.first, Timestamp::now(), |address| {
            frame.system_of(address).is_some() && !frame.is_pane(address)
        });
        let mut recent = frame.recent;
        recent.set(places.into_iter().map(Place::new).collect());
        frame.keep_heres();
        crate::pairing::ask_first(frame);
        for spec in start.hosts {
            frame.attach(spec);
        }
        spawn(async move {
            while let Some(event) = events.next().await {
                frame.host_event(event);
            }
        });
        // A machine waking from sleep is seen within a tick of it, with
        // no input: the monotonic clock the tick waits on stood still.
        spawn(async move {
            loop {
                // The timer is made on the runtime: the window's thread has
                // no reactor.
                let tick = frame
                    .runtime()
                    .spawn(async { tokio::time::sleep(crate::presence::TICK).await });
                if tick.await.is_err() {
                    return;
                }
                frame.look_at_clocks();
            }
        });
        spawn(async move {
            let mut attention = frame.attention;
            while let Some(event) = ledger_events.next().await {
                // A phrase the first host's ledger did not open is asked
                // for again, with why; one `new` waited for is shown.
                match event {
                    rho_ledger::stream::LedgerEvent::PhraseRefused(secret) => {
                        crate::pairing::refused(frame, secret);
                        continue;
                    }
                    rho_ledger::stream::LedgerEvent::Made(secret) => {
                        crate::pairing::made(frame, secret);
                        continue;
                    }
                    rho_ledger::stream::LedgerEvent::NewRefused => {
                        crate::pairing::new_refused(frame);
                        continue;
                    }
                    _ => {}
                }
                let (_, lines) = attention.write().ledger_event(event);
                for line in lines {
                    frame.echo(line);
                }
            }
        });
        frame
    });
    // A paste comes back after its key.
    use_effect(move || frame.line_moved());
    frame
}

/// The frame, from any component under the root.
pub fn use_frame() -> Frame {
    use_hook(consume_context::<Frame>)
}

impl Frame {
    /// The place in view, or the place a command runs at
    /// (`Self::run_at`): what commands act on. From a pane that is its
    /// thread, whose commands act on it from its strip.
    pub fn here(&self) -> Option<Address> {
        if let Some(acting) = self.acting.peek().clone() {
            return Some(acting);
        }
        self.recent
            .read()
            .first()
            .map(|place| place.address.clone())
    }

    /// The screen in view: a pane on the strip of the place in view, when
    /// one is, else the place ([`Self::here`]).
    pub fn in_view(&self) -> Option<Address> {
        if let Some(acting) = self.acting.peek().clone() {
            return Some(acting);
        }
        self.recent
            .read()
            .first()
            .map(|place| place.in_view().clone())
    }

    /// The panes on `place`'s strip, as the systems attach them
    /// ([`System::attached`]); reading it follows them.
    pub fn attached(&self, place: &Address) -> Vec<Address> {
        self.systems()
            .iter()
            .flat_map(|system| system.attached(place))
            .collect()
    }

    /// Whether some system's `address` is only ever a pane.
    fn is_pane(&self, address: &Address) -> bool {
        self.system_of(address)
            .is_some_and(|system| system.is_pane(address))
    }

    /// Whether the place in view has a strip: panes beside its column, or
    /// one in view.
    fn on_strip(&self) -> bool {
        let Some(front) = self.recent.peek().first().cloned() else {
            return false;
        };
        front.pane.is_some() || !self.attached(&front.address).is_empty()
    }

    /// How far `place`'s screen showed its card ([`Behaviour::seen`]),
    /// kept while a pane beside it is in view.
    pub fn seen_through(&self, place: &Address) -> Option<rho_dealer::facts::Seen> {
        let here = self.here_of(place)?;
        let seen = here.behaviour.peek().seen.clone()?;
        seen()
    }

    /// Whether `place`'s card says more than its column showed: a newer
    /// message waits that the user has not seen (`↑ new` on a pane). Only
    /// a card read by position ([`Seen::Topic`]) can say so. Reading it
    /// follows the hand.
    ///
    /// [`Seen::Topic`]: rho_dealer::facts::Seen::Topic
    pub fn unseen(&self, place: &Address) -> bool {
        use rho_dealer::facts::Seen;
        let Some(crate::Dealt(hand)) = self.published::<crate::Dealt>() else {
            return false;
        };
        let says = hand
            .read()
            .cards
            .iter()
            .find(|card| card.address() == place)
            .map(rho_dealer::Card::seen);
        match (says, self.seen_through(place)) {
            (Some(Seen::Topic(newest)), Some(Seen::Topic(shown))) => newest > shown,
            (Some(Seen::Topic(_)), None) => true,
            _ => false,
        }
    }

    /// The places most recent first, the one in view first.
    pub fn recent(&self) -> Vec<Address> {
        self.recent
            .read()
            .iter()
            .map(|place| place.address.clone())
            .collect()
    }

    /// Brings `place` into view with `pane` on its strip in view, in `NOR`:
    /// keys typed as it slides in reach no shell (`agents.Terminal`). The
    /// pane need not be listed yet, as a terminal just asked for is not.
    pub fn open_pane(&self, place: Address, pane: Address) {
        self.bring(place);
        self.show_pane(Some(pane));
    }

    /// `alt-h` (`left`) or `alt-l`: the next screen along the strip of the
    /// place in view, stopping at either end. A pane the strip does not
    /// list, such as a workset's log or a terminal still starting, sits
    /// just beside the column: `alt-h` goes to the column, `alt-l` to the
    /// first pane listed.
    fn slide(&self, left: bool) {
        let Some(front) = self.recent.peek().first().cloned() else {
            return;
        };
        let panes = self.attached(&front.address);
        // The column is 0, the panes after it.
        let at = match &front.pane {
            None => 0,
            Some(pane) => match panes.iter().position(|listed| listed == pane) {
                Some(at) => at + 1,
                None if left => return self.show_pane(None),
                None => match panes.first() {
                    Some(first) => return self.show_pane(Some(first.clone())),
                    None => return,
                },
            },
        };
        let to = match left {
            true => at.saturating_sub(1),
            false if at < panes.len() => at + 1,
            false => return,
        };
        if to == at {
            return;
        }
        self.show_pane(to.checked_sub(1).map(|at| panes[at].clone()));
    }

    /// How many panes are attached beside the column in view, for the
    /// mark at its right edge; none while a pane is in view or a prompt
    /// is open. Reading it follows them.
    pub(crate) fn beside(&self) -> usize {
        let front = self.recent.read().first().cloned();
        match front {
            Some(front) if front.pane.is_none() => self.attached(&front.address).len(),
            _ => 0,
        }
    }

    /// A wheel event no strip of columns under the pointer took: a
    /// sideways swipe slides along the strip of the place in view, as
    /// `alt-h` and `alt-l` do. A live guest takes its own wheel.
    pub(crate) fn wheel(&self, event: &Event<WheelData>) {
        use dioxus_native::prelude::dioxus_html::geometry::WheelDelta;
        let data = event.data();
        let Some(native) = data.downcast::<dioxus_native::NativeWheelData>() else {
            return;
        };
        let (x, y) = match data.delta() {
            WheelDelta::Pixels(delta) => (delta.x, delta.y),
            WheelDelta::Lines(delta) => (
                delta.x * crate::strip::Swipe::LINE,
                delta.y * crate::strip::Swipe::LINE,
            ),
            WheelDelta::Pages(delta) => (delta.x * 800.0, delta.y * 800.0),
        };
        let mut swipe = self.swipe;
        let toward = swipe.write().heard(
            (x, y),
            native.phase(),
            native.source(),
            std::time::Instant::now(),
        );
        let guest = self.mode() == Mode::Insert && self.behaviour().live;
        // A strip of columns under the pointer keeps its sideways wheel
        // (`overscroll-behavior-x: contain`).
        if self.asking.peek().is_some() || guest || native.contained_x() || !self.on_strip() {
            return;
        }
        match toward {
            Some(crate::strip::Toward::Left) => self.slide(true),
            Some(crate::strip::Toward::Right) => self.slide(false),
            None => {}
        }
    }

    /// Shows `pane` on the strip of the place in front, or its column; a
    /// pane comes into view in `NOR`.
    fn show_pane(&self, pane: Option<Address>) {
        let mut recent = self.recent;
        recent.with_mut(|recent| {
            if let Some(front) = recent.first_mut() {
                if let Some(pane) = &pane
                    && !front.shown.contains(pane)
                {
                    front.shown.push(pane.clone());
                }
                front.pane = pane.clone();
            }
        });
        self.keep_heres();
        if let Some(pane) = &pane
            && let Some(here) = self.here_of(pane)
        {
            let mut mode = here.mode;
            mode.set(Mode::Normal);
        }
        self.refocus();
    }

    /// Brings `address` into view: the screen kept for it as it was left,
    /// or a new one.
    pub fn open(&self, address: Address) {
        if self
            .system_of(&address)
            .is_some_and(|system| system.visit(&address))
        {
            // Its system answered it where the user is, or opened another
            // place for it: it is the card in view all the same, until the
            // places move again.
            let mut shown = self.shown;
            shown.set(Some((address, tokio::time::Instant::now())));
            return;
        }
        self.bring(address);
    }

    /// The card with no screen of its own that the last visit answered
    /// ([`System::visit`]), such as a host that needs the user, while the
    /// places have not moved since: it is the card in view, which a pull
    /// passes over and a verdict lands on, though the screen in view is
    /// another's.
    pub fn visited(&self) -> Option<Address> {
        if self.acting.peek().is_some() {
            return None;
        }
        let in_view = self
            .recent
            .peek()
            .first()
            .map(|place| place.in_view().clone());
        self.shown
            .peek()
            .as_ref()
            .map(|(address, _)| address)
            .filter(|shown| Some(*shown) != in_view.as_ref())
            .cloned()
    }

    fn bring(&self, address: Address) {
        let mut recent = self.recent;
        recent.with_mut(|recent| {
            // Brought back, a place comes back on its column, whatever pane
            // it was left on (`chat.Thread.open`).
            let kept = recent.iter().find(|held| held.address == address).cloned();
            recent.retain(|held| held.address != address);
            // The panes it showed stay mounted (`Place::shown`).
            let place = match kept {
                Some(kept) => Place { pane: None, ..kept },
                None => Place::new(address.clone()),
            };
            recent.insert(0, place);
            // The desk is no place to go back to: it is among the places
            // only while in view, and `tab` and its name reach it from
            // anywhere (`window.Places`).
            if let Some(at) = (recent.iter().skip(1)).position(|held| held.address.kind() == DESK) {
                recent.remove(at + 1);
            }
        });
        self.keep_heres();
        if let Some(here) = self.here_of(&address) {
            let mut opened = here.opened;
            opened += 1;
        }
        self.keep_place();
    }

    /// The window got (`true`) or lost the keyboard. Back after a cold
    /// return, the desk is on screen ([`Frame::returned`]).
    pub fn focused(&self, focused: bool) {
        let mut presence = self.presence;
        let back = presence.write().focused(focused, SystemTime::now());
        if let Some(away) = back {
            self.returned(away);
        }
    }

    /// The device has had no input since `since`.
    pub fn idled(&self, since: SystemTime) {
        let mut presence = self.presence;
        presence.write().idled(since);
    }

    /// Input came back to the device. Back after a cold return while the
    /// window has the keyboard, the desk is on screen.
    pub fn resumed(&self) {
        let mut presence = self.presence;
        let back = presence.write().resumed(SystemTime::now());
        if let Some(away) = back {
            self.returned(away);
        }
    }

    /// Whether the user is at the window: it has the keyboard and the
    /// device is not idle. What comes to the screen in view while they are
    /// not is news to them, and chimes (`window.Status line`).
    pub fn attended(&self) -> bool {
        self.presence.peek().attended()
    }

    /// When the user was away from the window, now too while they are:
    /// what a due snooze reads ([`rho_dealer::Away`]). Reading it follows
    /// them as they leave and come back.
    pub fn away(&self) -> rho_dealer::Away {
        self.presence.read().away()
    }

    /// How often the machine woke from sleep while the window ran:
    /// reading it follows each wake, as ages and the deal move on then.
    pub fn woke(&self) -> u64 {
        self.presence.read().woke()
    }

    /// Looks at the clocks, on each input and on a tick: when the wall
    /// clock jumped past the monotonic one since the last look, the machine
    /// slept, and a sleep at the window is time away, a cold return when
    /// long (the lid shut seconds after the last key, before the device
    /// counted as idle).
    pub(crate) fn look_at_clocks(&self) {
        let now = Clocks::now();
        let mut clocks = self.clocks;
        let before = *clocks.peek();
        clocks.set(now);
        let Some(from) = before.slept_since(&now) else {
            return;
        };
        let mut presence = self.presence;
        let away = presence.write().slept(from, SystemTime::now());
        if let Some(away) = away {
            self.returned(away);
        }
    }

    /// The user is back after `away` without input anywhere on the device:
    /// after a cold return the desk is on screen (`desk.a cold return
    /// opens the desk`), as after a cold start.
    fn returned(&self, away: std::time::Duration) {
        let away = SignedDuration::try_from(away).unwrap_or(SignedDuration::MAX);
        if place::is_cold(away) && self.here().is_none_or(|here| here.kind() != DESK) {
            self.open(Address::new(DESK, ""));
        }
    }

    /// Closes the screen in view, back to the place before it, or the desk.
    /// A pane closes to its place's column and lets its screen go; its
    /// terminal or desktop runs on (`window.Screen.close`).
    pub fn close(&self) {
        if self
            .recent
            .peek()
            .first()
            .is_some_and(|front| front.pane.is_some())
        {
            let mut recent = self.recent;
            recent.with_mut(|recent| {
                if let Some(front) = recent.first_mut() {
                    front
                        .shown
                        .retain(|shown| Some(shown) != front.pane.as_ref());
                }
            });
            return self.show_pane(None);
        }
        let mut recent = self.recent;
        recent.with_mut(|recent| {
            if !recent.is_empty() {
                recent.remove(0);
            }
            if recent.is_empty() {
                recent.push(Place::new(Address::new(DESK, "")));
            }
        });
        self.keep_heres();
        self.keep_place();
        // The element that had the keys, if the screen was writing, is
        // gone with it: the keys come back to the window, or none would
        // reach it.
        self.refocus();
    }

    /// Closes `address` wherever it is among the places, in view or not
    /// (a page whose tab went away); with nothing left, the desk.
    pub fn close_place(&self, address: &Address) {
        let in_view = self.recent.peek().first().map(|place| &place.address) == Some(address);
        let mut recent = self.recent;
        recent.with_mut(|recent| {
            recent.retain(|held| held.address != *address);
            if recent.is_empty() {
                recent.push(Place::new(Address::new(DESK, "")));
            }
        });
        self.keep_heres();
        self.keep_place();
        if in_view {
            self.refocus();
        }
    }

    /// `address` was visited just now, though the user is still where
    /// they were, such as a thread started from its own screen: it is the most
    /// recent place behind the one in view.
    pub fn remember(&self, address: Address) {
        let mut recent = self.recent;
        recent.with_mut(|recent| {
            if recent.first().is_some_and(|held| held.address == address) {
                return;
            }
            recent.retain(|held| held.address != address);
            let at = recent.len().min(1);
            recent.insert(at, Place::new(address));
        });
        self.keep_heres();
        self.keep_place();
    }

    /// `new` is `old` under another name and takes its place among the
    /// places, in view or not, rather than adding one: an unsent thread
    /// becoming the thread it started. Nothing happens when `old` is not among
    /// them. Its screen keeps the mode the old one was in: keys typed
    /// while the new screen is still coming go on as they went, and none
    /// typed in `INS` runs as a `NOR` command.
    pub fn replace(&self, old: &Address, new: Address) {
        let mode = self.here_of(old).map(|here| *here.mode.peek());
        let mut recent = self.recent;
        let replaced = recent.with_mut(|recent| {
            let Some(at) = recent.iter().position(|held| held.address == *old) else {
                return false;
            };
            recent[at].address = new.clone();
            // Where `new` was already, it is no longer.
            let mut index = 0;
            recent.retain(|held| {
                let keep = index == at || held.address != new;
                index += 1;
                keep
            });
            true
        });
        if replaced {
            self.keep_heres();
            if let (Some(mode), Some(here)) = (mode, self.here_of(&new)) {
                let mut kept = here.mode;
                kept.set(mode);
            }
            self.keep_place();
        }
    }

    /// Forgets the places past [`REMEMBERED`], and writes the rest down
    /// for the next start.
    fn keep_place(&self) {
        if self.recent.peek().len() > REMEMBERED {
            let mut recent = self.recent;
            recent.write().truncate(REMEMBERED);
        }
        let places = self
            .recent
            .peek()
            .iter()
            .map(|place| place.address.clone())
            .collect();
        self.shared
            .read()
            .borrow()
            .place
            .write(place::Write::Places(places));
    }

    /// How long the place in view has been in view: a card skipped
    /// sooner than [`rho_dealer::curve::READ_DWELL`] was only glanced at.
    pub fn in_view_for(&self) -> std::time::Duration {
        self.shown
            .peek()
            .as_ref()
            .map_or(std::time::Duration::ZERO, |(_, since)| since.elapsed())
    }

    /// Notes when the place in view came into view, as the places move;
    /// a card visited before is no longer in view.
    fn note_shown(&self) {
        let here = self
            .recent
            .peek()
            .first()
            .map(|place| place.in_view().clone());
        let mut shown = self.shown;
        if shown.peek().as_ref().map(|(address, _)| address) != here.as_ref() {
            shown.set(here.map(|address| (address, tokio::time::Instant::now())));
        }
    }

    /// Makes the screen of every kept place that has none, and gives back
    /// those of places no longer kept: their screens start afresh.
    fn keep_heres(&self) {
        self.note_shown();
        let kept = self.kept_addresses();
        let mut heres = self.heres;
        let (missing, gone): (Vec<_>, Vec<_>) = {
            let held = heres.peek();
            (
                kept.iter()
                    .filter(|address| !held.contains_key(*address))
                    .cloned()
                    .collect(),
                held.keys()
                    .filter(|address| !kept.contains(address))
                    .cloned()
                    .collect(),
            )
        };
        if missing.is_empty() && gone.is_empty() {
            return;
        }
        let mut heres = heres.write();
        // The screen's component gives the hold back as it leaves.
        for address in gone {
            heres.remove(&address);
        }
        for address in missing {
            heres.insert(address.clone(), Here::new(address, self.recent));
        }
    }

    /// The screen kept for `address`, which the frame made when it was
    /// opened.
    pub(crate) fn here_of(&self, address: &Address) -> Option<Here> {
        self.heres.peek().get(address).copied()
    }

    /// Says something on the echo line for a few seconds: of words of
    /// several lines, such as an error a host sent, the first. `show
    /// messages` lists it later.
    pub fn echo(&self, words: impl Into<String>) {
        let words: String = words.into();
        let line = words.lines().next().unwrap_or_default().to_owned();
        tracing::info!(text = %words, "echo");
        {
            let shared = self.shared.read();
            let said = &mut shared.borrow_mut().said;
            if said.len() == SAID_KEPT {
                said.pop_front();
            }
            said.push_back(Said {
                text: line.clone(),
                at: Timestamp::now(),
            });
        }
        let (mut echo, mut echoes) = (self.echo, self.echoes);
        echo.set(Some(line));
        let id = echoes() + 1;
        echoes.set(id);
        // Made on the runtime: a tokio timer needs one to exist.
        let sleep = self
            .runtime()
            .spawn(async { tokio::time::sleep(ECHO).await });
        // The window's own: the echo goes after its life even when the
        // screen that said it is gone, as a terminal closed after
        // `terminal disconnected: input dropped`.
        dioxus_vdom::spawn_forever(async move {
            let _ = sleep.await;
            if echoes() == id {
                echo.set(None);
            }
        });
    }

    /// Opens a prompt; it takes every key until it closes.
    pub fn ask(&self, prompt: Prompt) {
        self.line.read().start(&prompt.line);
        let typed = prompt.typed.clone();
        let text = prompt.line.clone();
        let mut asking = self.asking;
        asking.set(Some(Asking {
            prompt,
            chosen: 0,
            told: text.clone(),
            entered: false,
        }));
        if let Some(typed) = typed {
            typed(*self, &text);
        }
    }

    /// The open prompt's line as typed so far; reading it follows it.
    pub(crate) fn line(&self) -> String {
        self.line.read().text()
    }

    /// The prompt's line, drawn.
    pub(crate) fn line_view(&self) -> Element {
        self.line.read().view()
    }

    /// The prompt's line may have changed, by a key or a paste come back:
    /// if it did, the first answer is chosen again, and the prompt told.
    /// Reading the line follows it.
    fn line_moved(&self) {
        let text = self.line();
        let stale = self
            .asking
            .peek()
            .as_ref()
            .is_some_and(|open| open.told != text);
        if !stale {
            return;
        }
        let mut asking = self.asking;
        let typed = asking.write().as_mut().and_then(|open| {
            open.told = text.clone();
            open.chosen = 0;
            open.entered = false;
            open.prompt.typed.clone()
        });
        if let Some(typed) = typed {
            typed(*self, &text);
        }
    }

    /// The open prompt's answers moved without a key, as `Places`' words
    /// found in messages come in: it is drawn again, and an `enter` that
    /// waited for them is answered once a row came, or none can.
    pub(crate) fn answers_moved(&self) {
        let mut asking = self.asking;
        let entered = asking.peek().as_ref().is_some_and(|open| open.entered);
        if !entered {
            asking.write();
            return;
        }
        let Some(open) = asking.peek().clone() else {
            return;
        };
        let text = self.line();
        let answers = (open.prompt.answers)(&text);
        if answers.is_empty() && open.searching() {
            asking.write();
            return;
        }
        asking.set(None);
        (open.prompt.answer)(*self, text, answers.into_iter().next());
    }

    /// The user's ledger: read `attention().read().marks` in a component
    /// or memo to follow every change, from this device or another.
    pub fn attention(&self) -> Signal<Attention> {
        self.attention
    }

    /// Says `writes` in the ledger; returns what takes each back.
    pub fn say(&self, writes: Vec<Write>) -> Vec<Takeback> {
        let mut attention = self.attention;
        attention.write().say(writes).0
    }

    /// The hosts and how each is, as the frame last heard.
    pub fn hosts(&self) -> Vec<HostView> {
        self.hosts.read().clone()
    }

    /// The link to a host, to open a stream of one's own on it.
    pub fn link(&self, host: HostId) -> Option<Link> {
        self.shared.read().borrow().links.get(&host).cloned()
    }

    pub fn db(&self) -> rho_db::RhoDb {
        self.shared.read().borrow().db.clone()
    }

    pub fn runtime(&self) -> tokio::runtime::Handle {
        self.shared.read().borrow().runtime.clone()
    }

    /// What `Places` keeps from one opening to the next.
    pub(crate) fn kept_places(&self) -> Rc<crate::places::Kept> {
        self.shared.read().borrow().places.clone()
    }

    /// Every system, for one that asks the others, such as the dealer.
    pub fn systems(&self) -> Vec<Rc<dyn System>> {
        self.shared.read().borrow().systems.clone()
    }

    /// The mode the keys are in on the screen in view.
    pub fn mode(&self) -> Mode {
        self.current().map_or(Mode::Normal, |here| (here.mode)())
    }

    /// The mode word of the screen in view: `SEL` for `NOR` keys that
    /// extend the selection.
    /// The register a macro is being recorded into (`Q`).
    pub(crate) fn recording(&self) -> Option<char> {
        self.macros.read().recording()
    }

    pub(crate) fn mode_word(&self) -> &'static str {
        match self.mode() {
            Mode::Normal
                if self
                    .behaviour()
                    .selecting
                    .is_some_and(|selecting| selecting()) =>
            {
                "SEL"
            }
            mode => mode.word(),
        }
    }

    /// The card a verdict lands on, from the screen in view. A place a
    /// command runs at (`Self::run_at`) is its own card, as rho-gui
    /// acted from a place named after a command.
    pub fn card_here(&self) -> CardHere {
        if self.acting.peek().is_some() {
            return CardHere::Itself;
        }
        if self
            .recent
            .peek()
            .first()
            .is_some_and(|front| front.pane.is_some())
        {
            return CardHere::Attached;
        }
        self.behaviour().card.map_or(CardHere::None, |card| card())
    }

    /// What the point is on in the screen in view.
    pub fn point(&self) -> Option<Address> {
        self.behaviour().point.and_then(|point| point())
    }

    /// Keeps what the screen in view is writing, before a snooze, and says
    /// whether it holds anything to be reminded of ([`Behaviour::keep`]).
    pub fn keep(&self) -> bool {
        self.behaviour().keep.is_none_or(|keep| keep())
    }

    /// What `address` is called, by the system that holds it.
    pub fn title(&self, address: &Address) -> Option<String> {
        self.system_of(address)?.title(address)
    }

    /// What the window calls `agent`, by the system that holds it.
    pub fn agent_name(&self, agent: rho_agent_types::AgentId) -> Option<String> {
        self.systems()
            .iter()
            .find_map(|system| system.agent_name(agent))
    }

    /// Dials `spec`'s host with every system's streams. A machine named
    /// twice is attached once, under the first name.
    pub fn attach(&self, spec: HostSpec) {
        let shared = self.shared.read();
        let mut shared = shared.borrow_mut();
        if shared.hosts.by_key(&spec.target.key()).is_some() {
            tracing::warn!(host = %spec.name, "this machine is already attached; skipped");
            return;
        }
        let name = spec.name.clone();
        let endpoint = spec.target.endpoint();
        let systems = shared.systems.clone();
        let runtime = shared.runtime.clone();
        let mut link_of = None;
        let ledger = self.attention.peek().stream();
        let host = shared.hosts.attach(
            spec.name,
            spec.target,
            |host, link| {
                link_of = Some(link.clone());
                std::iter::once(ledger)
                    .chain(
                        systems
                            .iter()
                            .flat_map(|system| system.streams(host, &name, endpoint, &link)),
                    )
                    .collect()
            },
            &runtime,
        );
        if let Some(link) = link_of {
            shared.links.insert(host, link);
        }
        let views = views(&shared.hosts);
        drop(shared);
        let mut hosts = self.hosts;
        hosts.set(views);
        self.save_hosts();
    }

    /// Lets `host` go: every system forgets what it held of it, and the
    /// next start does not attach it. Drafts and unsent messages stay.
    pub fn detach(&self, host: HostId) {
        for system in self.systems() {
            system.detached(host);
        }
        let views = {
            let shared = self.shared.read();
            let mut shared = shared.borrow_mut();
            shared.hosts.detach(host);
            shared.links.remove(&host);
            views(&shared.hosts)
        };
        let mut hosts = self.hosts;
        hosts.set(views);
        self.save_hosts();
    }

    /// Dials an away host now instead of at its next try.
    pub(crate) fn dial_again(&self, host: HostId) {
        if let Some(connection) = self.shared.read().borrow().hosts.connection(host) {
            connection.retry_now();
        }
    }

    /// Whether a prompt has the keys. Reading it subscribes, so a screen
    /// can hide its own point while one is open; typing in the prompt
    /// does not draw it again.
    pub fn is_asking(&self) -> bool {
        (self.prompting)()
    }

    pub(crate) fn shell(&self) -> Option<crate::hosts::Shell> {
        self.shared.read().borrow().shell.clone()
    }

    /// Writes the attached set down, so the next start attaches the same
    /// hosts in the same order.
    fn save_hosts(&self) {
        rho_agent_hosts::saved::save(&self.db(), &self.specs());
    }

    /// The hosts whose words the screen in view shows, by the system that
    /// holds it ([`System::reads`]).
    pub(crate) fn hosts_read_here(&self) -> Vec<HostId> {
        let Some(here) = self.in_view() else {
            return Vec::new();
        };
        self.system_of(&here)
            .map(|system| system.reads(&here))
            .unwrap_or_default()
    }

    /// The attached hosts, as they would be attached again.
    pub fn specs(&self) -> Vec<HostSpec> {
        self.shared
            .read()
            .borrow()
            .hosts
            .iter()
            .map(|host| HostSpec {
                name: host.name.clone(),
                target: host.target.clone(),
            })
            .collect()
    }

    fn host_name(&self, host: HostId) -> String {
        self.shared.read().borrow().hosts.host_label(host)
    }

    fn host_event(&self, HostEvent { host, event }: HostEvent) {
        let status = match event {
            ConnEvent::Ready | ConnEvent::Recovered => HostStatus::Online,
            ConnEvent::Many(events) => {
                for event in events {
                    self.host_event(HostEvent { host, event });
                }
                return;
            }
            ConnEvent::ServerError(message) => {
                self.echo(format!("{}: {message}", self.host_name(host)));
                return;
            }
            ConnEvent::Recovering => HostStatus::Recovering,
            ConnEvent::Disconnected(reason) => HostStatus::Disconnected(reason),
            ConnEvent::Refused(reason) => HostStatus::Refused(reason),
            ConnEvent::Unenrolled { command } => HostStatus::Unenrolled(command),
        };
        let online = status == HostStatus::Online;
        let echo = match &status {
            // Away is an everyday state, said calmly in the status bar
            // (`gpu-box away`), not echoed: the user did nothing to hear
            // of. What they do on the host says why it did not go through.
            HostStatus::Disconnected(_) => None,
            HostStatus::Refused(_) | HostStatus::Unenrolled(_) => Some(format!(
                "{}: {}",
                self.host_name(host),
                rho_agent_hosts::hosts::status_words(&status)
            )),
            HostStatus::Connecting | HostStatus::Online | HostStatus::Recovering => None,
        };
        let views = {
            let shared = self.shared.read();
            let mut shared = shared.borrow_mut();
            // A host dialled again and again says the same each time: that
            // is no change, said or shown, and wakes nothing that reads the
            // hosts, such as the desk's rank.
            if !shared.hosts.set_status(host, status) {
                return;
            }
            views(&shared.hosts)
        };
        if let Some(echo) = echo {
            self.echo(echo);
        }
        let mut hosts = self.hosts;
        hosts.set(views);
        // The host lists this device by what it calls itself
        // (`hosts.Device`); said again on each connection, as it may have
        // been renamed.
        if online && let Some(link) = self.link(host) {
            let name = rho_agent_hosts::protocol::NameDevice {
                name: crate::devices::this_device(),
            };
            drop(self.runtime().spawn(link.call(name)));
        }
    }

    /// The one system that owns `address`. Two owners is a bug in one of
    /// them, said in debug builds.
    pub(crate) fn system_of(&self, address: &Address) -> Option<Rc<dyn System>> {
        let mut owners = self
            .systems()
            .into_iter()
            .filter(|system| system.kinds().contains(&address.kind()) && system.owns(address));
        let owner = owners.next();
        debug_assert!(owners.next().is_none(), "two systems own {address}");
        owner
    }

    /// Publishes a model the system owns at the window's root, for other
    /// systems to read with [`Self::published`]: one instance, made by its
    /// owner. Publish from [`Make`]; read it lazily (in a component, memo
    /// or command), never in `Make`, so the order of systems in the
    /// binary does not matter. Publish a `Copy` handle such as a
    /// `Signal`, so readers follow its changes.
    pub fn publish<T: Clone + 'static>(&self, model: T) {
        dioxus_vdom::provide_root_context(model);
    }

    /// The model of type `T` a system published, if one did.
    pub fn published<T: Clone + 'static>(&self) -> Option<T> {
        dioxus_vdom::consume_context_from_scope(ScopeId::ROOT)
    }

    pub(crate) fn screen_of(&self, address: &Address) -> Option<Component<crate::ScreenProps>> {
        self.system_of(address)?.screen(address)
    }

    /// The screen in view: none while a command runs at another place,
    /// which it reaches as rho-gui did, with no point, the place its own
    /// card.
    fn current(&self) -> Option<Here> {
        if self.acting.peek().is_some() {
            return None;
        }
        let here = self.in_view()?;
        self.heres.read().get(&here).copied()
    }

    fn behaviour(&self) -> Behaviour {
        self.current()
            .map(|here| here.behaviour.read().clone())
            .unwrap_or_default()
    }

    /// The font family the place in view is set in, when it is not the
    /// window's ([`System::face`]).
    pub(crate) fn face(&self) -> Option<&'static str> {
        let here = self.in_view()?;
        self.system_of(&here)?.face(&here)
    }

    /// The kept places and their holds, which the window mounts a screen
    /// for each of.
    pub(crate) fn kept(&self) -> Vec<(Address, Here)> {
        let heres = self.heres.read();
        self.kept_addresses()
            .into_iter()
            .filter_map(|address| Some((address.clone(), *heres.get(&address)?)))
            .collect()
    }

    /// The recent places a screen is kept for, and the place ahead.
    fn kept_addresses(&self) -> Vec<Address> {
        // A pane in view on a kept place stays mounted with it, and so
        // does each pane shown on its strip that is still attached.
        let mut kept: Vec<Address> = self
            .recent
            .read()
            .iter()
            .take(KEPT)
            .flat_map(|place| {
                let attached = match place.shown.is_empty() {
                    true => Vec::new(),
                    false => self.attached(&place.address),
                };
                let shown = place
                    .shown
                    .iter()
                    .filter(move |shown| {
                        Some(*shown) != place.pane.as_ref() && attached.contains(shown)
                    })
                    .cloned();
                std::iter::once(place.address.clone())
                    .chain(place.pane.clone())
                    .chain(shown)
                    .collect::<Vec<_>>()
            })
            .collect();
        if let Some(ahead) = self.ahead.read().clone()
            && !kept.contains(&ahead)
        {
            kept.push(ahead);
        }
        kept
    }

    /// Keeps `place`'s screen made and laid out behind the one in view,
    /// for the key about to bring it, such as the card the desk deals
    /// next; it is not a recent place until it is brought. One place is
    /// ahead at a time, made once neither a call nor a key has come for
    /// `AHEAD_AFTER`, and `None` lets it go at once.
    pub fn ready(&self, place: Option<Address>) {
        let id = self.readies.peek().wrapping_add(1);
        let mut readies = self.readies;
        readies.set(id);
        let Some(place) = place else {
            self.set_ahead(None);
            return;
        };
        if self.ahead.peek().as_ref() == Some(&place) {
            return;
        }
        let frame = *self;
        // Made on the runtime: a tokio timer needs one to exist.
        let sleep = move |wait| {
            frame
                .runtime()
                .spawn(async move { tokio::time::sleep(wait).await })
        };
        let mut rest = sleep(AHEAD_AFTER);
        // The window's own: the rest outlives whichever screen asked.
        dioxus_vdom::spawn_forever(async move {
            loop {
                let _ = rest.await;
                if *frame.readies.peek() != id {
                    return;
                }
                let rested = frame.keyed.peek().map_or(AHEAD_AFTER, |at| at.elapsed());
                if rested >= AHEAD_AFTER {
                    break;
                }
                rest = sleep(AHEAD_AFTER - rested);
            }
            frame.set_ahead(Some(place));
        });
    }

    fn set_ahead(&self, place: Option<Address>) {
        if *self.ahead.peek() == place {
            return;
        }
        let mut ahead = self.ahead;
        ahead.set(place);
        self.keep_heres();
    }

    /// The window's root is in the document: it takes the keys, as it
    /// does whenever nothing that types holds them. Until it is focused
    /// they go to the document element, past the frame.
    pub(crate) fn rooted(&self, root: Rc<MountedData>) {
        self.shared.read().borrow_mut().root = Some(root);
        self.refocus();
    }

    /// The theme the window is drawn in.
    pub fn theme(&self) -> Theme {
        self.shared.read().borrow().theme
    }

    /// The rules the document is drawn with: the font, then every
    /// system's.
    pub(crate) fn css(&self) -> String {
        let shared = self.shared.read();
        let shared = shared.borrow();
        let font = &shared.font;
        let mut css = format!(
            ".frame {{ font-family: \"{}\", \"Rho Font\", sans-serif; font-weight: {}; }}\n",
            font.family.replace('"', ""),
            font.weight
        );
        for system in &shared.systems {
            css.push_str(system.css());
            css.push('\n');
        }
        css
    }

    pub(crate) fn asking(&self) -> Option<Asking> {
        self.asking.read().clone()
    }

    /// What the echo line says now, if anything.
    pub fn echo_line(&self) -> Option<String> {
        self.echo.read().clone()
    }

    /// Puts the keys back on the window, off any element that types.
    pub(crate) fn refocus(&self) {
        let root = self.shared.read().borrow().root.clone();
        if let Some(root) = root {
            spawn(async move {
                let _ = root.set_focus(true).await;
            });
        }
    }

    /// Every command: the window's, each system's, and the screen's.
    pub fn commands(&self) -> Vec<Command> {
        let mut commands = own_commands(*self);
        commands.extend(crate::hosts::commands(*self));
        commands.extend(crate::devices::commands());
        commands.extend(crate::gccp::commands());
        commands.extend(crate::pairing::commands(*self));
        for system in self.systems() {
            commands.extend(system.commands(*self));
        }
        if let Some(screen) = self.behaviour().commands {
            commands.extend(screen());
        }
        commands
    }

    /// Runs the command spelled `name` with `argument` typed after it, as
    /// `:` would: how a screen runs another system's command, such as chat
    /// opening a link with `open page`.
    pub fn run_named(&self, name: &str, argument: Option<String>) {
        match self
            .commands()
            .into_iter()
            .find(|command| command.spelling.name == name)
        {
            Some(command) => self.run(&command, Via::Keys, argument),
            None => self.echo(format!("nothing here runs `{name}`")),
        }
    }

    /// A key reached the window's root.
    pub(crate) fn keydown(&self, event: &Event<KeyboardData>) {
        // What a slow key is measured from
        // (`RUST_LOG=rho_gui_frame::keys=trace`).
        tracing::trace!(target: "rho_gui_frame::keys", key = ?event.key(), "key");
        self.look_at_clocks();
        self.shared
            .read()
            .borrow()
            .place
            .write(place::Write::Input(Timestamp::now()));
        let mut macros = self.macros;
        if macros.peek().recording().is_some() {
            macros.write().typed(&event.data());
        }
        if self.take(&event.data()) {
            event.prevent_default();
            event.stop_propagation();
        }
    }

    /// A key, held or acted on; whether it was taken, so that no default
    /// action (such as typing it) follows.
    pub(crate) fn take(&self, key: &Rc<KeyboardData>) -> bool {
        let mut keyed = self.keyed;
        keyed.set(Some(tokio::time::Instant::now()));
        self.holds(key) || self.key(key)
    }

    /// Holds `key` while the screen in view still acts on the keys before
    /// it ([`Behaviour::busy`](crate::Behaviour::busy)) in `NOR`, where
    /// what a key does depends on where they left the screen, or while
    /// keys before it are held; [`Frame::hand_on`] gives them on in order.
    /// Whether it held it.
    fn holds(&self, key: &Rc<KeyboardData>) -> bool {
        let waiting = !self.shared.read().borrow().held.is_empty();
        if !waiting && !self.busy() {
            return false;
        }
        self.shared.read().borrow_mut().held.push_back(key.clone());
        true
    }

    /// Whether the keys wait for the screen in view: it is in `NOR`, with
    /// no prompt open, and still acting on keys it took.
    fn busy(&self) -> bool {
        self.mode() == Mode::Normal
            && self.asking.peek().is_none()
            && self.behaviour().busy.is_some_and(|busy| busy())
    }

    /// The keys held while the screen acted, in order, until it is busy
    /// again. Its screen calls it as it stops being busy.
    pub(crate) fn hand_on(&self) {
        loop {
            if self.busy() {
                return;
            }
            let key = self.shared.read().borrow_mut().held.pop_front();
            let Some(key) = key else {
                return;
            };
            self.key(&key);
        }
    }

    /// Acts on `key`; whether it was taken.
    fn key(&self, key: &Rc<KeyboardData>) -> bool {
        if self.asking.peek().is_some() {
            self.prompt_key(key);
            return true;
        }
        if self.macros.peek().waiting() {
            self.name_macro(&key.key());
            return true;
        }
        let mode = self.mode();
        let mut armed = self.armed;
        let live = mode == Mode::Insert && self.behaviour().live;
        let next_key = self.shared.read().borrow().next_key.clone();
        let screens = match (next_key.get(), mode) {
            (Next::Literal | Next::Register, Mode::Insert) | (Next::Awaited, Mode::Normal) => true,
            (Next::Any, _) => false,
            // Out of the mode it was asked in some other way than by a
            // key: no longer.
            _ => {
                next_key.take();
                false
            }
        };
        let route = match screens {
            true => Route::Screen,
            false => keys::route(
                keys::Where {
                    mode,
                    live,
                    armed: armed(),
                    strip: self.on_strip(),
                },
                &key.key(),
                key.modifiers(),
            ),
        };
        if route != Route::Arm && route != Route::Pending && armed() {
            armed.set(false);
        }
        match route {
            Route::Screen => {
                let keys = self.behaviour().keys;
                let Some(keys) = keys else {
                    // The screen just opened and has not said how it takes
                    // keys: it gets this one when it does.
                    return match self.current() {
                        Some(here) => {
                            here.hold(key.clone());
                            true
                        }
                        None => false,
                    };
                };
                if keys(key, mode) == crate::Keyed::Handled {
                    return true;
                }
                // `Q` and `@` are the window's only where the screen has
                // no use for them, so `f@` still finds an `@`.
                return mode == Mode::Normal && self.macro_key(key);
            }
            Route::Arm => armed.set(true),
            Route::Pending | Route::Disarm => {}
            Route::Chord(key) => {
                let command = self
                    .commands()
                    .into_iter()
                    .find(|command| command.chord() == Some(key.as_str()));
                match command {
                    Some(command) => self.run(&command, Via::Keys, None),
                    None => self.echo(format!("space {key} does nothing here")),
                }
            }
            Route::Places => self.places(),
            Route::Commands => self.commands_prompt(""),
            Route::Close => self.close(),
            Route::Deal => self.run_named(DEAL_NEXT.name, None),
            Route::NewThread => self.run_named(NEW_THREAD.name, None),
            Route::SlideLeft => self.slide(true),
            Route::SlideRight => self.slide(false),
            Route::CloseAndDeal => self.run_named(CLOSE_AND_DEAL.name, None),
            Route::Desk => {
                let on_desk = self.here().is_some_and(|here| here.kind() == DESK);
                let before = self.recent.read().get(1).map(|place| place.address.clone());
                match (on_desk, before) {
                    (true, Some(before)) => self.open(before),
                    (true, None) => {}
                    (false, _) => self.open(Address::new(DESK, "")),
                }
            }
            Route::Normal => {
                // A screen may give `escape` a meaning of its own in `NOR`
                // (a desktop's drawing goes back to live); only when it
                // passes does the frame go to `NOR`. In `INS` escape is the
                // frame's alone: a terminal would hand it to its shell.
                let keyed = match mode {
                    Mode::Normal => self
                        .behaviour()
                        .keys
                        .map_or(crate::Keyed::Passed, |keys| keys(key, mode)),
                    Mode::Insert | Mode::Mock => crate::Keyed::Passed,
                };
                if keyed == crate::Keyed::Handled {
                    return true;
                }
                self.normal();
            }
        }
        true
    }

    /// `Q` (record, or stop recording) or `@` (replay), the screen in
    /// view having passed it; whether it was one.
    fn macro_key(&self, key: &KeyboardData) -> bool {
        let modifiers = key.modifiers() - Modifiers::SHIFT;
        let Key::Character(c) = key.key() else {
            return false;
        };
        if !modifiers.is_empty() {
            return false;
        }
        let mut macros = self.macros;
        match c.as_str() {
            "Q" => {
                let stopped = macros.write().toggle();
                if let Some(register) = stopped {
                    self.echo(format!("recorded @{register}"));
                }
            }
            "@" => macros.write().replay(),
            _ => return false,
        }
        true
    }

    /// The key after `Q` or `@`, naming the register.
    fn name_macro(&self, key: &Key) {
        let mut macros = self.macros;
        let named = macros.write().named(key);
        match named {
            Named::Recording => {}
            Named::Replay(keys) => {
                let (root, runtime) = {
                    let shared = self.shared.read();
                    let shared = shared.borrow();
                    (shared.root.clone(), shared.runtime.clone())
                };
                let Some(root) = root else {
                    return;
                };
                macros::replay(&root, &runtime, keys, move |replaying| {
                    macros.write().set_replaying(replaying);
                });
            }
            Named::Empty(register) => self.echo(format!("nothing recorded in @{register}")),
            Named::Nested => self.echo("a macro does not replay a macro"),
            Named::Still | Named::Nothing => {}
        }
    }

    /// The screen in view goes to `NOR`, as `escape` in `INS` takes it
    /// there; an editor's `ctrl-c` does too.
    pub fn normal(&self) {
        if let Some(here) = self.current() {
            let mut mode = here.mode;
            mode.set(Mode::Normal);
        }
    }

    /// Runs `command`, and keeps it among the commands run last, which an
    /// empty `:` lists first.
    fn run(&self, command: &Command, via: Via, argument: Option<String>) {
        let name = command.spelling.name.to_owned();
        {
            let shared = self.shared.read();
            let mut shared = shared.borrow_mut();
            shared.ran.retain(|ran| *ran != name);
            shared.ran.insert(0, name);
            shared.ran.truncate(place::RAN_KEPT);
            let ran = shared.ran.clone();
            shared.place.write(place::Write::Commands(ran));
        }
        (command.run)(*self, via, argument);
    }

    /// Runs `command` as if from `place`: the command of the same name
    /// that acts on what is here there, so `stop agent clock` stops the
    /// agent of the `clock` thread wherever the user is, and the user
    /// stays where they are.
    fn run_at(&self, command: &Command, place: ranking::Resolved) {
        let mut acting = self.acting;
        acting.set(Some(place.address));
        let there = self
            .commands()
            .into_iter()
            .find(|there| there.spelling.name == command.spelling.name && there.takes_place());
        if let Some(there) = &there {
            self.run(there, Via::Commands, None);
        }
        acting.set(None);
        if there.is_none() {
            self.echo(format!(
                "{}: nothing to act on at {}",
                command.spelling.name, place.name
            ));
        }
    }

    /// `:`: every command by name, starting from `line`.
    pub fn commands_prompt(&self, line: &str) {
        let commands = Rc::new(self.commands());
        let listed = commands.clone();
        let ran = self.shared.read().borrow().ran.clone();
        // Words after a command that acts on the place in view find
        // another place, as `Places` would rank it first.
        let finder = crate::places::PlaceFinder::new(*self);
        let rank =
            move |commands: &[Command],
                  line: &str,
                  find_place: &dyn Fn(&str) -> Option<ranking::Resolved>| {
                let ranked: Vec<_> = commands
                    .iter()
                    .map(|command| ranking::Ranked {
                        spelling: command.spelling,
                        here: command.here,
                        recent: ran.iter().position(|name| name == command.spelling.name),
                        takes_place: command.takes_place(),
                    })
                    .collect();
                ranking::rank(&ranked, line, Some(find_place))
            };
        let rank = Rc::new(rank);
        let ranks = rank.clone();
        // The rows for the line last asked: the prompt asks again on every
        // draw of the window and on every key.
        let answered = Rc::new(RefCell::new(None::<(String, Vec<Answer>)>));
        let finding = finder.clone();
        let fresh = move |line: &str| -> Vec<Answer> {
            ranks(&listed, line, &|words| finding.find(words))
                .into_iter()
                .map(|pick| {
                    let command = &listed[pick.index];
                    // The words given after the name, then what it acts on:
                    // the place those words found, when they name one, or
                    // what the value typed comes to.
                    let word = match (&pick.inline, &command.target, &command.preview) {
                        (Some(ranking::Inline::Place { place, .. }), _, _) => place.name.clone(),
                        (Some(ranking::Inline::Nowhere(_)), _, _) => match finding.finding() {
                            true => "finding…".to_owned(),
                            false => "no place matches".to_owned(),
                        },
                        (Some(ranking::Inline::Value(value)), _, Some(preview)) => preview(value),
                        (_, Some(crate::Target::Shown(words) | crate::Target::Here(words)), _) => {
                            words.clone()
                        }
                        (_, Some(crate::Target::Pick(noun)), _) => format!("pick {noun}…"),
                        (_, None, _) => String::new(),
                    };
                    let shape = match pick.inline {
                        Some(inline) => Shape::Given(inline.words().to_owned()),
                        None => Shape::Row,
                    };
                    Answer {
                        text: command.spelling.name.to_owned(),
                        more: command.spelling.argument.is_some() || command.takes_place(),
                        marks: pick.marks,
                        word,
                        keys: command.keys.unwrap_or_default().to_owned(),
                        key: pick.index.to_string(),
                        shape,
                    }
                })
                .collect()
        };
        let looking = finder.clone();
        let frame = *self;
        let answers = move |line: &str| -> Vec<Answer> {
            if let Some((asked, answers)) = &*answered.borrow()
                && asked == line
            {
                return answers.clone();
            }
            let answers = fresh(line);
            *answered.borrow_mut() = Some((line.to_owned(), answers.clone()));
            // The places the line's words find, looked for apart: the rows
            // are asked again once they are found.
            let found = answered.clone();
            looking.look(move || {
                found.borrow_mut().take();
                frame.answers_moved();
            });
            answers
        };
        self.ask(
            Prompt::new(":", answers, move |frame, line, answer| {
                // The places the words find, found now if they were typed
                // faster than they were: `enter` takes the first row the
                // line has once they are.
                let typed_ahead = finder.finding();
                let picks = rank(&commands, &line, &|words| finder.find_now(words));
                let index = match typed_ahead {
                    true => picks.first().map(|pick| pick.index),
                    false => answer.and_then(|answer| answer.key.parse::<usize>().ok()),
                };
                let Some(command) = index.and_then(|index| commands.get(index)) else {
                    frame.echo("no match");
                    return;
                };
                let inline = picks
                    .into_iter()
                    .find(|pick| Some(pick.index) == index)
                    .and_then(|pick| pick.inline);
                match inline {
                    Some(ranking::Inline::Place { place, .. }) => frame.run_at(command, place),
                    Some(ranking::Inline::Nowhere(words)) => frame.echo(format!(
                        "{}: no place matches {words}",
                        command.spelling.name
                    )),
                    inline => frame.run(
                        command,
                        Via::Commands,
                        inline.and_then(ranking::Inline::value),
                    ),
                }
            })
            .chooses_row()
            .line(line),
        );
    }

    /// A key while a prompt is open, which takes them all. Its own keys
    /// answer, cancel, choose and complete; the rest edit the line as
    /// rho-gui's minibuffer, an editor, did.
    fn prompt_key(&self, event: &KeyboardData) {
        let mut asking = self.asking;
        let Some(mut open) = asking.peek().clone() else {
            return;
        };
        let modifiers = event.modifiers();
        let ctrl = modifiers.contains(Modifiers::CONTROL);
        let plain_ctrl = ctrl && !modifiers.intersects(Modifiers::ALT | Modifiers::SHIFT);
        let line = self.line.read().clone();
        let text = line.text();
        if self.shared.read().borrow().next_key.get() == Next::Literal {
            // The key after the line's `ctrl-v`, to be typed as itself.
            line.key(event);
            self.line_moved();
            return;
        }
        let answers = (open.prompt.answers)(&text);
        let count = answers.len();
        match event.key() {
            Key::Named(NamedKey::Escape) => {
                asking.set(None);
                if let Some(cancel) = &open.prompt.cancel {
                    cancel(*self);
                }
                return;
            }
            Key::Character(c) if plain_ctrl && c == "g" => {
                asking.set(None);
                if let Some(cancel) = &open.prompt.cancel {
                    cancel(*self);
                }
                return;
            }
            // With no row yet and rows still coming in, `enter` waits for
            // the first ([`Frame::answers_moved`]) rather than find none.
            Key::Named(NamedKey::Enter)
                if answers.is_empty() && open.prompt.takes == Takes::Row && open.searching() =>
            {
                open.entered = true;
            }
            Key::Named(NamedKey::Enter) => {
                asking.set(None);
                let answer = answers.get(open.chosen).cloned();
                (open.prompt.answer)(*self, text, answer);
                return;
            }
            Key::Named(NamedKey::ArrowDown) => open.chosen = next(open.chosen, count, 1),
            Key::Named(NamedKey::ArrowUp) => open.chosen = next(open.chosen, count, -1),
            Key::Character(c) if plain_ctrl && c == "n" => {
                open.chosen = next(open.chosen, count, 1)
            }
            Key::Character(c) if plain_ctrl && c == "p" => {
                open.chosen = next(open.chosen, count, -1)
            }
            // The window's close, which a prompt keeps from closing
            // anything, as rho-gui's did: not a word deleted either.
            Key::Named(NamedKey::Backspace) if ctrl && modifiers.contains(Modifiers::SHIFT) => {}
            Key::Named(NamedKey::Tab) => {
                if let Some(answer) = answers.get(open.chosen) {
                    line.start(&completed(open.prompt.takes, &text, answer));
                }
            }
            _ => {
                line.key(event);
            }
        }
        if asking
            .peek()
            .as_ref()
            .map(|held| (held.chosen, held.entered))
            != Some((open.chosen, open.entered))
        {
            asking.set(Some(open));
        }
        self.line_moved();
    }
}

impl Asking {
    /// Whether rows for the line may still come in.
    fn searching(&self) -> bool {
        self.prompt
            .searching
            .as_ref()
            .is_some_and(|searching| searching())
    }
}

fn views(hosts: &Hosts) -> Vec<HostView> {
    hosts
        .iter()
        .map(|host| HostView {
            id: host.id,
            key: host.target.key(),
            name: host.name.clone(),
            status: host.status.clone(),
            since: host.since,
        })
        .collect()
}

/// The line `tab` leaves with `answer` chosen: the answer's text, in
/// place of the last word for a prompt that completes words, and a space
/// after it only where more may follow, as rho-gui completed.
fn completed(takes: Takes, line: &str, answer: &Answer) -> String {
    match takes {
        Takes::LastWord => {
            let kept = line.rfind(' ').map_or(0, |at| at + 1);
            format!("{}{} ", &line[..kept], answer.text)
        }
        Takes::Line | Takes::Row if answer.more => format!("{} ", answer.text),
        Takes::Line | Takes::Row => answer.text.clone(),
    }
}

fn next(at: usize, count: usize, by: isize) -> usize {
    if count == 0 {
        return 0;
    }
    (at as isize + by).rem_euclid(count as isize) as usize
}

pub static OPEN_PLACES: Spelling = Spelling {
    name: "open places",
    aliases: &[
        ("places", 9),
        ("go to", 7),
        ("find place", 6),
        ("switch to", 5),
    ],
    argument: None,
};
pub static CLOSE_SCREEN: Spelling = Spelling {
    name: "close screen",
    aliases: &[("close", 9), ("close page", 6)],
    argument: None,
};
pub static OPEN_DESK: Spelling = Spelling {
    name: "open desk",
    aliases: &[("desk", 9), ("home", 6), ("what waits", 5)],
    argument: None,
};
/// Spelled here so `space j` finds it; the system that deals lists it.
pub static DEAL_NEXT: Spelling = Spelling {
    name: "deal next",
    aliases: &[("deal", 9), ("next card", 8), ("next", 6), ("skip", 5)],
    argument: None,
};

/// Spelled here so the usage chart's `enter` on an allowance row finds
/// it; the agents system lists it.
pub static SWITCH_CLAUDE_ACCOUNT: Spelling = Spelling {
    name: "switch claude account",
    aliases: &[
        ("claude account", 9),
        ("change account", 8),
        ("account", 7),
        ("log in", 4),
        ("out of quota", 5),
    ],
    argument: Some("account"),
};

/// Spelled here so `alt-n` finds it; the system that keeps threads
/// lists it.
pub static NEW_THREAD: Spelling = Spelling {
    name: "new thread",
    aliases: &[
        ("thread", 8),
        ("start agent", 6),
        ("compose", 5),
        ("ask", 4),
    ],
    argument: None,
};

/// Spelled here so `space shift-j` finds it; the system that deals lists
/// it.
pub static CLOSE_AND_DEAL: Spelling = Spelling {
    name: "close and deal",
    aliases: &[("close deal", 8), ("close next", 6)],
    argument: None,
};

pub static TOGGLE_NOTCH_MASK: Spelling = Spelling {
    name: "toggle notch mask",
    aliases: &[
        ("notch mask", 9),
        ("notch", 8),
        ("hide notch", 6),
        ("show notch", 6),
    ],
    argument: None,
};

pub static SHOW_MESSAGES: Spelling = Spelling {
    name: "show messages",
    aliases: &[
        ("messages", 9),
        ("echo history", 7),
        ("recent messages", 7),
        ("what did it say", 4),
    ],
    argument: None,
};

pub static QUIT: Spelling = Spelling {
    name: "quit",
    aliases: &[("exit", 9), ("close rho", 7), ("close window", 5)],
    argument: None,
};

/// Every command the frame spells, for a test that ranks all systems' together.
pub static SPELLINGS: &[&Spelling] = &[
    &OPEN_PLACES,
    &CLOSE_SCREEN,
    &OPEN_DESK,
    &DEAL_NEXT,
    &NEW_THREAD,
    &CLOSE_AND_DEAL,
    &TOGGLE_NOTCH_MASK,
    &SHOW_MESSAGES,
    &QUIT,
    &crate::hosts::ATTACH_HOST,
    &crate::hosts::DETACH_HOST,
    &crate::hosts::LIST_HOSTS,
    &crate::devices::LIST_DEVICES,
    &crate::devices::REVOKE_DEVICE,
    &crate::gccp::LIST_GCCP,
    &crate::gccp::APPROVE_GCCP,
    &crate::gccp::REMOVE_GCCP,
    &crate::pairing::PAIR_DEVICE,
    &crate::pairing::SHOW_SECRET_PHRASE,
];

fn own_commands(frame: Frame) -> Vec<Command> {
    let said = frame.shared.read().borrow().said.len();
    vec![
        Command::new(&OPEN_PLACES, |frame, _, _| frame.places()).keys("space f"),
        Command::new(&CLOSE_SCREEN, |frame, _, _| frame.close()).keys("q"),
        Command::new(&OPEN_DESK, |frame, _, _| frame.open(Address::new(DESK, ""))).keys("tab"),
        Command::new(&TOGGLE_NOTCH_MASK, |frame, _, _| frame.toggle_notch_mask()).target(
            Target::Shown(
                if *frame.notch_mask.peek() {
                    "on"
                } else {
                    "off"
                }
                .to_owned(),
            ),
        ),
        Command::new(&SHOW_MESSAGES, |frame, _, _| frame.show_messages()).target(Target::Shown(
            match said {
                1 => "1 message".to_owned(),
                count => format!("{count} messages"),
            },
        )),
        Command::new(&QUIT, |frame, _, _| frame.quit()),
    ]
}

impl Frame {
    /// `toggle notch mask`: the black over the notch, or the screen under
    /// it.
    fn toggle_notch_mask(&self) {
        let mut mask = self.notch_mask;
        let on = !*mask.peek();
        mask.set(on);
        let db = self.db();
        self.runtime().spawn(async move {
            let mut write = db.write().await;
            write.open_table(NOTCH_MASK).insert((), on);
            write.commit();
        });
        self.echo(format!("notch mask {}", if on { "on" } else { "off" }));
    }

    /// Whether the mask over the notch is drawn.
    pub(crate) fn notch_masked(&self) -> bool {
        (self.notch_mask)()
    }

    /// `show messages`: what the echo line said lately, newest first, each
    /// with its time; typing narrows them.
    fn show_messages(&self) {
        let said: Vec<Answer> = {
            let shared = self.shared.read();
            let zone = jiff::tz::TimeZone::system();
            shared
                .borrow()
                .said
                .iter()
                .rev()
                .map(|said| Answer {
                    text: said.text.clone(),
                    word: said
                        .at
                        .to_zoned(zone.clone())
                        .strftime("%H:%M:%S")
                        .to_string(),
                    ..Default::default()
                })
                .collect()
        };
        if said.is_empty() {
            return self.echo("show messages: nothing said yet");
        }
        self.ask(Prompt::new(
            "messages:",
            move |line| {
                let typed = line.trim().to_lowercase();
                said.iter()
                    .filter(|said| said.text.to_lowercase().contains(&typed))
                    .cloned()
                    .collect()
            },
            |_, _, _| {},
        ));
    }

    /// `quit`: closes the window, as its close button would.
    fn quit(&self) {
        match self.shell() {
            Some(shell) => shell.request_window_close(),
            None => self.echo("quit: this window cannot close itself"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_choice_wraps_at_both_ends() {
        assert_eq!(next(0, 3, -1), 2);
        assert_eq!(next(2, 3, 1), 0);
        assert_eq!(next(0, 0, 1), 0);
    }

    /// `tab` leaves room after a command that takes more words, and none
    /// after one that does not or after any other answer; a prompt of
    /// words keeps the ones before the last.
    #[test]
    fn tab_leaves_room_only_where_more_may_follow() {
        let answer = |text: &str, more: bool| Answer {
            text: text.to_owned(),
            more,
            ..Default::default()
        };
        assert_eq!(
            completed(Takes::Row, "sto", &answer("stop agent", true)),
            "stop agent "
        );
        assert_eq!(completed(Takes::Row, "qu", &answer("quit", false)), "quit");
        assert_eq!(
            completed(Takes::Line, "fl", &answer("Flaky clock", false)),
            "Flaky clock"
        );
        assert_eq!(
            completed(Takes::LastWord, "abandon ab", &answer("ability", false)),
            "abandon ability "
        );
    }
}
