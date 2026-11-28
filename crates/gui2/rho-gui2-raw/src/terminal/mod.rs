//! A workset's terminal as a raw place (`agents.Terminal`): the
//! host-owned terminal, filling the window below the top row, painted by
//! [`grid::Grid`] from the screen the host sends.
//!
//! It opens typing (`INS`): every key the frame passes goes to the pty,
//! and the physical `escape` reaches the program as its `escape`. In
//! `NOR` the window's keys work and `j`/`k`, `ctrl-d`/`ctrl-u`, `gg`/`G`
//! move through the scrollback; `i` or `a` types again, back on the live
//! screen.
//!
//! The screen holds no stream to the host while it is not mounted: it
//! dials the terminal when it mounts and drops the attachment when the
//! frame lets the place go; the terminal keeps running on the host.

pub mod grid;
pub mod keys;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use blitz_traits::shell::ShellProvider;
use dioxus_native::CustomWidgetAttr;
use dioxus_native::prelude::*;
use futures::StreamExt as _;
use futures::channel::mpsc;
use rho_agent_hosts::Link;
use rho_agent_hosts::hosts::HostStatus;
use rho_gui2_frame::{
    Behaviour, CardHere, Keyed, Mode, ScreenProps, use_frame, use_here, use_screen,
};
use rho_terminal::channel::{self, TerminalChannel};
use rho_terminal::protocol::{TermClientFrame, TermServerFrame, WireScreen};
use rho_terminal::viewport::Viewport;

use self::keys::Reading;

/// Client-side scrollback retention; the host replays up to its own cap.
const SCROLLBACK_LIMIT: usize = 8192;

/// The size a terminal is dialed at; the first paint sends the real one.
const DIAL_SIZE: (u16, u16) = (80, 24);

const CSS: &str = include_str!("../raw.css");

/// A terminal the host has attached: what it shows and the way to it.
/// The screen component and its grid widget share it.
pub struct Live {
    pub(crate) screen: WireScreen,
    pub(crate) viewport: Viewport,
    input: mpsc::Sender<TermClientFrame>,
    /// The size last sent to the host.
    sent: (u16, u16),
    /// The keys are typed into it (`INS`): the cursor is drawn as typing.
    pub(crate) typing: bool,
    pub(crate) paint_times: PaintTimes,
}

impl Live {
    fn new(input: mpsc::Sender<TermClientFrame>) -> Self {
        let screen = WireScreen::new(SCROLLBACK_LIMIT);
        Self {
            viewport: Viewport::new(&screen),
            screen,
            input,
            sent: DIAL_SIZE,
            typing: false,
            paint_times: PaintTimes::default(),
        }
    }

    fn apply(&mut self, frame: TermServerFrame) {
        self.screen.apply(frame);
        self.viewport.follow(&self.screen);
    }

    pub(crate) fn send(&mut self, frame: TermClientFrame) {
        let _ = self.input.try_send(frame);
    }

    /// Tells the host the grid in view is `cols` by `rows` when that
    /// changed (last writer wins on the host).
    pub(crate) fn resize(&mut self, cols: u16, rows: u16) {
        if self.sent != (cols, rows) {
            self.sent = (cols, rows);
            self.send(TermClientFrame::Resize { cols, rows });
        }
    }

    /// What the bottom line says once the terminal is gone.
    fn ended(&self, disconnected: bool) -> Option<String> {
        match self.screen.exited {
            Some(Some(code)) => Some(format!("terminal exited ({code})")),
            Some(None) => Some("terminal exited".to_owned()),
            None if disconnected => Some("terminal disconnected".to_owned()),
            None => None,
        }
    }
}

/// How long the grid takes to record its scene, logged at `debug` every
/// [`PaintTimes::EVERY`] paints.
#[derive(Default)]
pub(crate) struct PaintTimes {
    count: u32,
    total: Duration,
    worst: Duration,
}

impl PaintTimes {
    const EVERY: u32 = 120;

    pub(crate) fn record(&mut self, took: Duration, rows: usize) {
        self.count += 1;
        self.total += took;
        self.worst = self.worst.max(took);
        if self.count == Self::EVERY {
            tracing::debug!(
                rows,
                mean_us = (self.total / self.count).as_micros() as u64,
                worst_us = self.worst.as_micros() as u64,
                "terminal grid scene"
            );
            *self = Self::default();
        }
    }
}

