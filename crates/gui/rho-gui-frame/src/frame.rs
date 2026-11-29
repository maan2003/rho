//! The frame: the recent places, the screens kept for them, the prompt,
//! the echo and status, the keys, and the attached hosts.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use dioxus_native::prelude::dioxus_html::input_data::keyboard_types::NamedKey;
use dioxus_native::prelude::*;
use futures::StreamExt as _;
use jiff::{SignedDuration, Timestamp};
use rho_agent_hosts::connection::ConnEvent;
use rho_agent_hosts::hosts::{HostStatus, Hosts};
use rho_agent_hosts::{HostEvent, HostId, HostSpec, Link};
use rho_ledger::attention::{Attention, Takeback, Write};

use crate::command::{Command, Spelling, Via};
use crate::keys::{self, Route};
use crate::prompt::{Answer, Prompt};
use crate::screen::{Behaviour, CardHere, Here};
use crate::system::{Found, Make, System};
use crate::{Address, Mode, Theme, place, ranking};

/// The address kind of the desk, which `tab` goes to.
pub const DESK: &str = "desk";

/// How many recent places stay mounted, keeping their state; older ones
/// are still listed by `Places` and open afresh.
const KEPT: usize = 24;

/// How long an echo stays before the status comes back.
const ECHO: Duration = Duration::from_secs(4);

/// What the window starts with.
pub struct Start {
    pub db: rho_db::RhoDb,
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
    pub name: String,
    pub status: HostStatus,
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
}

/// The prompt while it is open.
#[derive(Clone)]
pub(crate) struct Asking {
    pub(crate) prompt: Prompt,
    pub(crate) line: String,
    pub(crate) chosen: usize,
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
    hosts: Signal<Vec<HostView>>,
    armed: Signal<bool>,
    /// Each kept place's screen, made when the place is opened.
    heres: Signal<HashMap<Address, Here>>,
    /// The user's own facts and marks, synced sealed between devices.
    attention: Signal<Attention>,
    shared: CopyValue<RefCell<Shared>>,
}

/// A recent place, and the card in view when it was opened, if one was:
/// a screen that looks into a card's work, such as its transcript, is
/// about that card (`CardHere::Inspected`) while it stays open.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Place {
    pub(crate) address: Address,
    from: Option<Address>,
}

/// Makes the frame at the window's root component, from what `start`
/// gives, and provides it to every component under it.
pub fn use_frame_root(start: impl FnOnce() -> Start) -> Frame {
    use_hook(move || {
        let start = start();
        let (sink, mut events) = futures::channel::mpsc::unbounded::<HostEvent>();
        let (attention, mut ledger_events) = Attention::open(start.db.clone());
        let place = place::Writer::spawn(start.db.clone());
        let ran = place::ran(&start.db);
        let frame = Frame {
            recent: Signal::new(Vec::new()),
            echo: Signal::new(None),
            echoes: Signal::new(0),
            asking: Signal::new(None),
            hosts: Signal::new(Vec::new()),
            armed: Signal::new(false),
            heres: Signal::new(HashMap::new()),
            attention: Signal::new(attention),
            shared: CopyValue::new(RefCell::new(Shared {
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
            })),
        };
        provide_context(frame);
        let systems: Vec<_> = start.systems.iter().map(|make| make(frame)).collect();
        frame.shared.read().borrow_mut().systems = systems;
        let places = place::load(&frame.db(), start.first, Timestamp::now(), |address| {
            frame.system_of(address).is_some()
        });
        let mut recent = frame.recent;
        recent.set(
            places
                .into_iter()
                .map(|address| Place {
                    address,
                    from: None,
                })
                .collect(),
        );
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
        spawn(async move {
            let mut attention = frame.attention;
            while let Some(event) = ledger_events.next().await {
                let (_, lines) = attention.write().ledger_event(event);
                for line in lines {
                    frame.echo(line);
                }
            }
        });
        frame
    })
}

