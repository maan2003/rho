//! A workset's terminal as a raw place (`agents.Terminal`): the
//! host-owned terminal, a pane on its thread's strip, filling the window
//! below the top row, painted by [`grid::Grid`] from the screen the host
//! sends.
//!
//! It comes into view in `NOR`, so a slide onto it types into no shell;
//! `i` or a click types (`INS`). Once the terminal exits it is back in
//! `NOR` and stays there: nothing could take the keys. Typing, every key the
//! frame passes goes to the pty, and the physical `escape` reaches the program
//! as its `escape`; the wheel moves through the scrollback, or reaches a
//! program that asks for it. In `NOR` the window's keys work over a read-only
//! copy of the screen and its scrollback ([`reader`]), made again as the
//! terminal goes on: the Helix moves, `/` and `?` search,
//! `n` and `N`, `y`; `i` or `a` types again, back on the live screen.
//!
//! The screen holds no stream to the host while it is not mounted: it
//! dials the terminal once it is laid out, at the size it fits, and drops
//! the attachment when the frame lets the pane go; the terminal keeps
//! running on the host. An attachment that drops without the terminal
//! exiting, as when the device sleeps, is dialed again, on the same
//! screen.

pub mod grid;
pub mod keys;
mod reader;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use blitz_traits::shell::{ClipboardRequest, ShellProvider};
use dioxus_native::CustomWidgetAttr;
use dioxus_native::prelude::*;
use futures::StreamExt as _;
use futures::channel::mpsc;
use rho_gui_editor::{
    Command, Editor, Height, Movement, NormalKey, Options, TextEditor, use_editor,
};
use rho_gui_frame::{
    Behaviour, Frame, Heading, Keyed, Mode, Prompt, ScreenProps, use_frame, use_here, use_screen,
};
use rho_terminal::channel::{self, TerminalChannel};
use rho_terminal::protocol::{TermClientFrame, TermServerFrame, WireScreen};
use rho_terminal::viewport::Viewport;

use crate::place::{LinkHandle, PaintTimes, repaint, use_link};
use crate::theme::TerminalColors;

/// Client-side scrollback retention; the host replays up to its own cap.
const SCROLLBACK_LIMIT: usize = 8192;

/// How long a dropped attachment waits before it is dialed again: the
/// first time, and at most as drops repeat.
const REDIAL_FIRST: Duration = Duration::from_millis(500);
const REDIAL_MOST: Duration = Duration::from_secs(10);

/// A terminal the host has attached: what it shows and the way to it.
/// The screen component and its grid widget share it, across the
/// attachments a drop makes.
pub struct Live {
    pub(crate) screen: WireScreen,
    pub(crate) viewport: Viewport,
    /// The way to the host while attached.
    input: Option<mpsc::Sender<TermClientFrame>>,
    /// The size last sent to the host.
    sent: (u16, u16),
    /// The keys are typed into it (`INS`): the cursor is drawn as typing.
    pub(crate) typing: bool,
    /// `ctrl-shift-v` asked for the clipboard: the paste answering it is
    /// sent to the program.
    pub(crate) paste: Option<ClipboardRequest>,
    pub(crate) paint_times: PaintTimes,
    /// Where a key that cannot be sent is said.
    frame: Frame,
}

impl Live {
    fn new(frame: Frame) -> Self {
        let screen = WireScreen::new(SCROLLBACK_LIMIT);
        Self {
            viewport: Viewport::new(&screen),
            screen,
            input: None,
            sent: (0, 0),
            typing: false,
            paste: None,
            paint_times: PaintTimes::new("terminal grid scene"),
            frame,
        }
    }

    /// Attached again, dialed at `size`: the host sends the screen and
    /// its history afresh, so what an earlier attachment showed goes.
    fn attach(&mut self, input: mpsc::Sender<TermClientFrame>, size: (u16, u16)) {
        self.screen = WireScreen::new(SCROLLBACK_LIMIT);
        self.viewport = Viewport::new(&self.screen);
        self.input = Some(input);
        self.sent = size;
    }

    fn apply(&mut self, frame: TermServerFrame) {
        self.screen.apply(frame);
        self.viewport.follow(&self.screen);
    }

    /// Sends what the user did; the bottom line says when it cannot go.
    pub(crate) fn send(&mut self, frame: TermClientFrame) {
        let sent = match &mut self.input {
            Some(input) => input.try_send(frame),
            None => {
                self.frame.echo("terminal disconnected: input dropped");
                return;
            }
        };
        match sent {
            Ok(()) => {}
            Err(error) if error.is_disconnected() => {
                self.frame.echo("terminal disconnected: input dropped")
            }
            Err(_) => self.frame.echo("terminal busy: input dropped"),
        }
    }