/// Where the screen stands with its terminal.
#[derive(Clone)]
enum State {
    /// Waiting for the host to be known and the terminal attached.
    Dialing,
    Open {
        live: Rc<RefCell<Live>>,
        /// The widget painting it, made once.
        grid: CustomWidgetAttr,
        /// The stream ended without the terminal exiting.
        disconnected: bool,
    },
    Failed(String),
}

/// The screen for `agent:<id>/term/<n>`; the agents system returns it for
/// a terminal's address.
#[allow(non_snake_case)]
pub fn TerminalScreen(props: ScreenProps) -> Element {
    let frame = use_frame();
    let address = props.address;
    let place = use_hook(|| {
        use rho_agents_client::address::{AgentAddress, Part};
        use rho_dealer::Addressed as _;
        match AgentAddress::from_address(&address) {
            Some(AgentAddress {
                agent,
                part: Part::Terminal(terminal),
            }) => Some((agent.encoded(), terminal)),
            _ => None,
        }
    });
    let Some((agent, terminal)) = place else {
        return rsx! { div { class: "raw-note", "{address} is not a terminal" } };
    };
    // The host is known once the system that owns the place says so.
    let link = use_memo({
        let address = address.clone();
        move || {
            let host = frame
                .systems()
                .iter()
                .find_map(|system| system.host(&address))?;
            // A link dials only once its host is online.
            frame
                .hosts()
                .iter()
                .any(|view| view.id == host && view.status == HostStatus::Online)
                .then_some(())?;
            frame.link(host).map(LinkHandle)
        }
    });
    let title = frame.title(&address);
    rsx! {
        TerminalPlace { link: link(), agent, terminal, title }
    }
}

/// A host's link, compared by nothing: a new one is never a reason to
/// render again, and the dial takes the first.
#[derive(Clone)]
pub struct LinkHandle(pub Link);

