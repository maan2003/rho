//! A workset's terminal as a raw place (`agents.Terminal`): the
//! host-owned terminal, filling the window below the top row, painted by
//! [`grid::Grid`] from the screen the host sends.
//!
//! Opened by the user it is typing (`INS`); restored at start it is not
//! ([`crate::place::use_live_when_opened`]). Typing, every key the frame passes
//! goes to the pty, and the physical `escape` reaches the program as its
//! `escape`; the wheel moves through the scrollback, or reaches a program that
//! asks for it. In `NOR` the window's keys work over a read-only copy of the
//! screen and its scrollback ([`reader`]): the Helix moves, `/` and `?` search,
//! `n` and `N`, `y`; `i` or `a` types again, back on the live screen.
//!
//! The screen holds no stream to the host while it is not mounted: it
//! dials the terminal when it mounts and drops the attachment when the
//! frame lets the place go; the terminal keeps running on the host.

pub mod grid;
pub mod keys;
mod reader;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use blitz_traits::shell::{ClipboardRequest, ShellProvider};
use dioxus_native::CustomWidgetAttr;
use dioxus_native::prelude::*;
use futures::StreamExt as _;
use futures::channel::mpsc;
use rho_gui_editor::{
    Command, Editor, Height, Movement, NormalKey, Options, TextEditor, use_editor,
};
use rho_gui_frame::{
    Behaviour, CardHere, Frame, Heading, Keyed, Mode, Prompt, ScreenProps, use_frame, use_here,
    use_screen,
};
use rho_terminal::channel::{self, TerminalChannel};
use rho_terminal::protocol::{TermClientFrame, TermServerFrame, WireScreen};
use rho_terminal::viewport::Viewport;

use crate::place::{LinkHandle, PaintTimes, repaint, use_link};
use crate::theme::TerminalColors;

/// Client-side scrollback retention; the host replays up to its own cap.
const SCROLLBACK_LIMIT: usize = 8192;