/// The frame, from any component under the root.
pub fn use_frame() -> Frame {
    use_hook(consume_context::<Frame>)
}

impl Frame {
    /// The place in view.
    pub fn here(&self) -> Option<Address> {
        self.recent
            .read()
            .first()
            .map(|place| place.address.clone())
    }

    /// The places most recent first, the one in view first.
    pub fn recent(&self) -> Vec<Address> {
        self.recent
            .read()
            .iter()
            .map(|place| place.address.clone())
            .collect()
    }

    /// The card the screen in view looks into: the card that was in view
    /// when it opened, while the screen says it looks into one
    /// ([`CardHere::Inspected`]).
    pub fn inspected(&self) -> Option<Address> {
        if self.card_here() != CardHere::Inspected {
            return None;
        }
        self.recent.read().first()?.from.clone()
    }

    /// Brings `address` into view: the screen kept for it as it was left,
    /// or a new one. A place about a line another screen shows, such as
    /// a private reply about a message, is read there: that screen opens
    /// with [`Here::at`] on the line.
    pub fn open(&self, address: Address) {
        if self
            .system_of(&address)
            .is_some_and(|system| system.visit(&address))
        {
            return;
        }
        let about = self.attention.peek().marks.get(&address).about.clone();
        if let Some(about) = about
            && let Some(screen) = self.shown_in(&about)
        {
            self.bring(screen.clone());
            if let Some(here) = self.here_of(&screen) {
                let mut at = here.at;
                at.set(Some(about));
            }
            return;
        }
        self.bring(address);
    }

    fn bring(&self, address: Address) {
        let from = match self.card_here() {
            CardHere::Itself | CardHere::Reminder => self.here(),
            // A screen opened from one that looks into a card looks into
            // the same card.
            CardHere::Inspected => self.inspected(),
            CardHere::None => None,
        };
        let mut recent = self.recent;
        recent.with_mut(|recent| {
            // Brought back from somewhere that names no card, a place keeps
            // the card it was opened from.
            let kept = recent
                .iter()
                .find(|held| held.address == address)
                .and_then(|held| held.from.clone());
            recent.retain(|held| held.address != address);
            recent.insert(
                0,
                Place {
                    address,
                    from: from.or(kept),
                },
            );
        });
        self.keep_heres();
        self.keep_place();
    }

    /// The user is back after `away` without input anywhere on the device:
    /// after a cold return the desk is on screen (`desk.a cold return
    /// opens the desk`), as after a cold start.
    pub fn returned(&self, away: std::time::Duration) {
        let away = SignedDuration::try_from(away).unwrap_or(SignedDuration::MAX);
        if place::is_cold(away) && self.here().is_none_or(|here| here.kind() != DESK) {
            self.open(Address::new(DESK, ""));
        }
    }

    /// Closes the screen in view, back to the place before it, or the desk.
    pub fn close(&self) {
        let mut recent = self.recent;
        recent.with_mut(|recent| {
            if !recent.is_empty() {
                recent.remove(0);
            }
            if recent.is_empty() {
                recent.push(Place {
                    address: Address::new(DESK, ""),
                    from: None,
                });
            }
        });
        self.keep_heres();
        self.keep_place();
    }

    /// Closes `address` wherever it is among the places, in view or not
    /// (a page whose tab went away); with nothing left, the desk.
    pub fn close_place(&self, address: &Address) {
        let mut recent = self.recent;
        recent.with_mut(|recent| {
            recent.retain(|held| held.address != *address);
            if recent.is_empty() {
                recent.push(Place {
                    address: Address::new(DESK, ""),
                    from: None,
                });
            }
        });
        self.keep_heres();
        self.keep_place();
    }