impl PartialEq for LinkHandle {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// A terminal of `agent` (its encoded id), dialed over `link` once there
/// is one. `title` is what the agents system calls the place; the
/// program's own title follows it.
#[component]
pub fn TerminalPlace(
    link: Option<LinkHandle>,
    agent: String,
    terminal: u64,
    title: Option<String>,
) -> Element {
    let mut state = use_signal(|| State::Dialing);
    // Bumped whenever the screen changes: the grid paints again.
    let generation = use_signal(|| 0u64);
    let mut mode = use_here().mode;
    // The clipboard: `ctrl-shift-v` asks for it, and it comes back to the
    // focused grid as a paste.
    let shell = use_hook(|| try_consume_context::<Arc<dyn ShellProvider>>());

    let here = use_screen({
        let shell = shell.clone();
        move || {
        // The first `g` of `gg`, waiting for the second.
        let after_g = std::cell::Cell::new(false);
        Behaviour::new()
                .card(|| CardHere::Inspected)
                .keys(move |event, keys_mode| {
                    let State::Open { live, .. } = &*state.peek() else {
                        return Keyed::Passed;
                    };
                    let live = live.clone();
                    let key = event.key();
                    let modifiers = event.modifiers();
                    match keys_mode {
                        Mode::Insert => {
                            if keys::is_paste(&key, modifiers) {
                                if let Some(shell) = &shell {
                                    let _ = shell.request_clipboard_text();
                                }
                                return Keyed::Handled;
                            }
                            let Some(keystroke) = keys::keystroke(&key, modifiers) else {
                                return Keyed::Passed;
                            };
                            let mut live = live.borrow_mut();
                            live.viewport.show_live();
                            live.send(TermClientFrame::Keystroke(keystroke));
                            repaint(generation);
                            Keyed::Handled
                        }
                        Mode::Normal => {
                            let Some(reading) = keys::reading(&key, modifiers, after_g.get()) else {
                                after_g.set(false);
                                return Keyed::Passed;
                            };
                            after_g.set(reading == Reading::Prefix);
                            if reading == Reading::Type {
                                let mut mode = mode;
                                mode.set(Mode::Insert);
                            }
                            read(&mut live.borrow_mut(), reading);
                            repaint(generation);
                            Keyed::Handled
                        }
                    }
                })
        }
    });
    // Dial once, when the host is known; unmounting cancels the dial and
    // the attachment both.
    let dialed = use_hook(|| Rc::new(std::cell::Cell::new(false)));
    if let Some(LinkHandle(link)) = &link
        && !dialed.replace(true)
    {
        let dial = channel::open(link, agent.clone(), terminal, DIAL_SIZE.0, DIAL_SIZE.1);
        spawn(async move {
            match dial.await {
                Ok(channel) => attached(channel, state, generation).await,
                Err(error) => state.set(State::Failed(format!("{error:#}"))),
            }
        });
    }

    // An explicit open is to type: the place opens, or comes back into
    // view, in `INS` once the terminal is attached.
    let shown = move || here.shown();
    let open = use_memo(move || matches!(*state.read(), State::Open { .. }));
    use_effect(move || {
        if shown() && open() {
            mode.set(Mode::Insert);
        }
    });
    // Typing, the keys come from the grid: the frame's root hears them as
    // they bubble, and a paste lands on it.
    let mut guest = use_signal(|| None::<Rc<MountedData>>);
    use_effect(move || {
        if shown() && mode() == Mode::Insert
            && let Some(guest) = guest()
        {
            spawn(async move {
                let _ = guest.set_focus(true).await;
            });
        }
    });
    let typing = mode() == Mode::Insert;
    if let State::Open { live, .. } = &*state.read() {
        live.borrow_mut().typing = typing;
    }

    let body = match &*state.read() {
        State::Dialing => rsx! {
            div { class: "raw-note", "connecting to term {terminal} of {agent}…" }
        },
        State::Failed(error) => rsx! {
            div { class: "raw-note", "term {terminal} of {agent}: {error}" }
        },
        State::Open {
            live,
            grid,
            disconnected,
        } => {
            let ended = live.borrow().ended(*disconnected);
            rsx! {
                object {
                    class: "raw-guest",
                    tabindex: 0,
                    onmounted: move |event: MountedEvent| guest.set(Some(event.data())),
                    "data": grid.clone(),
                    "data-generation": "{generation}",
                    "data-typing": "{typing}",
                }
                if let Some(ended) = ended {
                    div { class: "raw-ended", "{ended}" }
                }
            }
        }
    };
    let osc = match &*state.read() {
        State::Open { live, .. } => live.borrow().screen.title.clone(),
        _ => String::new(),
    };
    let mut heading = title.unwrap_or_else(|| format!("{agent} · term {terminal}"));
    if !osc.is_empty() {
        heading = format!("{heading} · {osc}");
    }
    rsx! {
        style { {CSS} }
        div { class: "raw",
            div { class: "raw-title", "{heading}" }
            div { class: "raw-surface", {body} }
        }
    }
}

/// Asks the grid to paint again.
pub(crate) fn repaint(mut generation: Signal<u64>) {
    generation += 1;
}

/// Moves through the scrollback, or back to typing.
fn read(live: &mut Live, reading: Reading) {
    let Live {
        screen, viewport, ..
    } = live;
    let half = (screen.rows.len() / 2).max(1) as isize;
    match reading {
        Reading::Type | Reading::Live => viewport.show_live(),
        Reading::Scroll(lines) => {
            viewport.scroll_by(lines, screen);
        }
        Reading::HalfPage(halves) => {
            viewport.scroll_by(halves * half, screen);
        }
        Reading::Oldest => viewport.to_oldest(screen),
        Reading::Prefix | Reading::Nothing => {}
    }
}

/// Shows an attached terminal and folds in what its host says, until the
/// terminal exits or the stream ends.
async fn attached(channel: TerminalChannel, mut state: Signal<State>, generation: Signal<u64>) {
    let TerminalChannel {
        mut frames,
        input,
        transport,
        ..
    } = channel;
    let _transport = transport;
    let live = Rc::new(RefCell::new(Live::new(input)));
    let grid = CustomWidgetAttr::new(grid::Grid::new(live.clone(), generation));
    state.set(State::Open {
        live: live.clone(),
        grid,
        disconnected: false,
    });
    while let Some(Ok(frame)) = frames.next().await {
        let exited = matches!(frame, TermServerFrame::Exited { .. });
        live.borrow_mut().apply(frame);
        repaint(generation);
        if exited {
            return;
        }
    }
    if let State::Open { disconnected, .. } = &mut *state.write() {
        *disconnected = true;
    }
}