    /// Tells the host the grid in view is `cols` by `rows` when that
    /// changed (last writer wins on the host).
    pub(crate) fn resize(&mut self, cols: u16, rows: u16) {
        if self.sent != (cols, rows)
            && let Some(input) = &mut self.input
            && input
                .try_send(TermClientFrame::Resize { cols, rows })
                .is_ok()
        {
            self.sent = (cols, rows);
        }
    }

    /// What the bottom line says once the terminal is gone.
    fn ended(&self) -> Option<String> {
        match self.screen.exited {
            Some(Some(code)) => Some(format!("terminal exited ({code})")),
            Some(None) => Some("terminal exited".to_owned()),
            None if self.input.is_none() => Some("terminal disconnected".to_owned()),
            None => None,
        }
    }
}

/// Where the screen stands with its terminal.
#[derive(Clone)]
enum State {
    /// Waiting for the host to be known, the place laid out and the
    /// terminal attached.
    Dialing,
    Open {
        live: Rc<RefCell<Live>>,
        /// The widget painting it, made once.
        grid: CustomWidgetAttr,
    },
    Failed(String),
}

/// `NOR`'s copy as it is made, one at a time.
#[derive(Default)]
struct Copying {
    /// Bumped as the screen leaves `NOR`: a copy begun before it is not
    /// shown.
    stint: u64,
    making: bool,
    /// The host said more while a copy was made: another is made after it.
    again: bool,
    /// Which lines are which in the copy in view.
    shown: Option<reader::Layout>,
}