    /// Writes the places down, for the next start.
    fn keep_place(&self) {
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

    /// Makes the screen of every kept place that has none, and gives back
    /// those of places no longer kept: their screens start afresh.
    fn keep_heres(&self) {
        let kept = self.kept();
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
        for address in gone {
            if let Some(here) = heres.remove(&address) {
                here.drop_all();
            }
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

    /// Says something on the echo line for a few seconds.
    pub fn echo(&self, words: impl Into<String>) {
        let (mut echo, mut echoes) = (self.echo, self.echoes);
        echo.set(Some(words.into()));
        let id = echoes() + 1;
        echoes.set(id);
        // Made on the runtime: a tokio timer needs one to exist.
        let sleep = self
            .runtime()
            .spawn(async { tokio::time::sleep(ECHO).await });
        spawn(async move {
            let _ = sleep.await;
            if echoes() == id {
                echo.set(None);
            }
        });
    }

    /// Opens a prompt; it takes every key until it closes.
    pub fn ask(&self, prompt: Prompt) {
        let line = prompt.line.clone();
        let mut asking = self.asking;
        asking.set(Some(Asking {
            prompt,
            line,
            chosen: 0,
        }));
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

    /// Every system, for one that asks the others, such as the dealer.
    pub fn systems(&self) -> Vec<Rc<dyn System>> {
        self.shared.read().borrow().systems.clone()
    }

    /// The mode the keys are in on the screen in view.
    pub fn mode(&self) -> Mode {
        self.current().map_or(Mode::Normal, |here| (here.mode)())
    }

    /// The card a verdict lands on, from the screen in view.
    pub fn card_here(&self) -> CardHere {
        self.behaviour().card.map_or(CardHere::None, |card| card())
    }

    /// What the point is on in the screen in view.
    pub fn point(&self) -> Option<Address> {
        self.behaviour().point.and_then(|point| point())
    }

    /// The words of the draft in view.
    pub fn draft(&self) -> Option<String> {
        self.behaviour().draft.and_then(|draft| draft())
    }

    /// What the other systems show at the top of `address`'s screen.
    pub fn insets(&self, address: &Address) -> Vec<Component<crate::ScreenProps>> {
        self.systems()
            .iter()
            .filter_map(|system| system.inset(address))
            .collect()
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

    /// The screen that shows `address` as one of its lines, if one does
    /// ([`crate::System::shown_in`]): the thread a message is read in.
    pub fn shown_in(&self, address: &Address) -> Option<Address> {
        self.systems()
            .iter()
            .find_map(|system| system.shown_in(address))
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
                            .flat_map(|system| system.streams(host, &name, &link)),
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

    /// Whether a prompt has the keys.
    pub(crate) fn is_asking(&self) -> bool {
        self.asking.peek().is_some()
    }

    pub(crate) fn shell(&self) -> Option<crate::hosts::Shell> {
        self.shared.read().borrow().shell.clone()
    }

    /// Writes the attached set down, so the next start attaches the same
    /// hosts in the same order.
    fn save_hosts(&self) {
        rho_agent_hosts::saved::save(&self.db(), &self.specs());
    }

    /// The host the screen in view lives on, by the system that holds it.
    pub(crate) fn host_here(&self) -> Option<HostId> {
        let here = self.here()?;
        self.system_of(&here)?.host(&here)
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
            ConnEvent::Recovering(elapsed) => HostStatus::Recovering(elapsed),
            ConnEvent::Disconnected(reason) => {
                // Away is an everyday state: said once, calmly.
                self.echo(format!("{} away · {reason}", self.host_name(host)));
                HostStatus::Disconnected(reason)
            }
            ConnEvent::Unenrolled { command } => {
                let status = HostStatus::Unenrolled(command);
                self.echo(format!(
                    "{}: {}",
                    self.host_name(host),
                    rho_agent_hosts::hosts::status_words(&status)
                ));
                status
            }
        };
        let views = {
            let shared = self.shared.read();
            let mut shared = shared.borrow_mut();
            shared.hosts.set_status(host, status);
            views(&shared.hosts)
        };
        let mut hosts = self.hosts;
        hosts.set(views);
    }

    /// The one system that owns `address`. Two owners is a bug in one of
    /// them, said in debug builds.
    fn system_of(&self, address: &Address) -> Option<Rc<dyn System>> {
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

    fn current(&self) -> Option<Here> {
        let here = self.here()?;
        self.heres.read().get(&here).copied()
    }

    fn behaviour(&self) -> Behaviour {
        self.current()
            .map(|here| here.behaviour.read().clone())
            .unwrap_or_default()
    }

    pub(crate) fn kept(&self) -> Vec<Address> {
        self.recent
            .read()
            .iter()
            .take(KEPT)
            .map(|place| place.address.clone())
            .collect()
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

    pub(crate) fn echo_line(&self) -> Option<String> {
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
        let mut commands = own_commands();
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
        self.shared
            .read()
            .borrow()
            .place
            .write(place::Write::Input(Timestamp::now()));
        if self.asking.peek().is_some() {
            self.prompt_key(event);
            event.prevent_default();
            event.stop_propagation();
            return;
        }
        let mode = self.mode();
        let mut armed = self.armed;
        let route = keys::route(mode, armed(), &event.key(), event.modifiers());
        if route != Route::Arm && route != Route::Pending && armed() {
            armed.set(false);
        }
        match route {
            Route::Screen => {
                let keys = self.behaviour().keys;
                let Some(keys) = keys else {
                    // The screen just opened and has not said how it takes
                    // keys: it gets this one when it does.
                    if let Some(here) = self.current() {
                        here.hold(event.data());
                        event.prevent_default();
                        event.stop_propagation();
                    }
                    return;
                };
                let keyed = keys(&event.data(), mode);
                if keyed == crate::Keyed::Handled {
                    event.prevent_default();
                    event.stop_propagation();
                }
                return;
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
            Route::CloseAndDeal => {
                self.close();
                self.run_named(DEAL_NEXT.name, None);
            }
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
                        .map_or(crate::Keyed::Passed, |keys| keys(&event.data(), mode)),
                    Mode::Insert => crate::Keyed::Passed,
                };
                if keyed == crate::Keyed::Handled {
                    event.prevent_default();
                    event.stop_propagation();
                    return;
                }
                if let Some(here) = self.current() {
                    let mut mode = here.mode;
                    mode.set(Mode::Normal);
                }
            }
        }
        event.prevent_default();
        event.stop_propagation();
    }

    /// `space f`: every place by name, the recent ones first.
    pub fn places(&self) {
        let frame = *self;
        let found: Rc<Vec<Found>> = Rc::new(
            self.systems()
                .iter()
                .flat_map(|system| system.find())
                .collect(),
        );
        let recent = self.recent();
        let answers = move |line: &str| -> Vec<Answer> {
            let mut rows: Vec<(u32, Answer)> = Vec::new();
            let title_of = |address: &Address| {
                found
                    .iter()
                    .find(|place| place.address == *address)
                    .map(|place| place.title.clone())
                    .or_else(|| frame.title(address))
                    .unwrap_or_else(|| address.to_string())
            };
            if line.trim().is_empty() {
                for address in recent.iter().skip(1) {
                    rows.push((0, place_answer(address, title_of(address), String::new())));
                }
                return rows.into_iter().map(|(_, answer)| answer).collect();
            }
            for place in found.iter() {
                let words = std::iter::once(place.title.as_str())
                    .chain(place.also.iter().map(String::as_str));
                if let Some(score) = words.filter_map(|words| matches(line, words)).max() {
                    let lift = recent
                        .iter()
                        .position(|held| *held == place.address)
                        .map_or(0, |at| if at == 0 { 0 } else { 1 });
                    rows.push((
                        score * 2 + lift,
                        place_answer(
                            &place.address,
                            place.title.clone(),
                            place.description.clone(),
                        ),
                    ));
                }
            }
            rows.sort_by_key(|row| std::cmp::Reverse(row.0));
            rows.into_iter().map(|(_, answer)| answer).collect()
        };
        self.ask(Prompt::new(
            "places:",
            answers,
            move |frame, line, answer| match answer.and_then(|answer| Address::parse(&answer.key)) {
                Some(address) => frame.open(address),
                None if line.trim().is_empty() => {}
                None => frame.echo("no match"),
            },
        ));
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

    /// `:`: every command by name, starting from `line`.
    pub fn commands_prompt(&self, line: &str) {
        let commands = Rc::new(self.commands());
        let listed = commands.clone();
        let ran = self.shared.read().borrow().ran.clone();
        let rank = move |commands: &[Command], line: &str| {
            let ranked: Vec<_> = commands
                .iter()
                .map(|command| ranking::Ranked {
                    spelling: command.spelling,
                    here: command.here,
                    recent: ran.iter().position(|name| name == command.spelling.name),
                })
                .collect();
            ranking::rank(&ranked, line)
        };
        let rank = Rc::new(rank);
        let ranks = rank.clone();
        let answers = move |line: &str| -> Vec<Answer> {
            ranks(&listed, line)
                .into_iter()
                .map(|pick| {
                    let command = &listed[pick.index];
                    // The words given after the name, else what it acts on.
                    let word = match (&pick.argument, &command.target) {
                        (Some(argument), _) => argument.clone(),
                        (None, Some(crate::Target::Shown(words) | crate::Target::Here(words))) => {
                            words.clone()
                        }
                        (None, Some(crate::Target::Pick(noun))) => format!("pick {noun}…"),
                        (None, None) => String::new(),
                    };
                    Answer {
                        text: command.spelling.name.to_owned(),
                        word,
                        keys: command.keys.unwrap_or_default().to_owned(),
                        key: pick.index.to_string(),
                    }
                })
                .collect()
        };
        self.ask(
            Prompt::new(":", answers, move |frame, line, answer| {
                let Some(command) = answer
                    .and_then(|answer| answer.key.parse::<usize>().ok())
                    .and_then(|index| commands.get(index))
                else {
                    frame.echo("no match");
                    return;
                };
                let index = commands.iter().position(|held| std::ptr::eq(held, command));
                let argument = rank(&commands, &line)
                    .into_iter()
                    .find(|pick| Some(pick.index) == index)
                    .and_then(|pick| pick.argument);
                frame.run(command, Via::Commands, argument);
            })
            .line(line),
        );
    }

    fn prompt_key(&self, event: &Event<KeyboardData>) {
        let mut asking = self.asking;
        let Some(mut open) = asking.peek().clone() else {
            return;
        };
        let ctrl = event.modifiers().contains(Modifiers::CONTROL);
        let answers = (open.prompt.answers)(&open.line);
        let count = answers.len();
        match event.key() {
            Key::Named(NamedKey::Escape) => {
                asking.set(None);
                if let Some(cancel) = &open.prompt.cancel {
                    cancel(*self);
                }
                return;
            }
            Key::Character(c) if ctrl && c == "g" => {
                asking.set(None);
                if let Some(cancel) = &open.prompt.cancel {
                    cancel(*self);
                }
                return;
            }
            Key::Named(NamedKey::Enter) => {
                asking.set(None);
                let answer = answers.get(open.chosen).cloned();
                (open.prompt.answer)(*self, open.line, answer);
                return;
            }
            Key::Named(NamedKey::ArrowDown) => open.chosen = next(open.chosen, count, 1),
            Key::Named(NamedKey::ArrowUp) => open.chosen = next(open.chosen, count, -1),
            Key::Character(c) if ctrl && c == "n" => open.chosen = next(open.chosen, count, 1),
            Key::Character(c) if ctrl && c == "p" => open.chosen = next(open.chosen, count, -1),
            Key::Character(c) if ctrl && c == "u" => open.line.clear(),
            Key::Character(c) if ctrl && c == "w" => delete_word(&mut open.line),
            Key::Named(NamedKey::Tab) => {
                if let Some(answer) = answers.get(open.chosen) {
                    open.line = if open.prompt.completes_last_word {
                        let kept = open.line.rfind(' ').map_or(0, |at| at + 1);
                        format!("{}{} ", &open.line[..kept], answer.text)
                    } else {
                        format!("{} ", answer.text)
                    };
                    open.chosen = 0;
                }
            }
            Key::Named(NamedKey::Backspace) => {
                open.line.pop();
            }
            Key::Character(c) if !ctrl => {
                open.line.push_str(&c);
                open.chosen = 0;
            }
            _ => return,
        }
        asking.set(Some(open));
    }
}

fn views(hosts: &Hosts) -> Vec<HostView> {
    hosts
        .iter()
        .map(|host| HostView {
            id: host.id,
            name: host.name.clone(),
            status: host.status.clone(),
        })
        .collect()
}

fn place_answer(address: &Address, title: String, word: String) -> Answer {
    Answer {
        text: title,
        word,
        keys: String::new(),
        key: address.key().to_owned(),
    }
}

fn next(at: usize, count: usize, by: isize) -> usize {
    if count == 0 {
        return 0;
    }
    (at as isize + by).rem_euclid(count as isize) as usize
}

fn delete_word(line: &mut String) {
    let kept = line.trim_end().rfind(' ').map_or(0, |at| at + 1);
    line.truncate(kept);
}

/// How well `query` finds `words`: every typed word must be in it. A
/// name that starts with what is typed beats words in order, which beat
/// words in any order. `None` when a word is missing.
pub(crate) fn matches(query: &str, words: &str) -> Option<u32> {
    let query = query.trim().to_lowercase();
    let words = words.to_lowercase();
    if query.is_empty() {
        return Some(0);
    }
    if words.starts_with(&query) {
        return Some(3);
    }
    let typed: Vec<&str> = query.split_whitespace().collect();
    if !typed.iter().all(|word| words.contains(word)) {
        return None;
    }
    let mut from = 0;
    let in_order = typed.iter().all(|word| match words[from..].find(word) {
        Some(at) => {
            from += at + word.len();
            true
        }
        None => false,
    });
    Some(if in_order { 2 } else { 1 })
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

/// Spelled here so `ctrl-alt-m` finds it; the system that keeps threads
/// lists it.
pub static NEW_THREAD: Spelling = Spelling {
    name: "new thread",
    aliases: &[("idea", 6), ("write", 4)],
    argument: None,
};

/// Every command the frame spells, for a test that ranks all systems' together.
pub static SPELLINGS: &[&Spelling] = &[
    &OPEN_PLACES,
    &CLOSE_SCREEN,
    &OPEN_DESK,
    &DEAL_NEXT,
    &NEW_THREAD,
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

fn own_commands() -> Vec<Command> {
    vec![
        Command::new(&OPEN_PLACES, |frame, _, _| frame.places()).keys("space f"),
        Command::new(&CLOSE_SCREEN, |frame, _, _| frame.close()).keys("q"),
        Command::new(&OPEN_DESK, |frame, _, _| frame.open(Address::new(DESK, ""))).keys("tab"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_that_starts_with_the_words_beats_words_in_order_beats_any_order() {
        assert_eq!(matches("stop", "stop agent"), Some(3));
        assert_eq!(matches("agent", "stop agent"), Some(2));
        assert_eq!(matches("agent stop", "stop agent"), Some(1));
        assert_eq!(matches("agent go", "stop agent"), None);
    }

    #[test]
    fn the_choice_wraps_at_both_ends() {
        assert_eq!(next(0, 3, -1), 2);
        assert_eq!(next(2, 3, 1), 0);
        assert_eq!(next(0, 0, 1), 0);
    }
}