/// The size a terminal is dialed at; the first paint sends the real one.
const DIAL_SIZE: (u16, u16) = (80, 24);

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
    /// `ctrl-shift-v` asked for the clipboard: the paste answering it is
    /// sent to the program.
    pub(crate) paste: Option<ClipboardRequest>,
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
            paste: None,
            paint_times: PaintTimes::new("terminal grid scene"),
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

    // `NOR`'s read-only copy, and the search `n` and `N` repeat.
    let editor = use_editor(|| Options::new("", Height::Fill).read_only().current_line());
    let last_search = use_hook(|| Rc::new(RefCell::new(None::<(String, bool)>)));

    let here = use_screen({
        let shell = shell.clone();
        let last_search = last_search.clone();
        move || {
            let last_search = last_search.clone();
            Behaviour::new()
                .card(|| CardHere::Inspected)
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
                                    .and_then(|shell| shell.request_clipboard_text().ok());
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
                            let mut editor = editor;
                            let rows = live.borrow().screen.rows.len();
                            match reading_key(frame, &mut editor, &last_search, rows, event) {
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
                                        live.borrow_mut().viewport.show_live();
                                        let mut mode = mode;
                                        mode.set(Mode::Insert);
                                        repaint(generation);
                                        Keyed::Handled
                                    }
                                },
                            }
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
        let colors = TerminalColors::of(frame.theme());
        spawn(async move {
            match dial.await {
                Ok(channel) => attached(channel, colors, state, generation).await,
                Err(error) => state.set(State::Failed(format!("{error:#}"))),
            }
        });
    }

    let attached = use_memo(move || matches!(*state.read(), State::Open { .. }));
    crate::place::use_live_when_opened(here, attached);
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
    // The host has sent a screen since the terminal attached.
    let screened = use_memo(move || attached() && generation() > 0);
    // Escaped, the copy is made from where the user was looking; restored
    // in `NOR`, from the first screen the host sends.
    use_effect(move || {
        if mode() != Mode::Normal || !screened() {
            return;
        }
        if let State::Open { live, .. } = &*state.peek() {
            let live = live.borrow();
            let reading = rho_terminal::reading::reading(&live.screen, live.viewport.offset());
            let mut editor = editor;
            editor.set_text(&reading.text);
            editor.set_highlighter(reader::painted(&reading, TerminalColors::of(frame.theme())));
            let at = reader::line_start(&reading.text, reading.row);
            editor.select(at, at);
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
    let mut heading = title.unwrap_or_else(|| format!("{agent} · term {terminal}"));
    if !osc.is_empty() {
        heading = format!("{heading} · {osc}");
    }
    rsx! {
        div { class: if typing { "raw raw-typing" } else { "raw" },
            Heading { title: heading }
            div { class: "raw-surface", {body} }
        }
    }
}

/// The keys `NOR` takes before the copy's editor does: `/` and `?` ask
/// `search:`, `n` and `N` search again, `ctrl-d` and `ctrl-u` move half a
/// page (the terminal's `rows`), and `enter` does nothing. `None` for any
/// other key.
fn reading_key(
    frame: Frame,
    editor: &mut TextEditor,
    last: &Rc<RefCell<Option<(String, bool)>>>,
    rows: usize,
    event: &KeyboardData,
) -> Option<Keyed> {
    let modifiers = event.modifiers();
    if modifiers.contains(Modifiers::ALT) || modifiers.contains(Modifiers::META) {
        return None;
    }
    let ctrl = modifiers.contains(Modifiers::CONTROL);
    match event.key() {
        Key::Character(c) if ctrl => match c.as_str() {
            "d" | "u" => {
                let movement = if c == "d" {
                    Movement::Down
                } else {
                    Movement::Up
                };
                for _ in 0..(rows / 2).max(1) {
                    editor.run(Command::Move(movement));
                }
            }
            _ => return None,
        },
        Key::Character(c) if c == "/" || c == "?" => {
            let backwards = c == "?";
            let question = if backwards { "search back:" } else { "search:" };
            let (editor, last) = (*editor, last.clone());
            frame.ask(Prompt::new(
                question,
                |_| Vec::new(),
                move |frame, query, _| {
                    if query.is_empty() {
                        return;
                    }
                    *last.borrow_mut() = Some((query.clone(), backwards));
                    search(frame, editor, &query, backwards);
                },
            ));
        }
        Key::Character(c) if c == "n" || c == "N" => {
            let Some((query, backwards)) = last.borrow().clone() else {
                frame.echo("search: nothing searched yet");
                return Some(Keyed::Handled);
            };
            search(frame, *editor, &query, backwards != (c == "N"));
        }
        Key::Named(NamedKey::Enter) => {}
        _ => return None,
    }
    Some(Keyed::Handled)
}

/// Selects the next match of `query` and says which it is, as every
/// editor screen does.
fn search(frame: Frame, mut editor: TextEditor, query: &str, backwards: bool) {
    frame.echo(match editor.search(query, backwards) {
        None => format!("search: no {query}"),
        Some(found) if found.wrapped => format!(
            "search: {} of {}, from the other end",
            found.at + 1,
            found.of
        ),
        Some(found) => format!("search: {} of {}", found.at + 1, found.of),
    });
}

/// A colour as CSS.
fn css(color: peniko::Color) -> String {
    let [r, g, b, a] = color.to_rgba8().to_u8_array();
    format!("rgba({r}, {g}, {b}, {})", f32::from(a) / 255.0)
}

/// Shows an attached terminal and folds in what its host says, until the
/// terminal exits or the stream ends.
async fn attached(
    channel: TerminalChannel,
    colors: &'static TerminalColors,
    mut state: Signal<State>,
    generation: Signal<u64>,
) {
    let TerminalChannel {
        mut frames,
        input,
        transport,
        ..
    } = channel;
    let _transport = transport;
    let live = Rc::new(RefCell::new(Live::new(input)));
    let grid = CustomWidgetAttr::new(grid::Grid::new(live.clone(), colors, generation));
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