/// How an attachment ended.
enum Ended {
    /// The terminal exited: there is nothing to dial again.
    Exited,
    /// The stream ended, or never opened; `heard` once the host said
    /// something on it.
    Dropped { heard: bool },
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
    let link = use_link(frame, address.clone());
    let title = frame.title(&address);
    rsx! {
        TerminalPlace { link: link(), agent, terminal, title }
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
    let frame = use_frame();
    let mut state = use_signal(|| State::Dialing);
    // Bumped whenever the screen changes: the grid paints again.
    let generation = use_signal(|| 0u64);
    let mode = use_here().mode;
    // The clipboard: `ctrl-shift-v` asks for it, and it comes back to the
    // focused grid as a paste.
    let shell = use_hook(try_consume_context::<Arc<dyn ShellProvider>>);

    // `NOR`'s read-only copy, which searches as every editor does.
    let editor = use_editor(|| Options::new("", Height::Fill).read_only().current_line());

    let here = use_screen({
        let shell = shell.clone();
        move || {
            Behaviour::new()
                .live()
                .selecting(move || editor.extending())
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
                                // The grid takes the answer
                                // (`Grid::awaits_paste`).
                                live.borrow_mut().paste = shell
                                    .as_ref()
                                    .and_then(|shell| shell.request_clipboard().ok());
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
                        // Only a thread's mock types in `MOCK`.
                        Mode::Mock => Keyed::Passed,
                        Mode::Normal => {
                            let mut editor = editor;
                            let rows = live.borrow().screen.rows.len();
                            match reading_key(&mut editor, rows, event) {
                                Some(keyed) => keyed,
                                None => match editor.normal_key(event) {
                                    NormalKey::Handled => Keyed::Handled,
                                    NormalKey::Passed => Keyed::Passed,
                                    NormalKey::Select => {
                                        frame.ask(Prompt::select_within(move |text| {
                                            let mut editor = editor;
                                            editor.select_within(text)
                                        }));
                                        Keyed::Handled
                                    }
                                    NormalKey::Insert => {
                                        type_again(&live, mode, generation);
                                        Keyed::Handled
                                    }
                                },
                            }
                        }
                    }
                })
        }
    });
    let name = title.unwrap_or_else(|| format!("{agent} · term {terminal}"));
    // The size the place fits, once it is laid out (hidden or not): what
    // the terminal is dialed at, so attaching never shrinks it to a guess.
    let mut fits = use_signal(|| None::<(u16, u16)>);
    // Bumped as each thing the host says is taken in: in `NOR` the copy is
    // made again.
    let heard = use_signal(|| 0u64);
    // An attempt is under way, from the dial to the attachment's end.
    let dialing = use_hook(|| Rc::new(Cell::new(false)));
    // Bumped when a dropped attachment has waited to be dialed again.
    let mut redial = use_signal(|| 0u64);
    let wait = use_hook(|| Rc::new(Cell::new(REDIAL_FIRST)));
    // Dialed when the host is known, again whenever it comes back, and
    // after a drop it waited out; unmounting cancels the dial and the
    // attachment both.
    let to = agent.clone();
    use_effect(use_reactive!(|link| {
        let size = fits();
        redial();
        let (Some(LinkHandle(link)), Some(size)) = (link, size) else {
            return;
        };
        let exited = match &*state.peek() {
            State::Open { live, .. } => live.borrow().screen.exited.is_some(),
            State::Dialing | State::Failed(_) => false,
        };
        if exited || dialing.replace(true) {
            return;
        }
        let dial = channel::open(&link, to.clone(), terminal, size.0, size.1);
        let colors = TerminalColors::of(frame.theme());
        let (dialing, wait) = (dialing.clone(), wait.clone());
        spawn(async move {
            let ended = match dial.await {
                Ok(channel) => {
                    attached(channel, size, frame, colors, state, generation, heard).await
                }
                Err(error) => {
                    tracing::debug!(%error, terminal, "terminal dial failed");
                    if !matches!(*state.peek(), State::Open { .. }) {
                        state.set(State::Failed(format!("{error:#}")));
                    }
                    Ended::Dropped { heard: false }
                }
            };
            dialing.set(false);
            if let Ended::Exited = ended {
                // Nothing types into it any more: the keys are the
                // window's again, so the next `q` or `alt-h` is not dropped.
                let mut mode = mode;
                mode.set(Mode::Normal);
            }
            if let Ended::Dropped { heard } = ended {
                if heard {
                    wait.set(REDIAL_FIRST);
                }
                let waited = wait.get();
                wait.set((waited * 2).min(REDIAL_MOST));
                // Made inside the runtime's task: the window's thread has no
                // tokio runtime to make a timer on.
                let _ = frame
                    .runtime()
                    .spawn(async move { tokio::time::sleep(waited).await })
                    .await;
                redial += 1;
            }
        });
    }));

    // Typing, the keys come from the grid: the frame's root hears them as
    // they bubble, and a paste lands on it.
    let mut guest = use_signal(|| None::<Rc<MountedData>>);
    use_effect(move || {
        if here.shown()
            && mode() == Mode::Insert
            && let Some(guest) = guest()
        {
            spawn(async move {
                let _ = guest.set_focus(true).await;
            });
        }
    });
    // Escaped, the copy is made from where the user was looking, and made
    // again as each thing the host says is taken in, live output or history
    // arriving after the first screen, every selection carried to its line
    // ([`reader::Layout::carry`]). It is the whole scrollback, so it is made
    // off the window's thread from a copy of the screen that shares its
    // lines, one at a time: what arrives while one is made is in the next.
    let copying = use_hook(|| Rc::new(RefCell::new(Copying::default())));
    use_effect(move || {
        let reading = mode() == Mode::Normal;
        heard();
        let mut held = copying.borrow_mut();
        if !reading {
            held.stint += 1;
            held.shown = None;
            return;
        }
        if held.making {
            held.again = true;
            return;
        }
        held.making = true;
        drop(held);
        let copying = copying.clone();
        let colors = TerminalColors::of(frame.theme());
        spawn(async move {
            loop {
                let open = match &*state.peek() {
                    State::Open { live, .. } => Some(live.clone()),
                    State::Dialing | State::Failed(_) => None,
                };
                let Some(live) = open else {
                    copying.borrow_mut().making = false;
                    return;
                };
                let (screen, offset) = {
                    let live = live.borrow();
                    (live.screen.clone(), live.viewport.offset())
                };
                let stint = copying.borrow().stint;
                let made = frame
                    .runtime()
                    .spawn_blocking(move || reader::ReaderCopy::of(&screen, offset, colors))
                    .await;
                let mut held = copying.borrow_mut();
                if let Ok(made) = made
                    && held.stint == stint
                {
                    let mut editor = editor;
                    let selections = match held.shown.take() {
                        Some(shown) => {
                            let (selections, primary) = editor.held();
                            let carried = selections
                                .into_iter()
                                .map(|(anchor, caret)| {
                                    (
                                        shown.carry(anchor, &made.layout),
                                        shown.carry(caret, &made.layout),
                                    )
                                })
                                .collect();
                            (carried, primary)
                        }
                        None => (vec![(made.at, made.at)], 0),
                    };
                    editor.set_rope(made.text);
                    editor.set_line_spans(made.lines);
                    editor.hold(&selections);
                    held.shown = Some(made.layout);
                }
                if !std::mem::take(&mut held.again) || *mode.peek() != Mode::Normal {
                    held.making = false;
                    return;
                }
            }
        });
    });
    let typing = mode() == Mode::Insert;
    if let State::Open { live, .. } = &*state.read() {
        live.borrow_mut().typing = typing;
    }

    let body = match &*state.read() {
        State::Dialing => rsx! {
            div { class: "raw-note", "connecting to {name}…" }
        },
        State::Failed(error) => rsx! {
            div { class: "raw-note", "{name}: {error}" }
        },
        State::Open { live, grid } => {
            let ended = live.borrow().ended();
            let colors = TerminalColors::of(frame.theme());
            rsx! {
                // The grid stays mounted under the copy: Blitz takes its
                // widget once, as it mounts.
                object {
                    class: "raw-guest",
                    style: if !typing { "display: none;" },
                    tabindex: 0,
                    onmounted: move |event: MountedEvent| guest.set(Some(event.data())),
                    "data": grid.clone(),
                    "data-generation": "{generation}",
                    "data-typing": "{typing}",
                }
                if !typing {
                    div {
                        class: "raw-reader",
                        style: "background: {css(colors.background)}; color: {css(colors.foreground)};",
                        // A click types again, on the live screen, as `i` does.
                        onclick: {
                            let live = live.clone();
                            move |_| type_again(&live, mode, generation)
                        },
                        Editor { editor, caret: true, class: "raw-guest raw-copy" }
                    }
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
    let heading = match osc.is_empty() {
        true => name,
        false => format!("{name} · {osc}"),
    };
    rsx! {
        div { class: "raw",
            Heading { title: heading }
            div {
                class: "raw-surface",
                onresize: move |event: Event<ResizeData>| {
                    if let Ok(size) = event.get_content_box_size()
                        && let Some(size) = grid::fitting(size.width as f32, size.height as f32)
                        && *fits.peek() != Some(size)
                    {
                        fits.set(Some(size));
                    }
                },
                {body}
            }
        }
    }
}

/// `i` or a click: types again, on the live screen. A terminal that
/// exited takes no keys, so it stays in `NOR` and the echo says why.
fn type_again(live: &Rc<RefCell<Live>>, mut mode: Signal<Mode>, generation: Signal<u64>) {
    let mut live = live.borrow_mut();
    if live.screen.exited.is_some() {
        if let Some(ended) = live.ended() {
            live.frame.echo(ended);
        }
        return;
    }
    live.viewport.show_live();
    mode.set(Mode::Insert);
    repaint(generation);
}

/// The keys `NOR` takes before the copy's editor does: `ctrl-d` and
/// `ctrl-u` move half a page (the terminal's `rows`), and `enter` does
/// nothing. `None` for any other key.
fn reading_key(editor: &mut TextEditor, rows: usize, event: &KeyboardData) -> Option<Keyed> {
    let modifiers = event.modifiers();
    if modifiers.contains(Modifiers::ALT) || modifiers.contains(Modifiers::META) {
        return None;
    }
    let ctrl = modifiers.contains(Modifiers::CONTROL);
    match event.key() {
        Key::Character(c) if ctrl && (c == "d" || c == "u") => {
            let movement = if c == "d" {
                Movement::Down
            } else {
                Movement::Up
            };
            for _ in 0..(rows / 2).max(1) {
                editor.run(Command::Move(movement));
            }
        }
        Key::Named(NamedKey::Enter) => {}
        _ => return None,
    }
    Some(Keyed::Handled)
}

/// A colour as CSS.
fn css(color: peniko::Color) -> String {
    let [r, g, b, a] = color.to_rgba8().to_u8_array();
    format!("rgba({r}, {g}, {b}, {})", f32::from(a) / 255.0)
}

/// Shows an attached terminal and folds in what its host says, until the
/// terminal exits or the stream ends.
/// Attached again after a drop, it shows on the screen and grid it had.
async fn attached(
    channel: TerminalChannel,
    size: (u16, u16),
    frame: Frame,
    colors: &'static TerminalColors,
    mut state: Signal<State>,
    generation: Signal<u64>,
    mut heard: Signal<u64>,
) -> Ended {
    let TerminalChannel {
        mut frames,
        input,
        transport,
        ..
    } = channel;
    let _transport = transport;
    let open = match &*state.peek() {
        State::Open { live, .. } => Some(live.clone()),
        State::Dialing | State::Failed(_) => None,
    };
    let live = match open {
        Some(live) => live,
        None => {
            let live = Rc::new(RefCell::new(Live::new(frame)));
            let grid = CustomWidgetAttr::new(grid::Grid::new(live.clone(), colors, generation));
            state.set(State::Open {
                live: live.clone(),
                grid,
            });
            live
        }
    };
    live.borrow_mut().attach(input, size);
    repaint(generation);
    let mut said = false;
    while let Some(Ok(frame)) = frames.next().await {
        let exited = matches!(frame, TermServerFrame::Exited { .. });
        live.borrow_mut().apply(frame);
        repaint(generation);
        said = true;
        heard += 1;
        if exited {
            return Ended::Exited;
        }
    }
    live.borrow_mut().input = None;
    repaint(generation);
    Ended::Dropped { heard: said }
}
