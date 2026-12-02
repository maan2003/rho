//! A workset's desktop as a raw place (`agents.Desktop`): the live
//! picture of a Wayland desktop the host runs, fitted into the window
//! below the top row, with the user's keys, clicks and wheel sent back.
//!
//! A pane on its thread's strip, it comes into view in `NOR`: the
//! window's keys work, and the app goes on live but hears no keys. `i`
//! gives it the keys (`INS`), and a click on the app does too. Live, every
//! key the frame passes goes to the app by its physical position (`keys`),
//! and the physical `escape` reaches the app as its `escape`; what the
//! window's input method composes is typed into it as text, and so is the
//! window's clipboard on `ctrl-shift-v`.
//!
//! The picture comes over the host's media transport, so only a host
//! reached over the network shows one. The screen holds a view only while
//! it is in view: a hidden view would present no picture, and the host,
//! paced by its slowest viewer, would hold every other viewer's still.
//! A view that drops while in view, as when the device sleeps, is dialed
//! again, and the screen is back in `NOR`: what the user types while no
//! view is open goes nowhere, so neither does what follows it once one
//! opens, until `i` or a click gives the app the keys again.

mod draw;
mod view;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use blitz_traits::shell::{ClipboardRequest, ShellProvider};
use dioxus_native::CustomWidgetAttr;
use dioxus_native::prelude::*;
use futures::channel::oneshot;
use keyboard_types::NamedKey;
use rho_desktop_client::viewer::{self, Viewer};
use rho_desktop_media::codec::RetainedFrame;
use rho_desktop_proto::{FrameId, Input};
use rho_gui_frame::{
    Behaviour, Command, Heading, Keyed, Mode, ScreenProps, Spelling, Target, use_frame, use_here,
    use_screen,
};
use tokio::sync::{mpsc, watch};

use crate::keys;
use crate::place::{LinkHandle, repaint, use_link};

pub static DRAW_ON_DESKTOP: Spelling = Spelling {
    name: "draw on desktop",
    aliases: &[("annotate", 9), ("draw", 8), ("sketch", 6), ("mark up", 6)],
    argument: None,
};

pub static BACK_TO_LIVE: Spelling = Spelling {
    name: "back to live",
    aliases: &[("live", 8), ("stop drawing", 8), ("resume desktop", 6)],
    argument: None,
};

/// One decoded picture, ready to paint: its pixels as RGBA, which
/// picture of the stream it is, and how to tell the host it was shown.
pub struct Picture {
    pub(crate) pixels: peniko::ImageData,
    pub(crate) id: FrameId,
    presented: Box<dyn Fn() + Send>,
}

impl Picture {
    /// Converts the decoder's planes: slow, so off the window's thread.
    pub fn convert(
        planes: &RetainedFrame,
        id: FrameId,
        presented: impl Fn() + Send + 'static,
    ) -> anyhow::Result<Self> {
        let rgba = rho_desktop_media::codec::export_rgba(planes)?;
        let pixels = peniko::ImageData {
            data: peniko::Blob::new(Arc::new(rgba)),
            format: peniko::ImageFormat::Rgba8,
            // Opaque, so premultiplied as it is: the renderer copies it
            // without touching a pixel.
            alpha_type: peniko::ImageAlphaType::AlphaPremultiplied,
            width: planes.width() as u32,
            height: planes.height() as u32,
        };
        Ok(Self {
            pixels,
            id,
            presented: Box::new(presented),
        })
    }

    /// Tells the host the picture is on screen (its progress clock).
    pub(crate) fn presented(&self) {
        (self.presented)()
    }
}

/// How long a view that dropped waits before it is dialed again: the
/// first time, and at most as drops repeat.
const REDIAL_FIRST: Duration = Duration::from_millis(500);
const REDIAL_MOST: Duration = Duration::from_secs(10);

/// What the desktop says over its picture while no view is open.
const DISCONNECTED: &str = "desktop disconnected";

/// What the desktop says over its picture while a view is on its way.
const CONNECTING: &str = "desktop connecting";

/// The way back to the app while a view is open.
struct Viewing {
    input: mpsc::Sender<Input>,
    motion: watch::Sender<Option<(u32, u32)>>,
    /// Ends the view, saying why.
    cut: Option<oneshot::Sender<Cut>>,
}

/// Why this side ended a view.
#[derive(Debug, PartialEq, Eq)]
enum Cut {
    /// The desktop went out of view: it opens again when shown.
    Hidden,
    /// The host did not take the input in time: the view dropped.
    Overflowed,
}

/// A desktop as this screen shows it: the views it opens one after
/// another, as it is shown and hidden or a view drops, share it. The
/// screen component and its view widget share it.
pub(crate) struct Live {
    viewing: Option<Viewing>,
    pub(crate) picture: Option<Picture>,
    /// What went wrong with the view, over the picture.
    pub(crate) error: Option<String>,
    /// The keys the app holds from this view.
    pub(crate) held: keys::Held,
    /// A picture held still to draw on, instead of the live one.
    pub(crate) drawing: Option<draw::Drawing>,
    /// `ctrl-shift-v` asked for the clipboard: the paste answering it is
    /// typed into the app.
    pub(crate) paste: Option<ClipboardRequest>,
}

impl Live {
    pub(crate) fn new() -> Self {
        Self {
            viewing: None,
            picture: None,
            error: None,
            held: keys::Held::default(),
            drawing: None,
            paste: None,
        }
    }

    /// Types `text` into the app, which is let go of every key first:
    /// the user's `ctrl-shift` would make chords of it.
    pub(crate) fn type_text(&mut self, text: String) {
        self.release_all();
        self.send(Input::Text(text));
    }

    /// A view opened, whose input goes to `input` and the pointer to
    /// `motion`; the receiver hears when the view should end.
    fn open(
        &mut self,
        input: mpsc::Sender<Input>,
        motion: watch::Sender<Option<(u32, u32)>>,
    ) -> oneshot::Receiver<Cut> {
        let (cut, ended) = oneshot::channel();
        self.viewing = Some(Viewing {
            input,
            motion,
            cut: Some(cut),
        });
        self.error = None;
        ended
    }

    /// Ends the view open, if one is.
    fn cut(&mut self, why: Cut) {
        if let Some(cut) = self.viewing.as_mut().and_then(|viewing| viewing.cut.take()) {
            let _ = cut.send(why);
        }
    }

    /// Why the app cannot take the keys now: no view is open, so what is
    /// typed would go nowhere, and what followed it would reach the app
    /// once one opens.
    pub(crate) fn unreachable(&self) -> Option<String> {
        match &self.viewing {
            Some(_) => None,
            None => Some(self.error.clone().unwrap_or_else(|| CONNECTING.to_owned())),
        }
    }

    pub(crate) fn show(&mut self, picture: Picture) {
        self.picture = Some(picture);
    }

    pub(crate) fn send(&mut self, input: Input) {
        let Some(viewing) = &self.viewing else {
            return;
        };
        // Input the host cannot keep up with ends the view, which is
        // dialed again as any dropped one is.
        if viewing.input.try_send(input).is_err() {
            self.cut(Cut::Overflowed);
            self.error = Some(DISCONNECTED.to_owned());
        }
    }

    /// The pointer is at `position` on the app, in its pixels.
    pub(crate) fn hover(&self, position: Option<(u32, u32)>) {
        if let Some(viewing) = &self.viewing {
            viewing.motion.send_replace(position);
        }
    }

    /// Holds the picture in view still to draw on; false when there is
    /// none yet.
    pub(crate) fn draw(&mut self) -> bool {
        let Some(picture) = &self.picture else {
            return false;
        };
        if self.drawing.is_none() {
            let frozen = picture.pixels.clone();
            self.release_all();
            self.drawing = Some(draw::Drawing::new(frozen));
        }
        true
    }

    /// Lets go of every key and button the app holds from this view.
    pub(crate) fn release_all(&mut self) {
        self.held.clear();
        self.hover(None);
        self.send(Input::ReleaseAll);
    }
}

#[derive(Clone)]
enum State {
    /// Waiting for the host to be known and the first view to open.
    Dialing,
    Open {
        live: Rc<RefCell<Live>>,
        /// The widget painting it, made once.
        view: CustomWidgetAttr,
    },
    Failed(String),
}

/// The screen for `agent:<id>/desktop/<name>`.
#[allow(non_snake_case)]
pub fn DesktopScreen(props: ScreenProps) -> Element {
    let frame = use_frame();
    let address = props.address;
    let place = use_hook(|| {
        use rho_agents_client::address::{AgentAddress, Part};
        use rho_dealer::Addressed as _;
        match AgentAddress::from_address(&address) {
            Some(AgentAddress {
                agent,
                part: Part::Desktop(name),
            }) => Some((agent.encoded(), name)),
            _ => None,
        }
    });
    let Some((agent, name)) = place else {
        return rsx! { div { class: "raw-note", "{address} is not a desktop" } };
    };
    let link = use_link(frame, address.clone());
    let title = frame.title(&address);
    rsx! {
        DesktopPlace { feed: Feed::Host(link()), agent, name, title }
    }
}

/// Where a desktop's pictures come from: its host, once the host is
/// known, or (to time the view) pictures made in this process.
#[derive(Clone)]
pub enum Feed {
    Host(Option<LinkHandle>),
    Made(Rc<RefCell<Option<futures::channel::mpsc::Receiver<Picture>>>>),
}

/// Compared by whether the host is known, as [`LinkHandle`] is: the
/// view dials once it is, and pictures made here are taken once.
impl PartialEq for Feed {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Host(link), Self::Host(other)) => link == other,
            (Self::Made(_), Self::Made(_)) => true,
            (Self::Host(_), Self::Made(_)) | (Self::Made(_), Self::Host(_)) => false,
        }
    }
}

/// Desktop `name` of `agent` (its encoded id), from `feed`. `title` is
/// what the agents system calls the place.
#[component]
pub fn DesktopPlace(feed: Feed, agent: String, name: String, title: Option<String>) -> Element {
    let frame = use_frame();
    let mut state = use_signal(|| State::Dialing);
    // Bumped whenever the picture changes: the view paints again.
    let generation = use_signal(|| 0u64);
    let mode = use_here().mode;
    let heading = title.unwrap_or_else(|| format!("{agent} · desktop {name}"));
    // The clipboard, for a drawing's picture.
    let shell = use_hook(try_consume_context::<Arc<dyn ShellProvider>>);

    let here = use_screen({
        let heading = heading.clone();
        let shell = shell.clone();
        move || {
            Behaviour::new()
                .live()
                .keys(move |event, keys_mode| {
                    let State::Open { live, .. } = &*state.peek() else {
                        return Keyed::Passed;
                    };
                    let key = event.key();
                    match keys_mode {
                        // The physical `escape`: the `escape` the window
                        // never passes on. Every other key the window
                        // leaves reaches the view, which sends it.
                        Mode::Insert => {
                            // `ctrl-shift-v` types the window's clipboard
                            // into the app (the view takes the answer).
                            if crate::terminal::keys::is_paste(&key, event.modifiers()) {
                                live.borrow_mut().paste = shell
                                    .as_ref()
                                    .and_then(|shell| shell.request_clipboard().ok());
                                return Keyed::Handled;
                            }
                            if key != Key::Named(rho_gui_frame::keys::os::PHYSICAL_ESCAPE) {
                                return Keyed::Passed;
                            }
                            let mut live = live.borrow_mut();
                            for pressed in [true, false] {
                                live.send(Input::Physical {
                                    code: keys::ESCAPE,
                                    pressed,
                                });
                            }
                            Keyed::Handled
                        }
                        // Only a thread's mock types in `MOCK`.
                        Mode::Mock => Keyed::Passed,
                        Mode::Normal => {
                            let plain = !event.modifiers().ctrl() && !event.modifiers().alt();
                            let ctrl = event.modifiers().ctrl() && !event.modifiers().alt();
                            let character = |c: &str| key == Key::Character(c.into());
                            let drawing = live.borrow().drawing.is_some();
                            let escape = key == Key::Named(NamedKey::Escape);
                            if plain && character("i") {
                                type_again(frame, &live.borrow(), mode);
                                return Keyed::Handled;
                            }
                            // Drawing, `escape` lets the picture go live
                            // again, and the keys stay the window's.
                            if drawing && ((ctrl && character("g")) || escape) {
                                live.borrow_mut().drawing = None;
                                repaint(generation);
                                return Keyed::Handled;
                            }
                            if !drawing || !plain {
                                return Keyed::Passed;
                            }
                            let live_rc = live.clone();
                            let mut live = live.borrow_mut();
                            let Some(drawing) = live.drawing.as_mut() else {
                                return Keyed::Passed;
                            };
                            if character("u") {
                                drawing.undo();
                            } else if character("y") {
                                drop(live);
                                copy(frame, live_rc.clone(), shell.clone(), generation);
                                return Keyed::Handled;
                            } else {
                                return Keyed::Passed;
                            }
                            repaint(generation);
                            Keyed::Handled
                        }
                    }
                })
                .commands(move || {
                    let State::Open { live, .. } = &*state.peek() else {
                        return Vec::new();
                    };
                    let drawing = live.borrow().drawing.is_some();
                    let draw = live.clone();
                    vec![
                        // Already drawing, it stays drawing.
                        Command::new(&DRAW_ON_DESKTOP, move |frame, _, _| {
                            if draw.borrow_mut().draw() {
                                let mut mode = mode;
                                mode.set(Mode::Normal);
                                repaint(generation);
                            } else {
                                frame.echo("nothing on the desktop to draw on yet");
                            }
                        })
                        .target(Target::Here(heading.clone()))
                        .here(),
                        Command::new(&BACK_TO_LIVE, {
                            let live = live.clone();
                            move |frame, _, _| type_again(frame, &live.borrow(), mode)
                        })
                        .target(Target::Here(match drawing {
                            true => format!("{heading} · drawing"),
                            false => heading.clone(),
                        }))
                        .here(),
                    ]
                })
        }
    });

    // A view is open only while the desktop is in view: dialed when it
    // is shown and the host is known, again whenever the host comes back
    // and after a drop it waited out, and cut when it is hidden.
    // Unmounting drops it.
    let dialing = use_hook(|| Rc::new(Cell::new(false)));
    let mut redial = use_signal(|| 0u64);
    let wait = use_hook(|| Rc::new(Cell::new(REDIAL_FIRST)));
    let (to, desktop) = (agent.clone(), name.clone());
    use_effect(use_reactive!(|feed| {
        let shown = here.shown();
        redial();
        let link = match feed {
            Feed::Host(link) => link,
            Feed::Made(pictures) => {
                if let Some(pictures) = pictures.borrow_mut().take() {
                    spawn(made(pictures, state, generation, mode));
                }
                return;
            }
        };
        if !shown {
            if let State::Open { live, .. } = &*state.peek() {
                live.borrow_mut().cut(Cut::Hidden);
            }
            return;
        }
        let Some(LinkHandle(link)) = link else {
            return;
        };
        if dialing.replace(true) {
            return;
        }
        let dial = viewer::open(&link, to.clone(), desktop.clone());
        let runtime = frame.runtime();
        let (dialing, wait) = (dialing.clone(), wait.clone());
        spawn(async move {
            let ended = match dial.await {
                Ok(viewer) => attached(viewer, state, generation, mode, runtime.clone()).await,
                Err(error) => {
                    let open = match &*state.peek() {
                        State::Open { live, .. } => Some(live.clone()),
                        State::Dialing | State::Failed(_) => None,
                    };
                    match open {
                        Some(live) => {
                            live.borrow_mut().error = Some(format!("{error:#}"));
                            repaint(generation);
                        }
                        None => state.set(State::Failed(format!("{error:#}"))),
                    }
                    Ended::Dropped { shown: false }
                }
            };
            dialing.set(false);
            // Cut, it is looked at again at once: the desktop may have
            // been shown again while the view closed.
            if let Ended::Dropped { shown } = ended {
                // Nothing reaches the app now: the keys are the window's
                // again, so none typed meanwhile, nor after the view opens
                // again, reach it until the user gives it them.
                let mut mode = mode;
                mode.set(Mode::Normal);
                if shown {
                    wait.set(REDIAL_FIRST);
                }
                let waited = wait.get();
                wait.set((waited * 2).min(REDIAL_MOST));
                let _ = runtime.spawn(tokio::time::sleep(waited)).await;
            }
            redial += 1;
        });
    }));

    // Live again, a drawing is dropped.
    use_effect(move || {
        if mode() == Mode::Insert
            && let State::Open { live, .. } = &*state.peek()
            && live.borrow_mut().drawing.take().is_some()
        {
            repaint(generation);
        }
    });
    // Escaped, the app holds no key of the user's: everything held is let
    // go, as a key released in `NOR` never reaches it.
    use_effect(move || {
        if mode() == Mode::Normal
            && let State::Open { live, .. } = &*state.peek()
        {
            live.borrow_mut().release_all();
        }
    });
    // Live, the keys come from the view: the frame's root hears them as
    // they bubble, and the view hears what the frame leaves.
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

    let body = match &*state.read() {
        State::Dialing => rsx! {
            div { class: "raw-note", "connecting to {heading}…" }
        },
        State::Failed(error) => rsx! {
            div { class: "raw-note", "{heading}: {error}" }
        },
        State::Open { live, view } => {
            let error = live.borrow().error.clone();
            let drawing = live.borrow().drawing.as_ref().map(|drawing| drawing.copied);
            rsx! {
                object {
                    class: "raw-guest",
                    tabindex: 0,
                    onmounted: move |event: MountedEvent| guest.set(Some(event.data())),
                    "data": view.clone(),
                    "data-generation": "{generation}",
                }
                if let Some(error) = error {
                    div { class: "raw-error", "{error}" }
                }
                if let Some(copied) = drawing {
                    div { class: "raw-drawing",
                        span { class: "raw-drawing-mode", "DRAW" }
                        span { "u undo" }
                        span { "y copy" }
                        span { "esc stop drawing" }
                        if copied {
                            span { "Annotation copied" }
                        }
                    }
                }
            }
        }
    };
    rsx! {
        div { class: "raw",
            Heading { title: heading }
            div { class: "raw-surface", {body} }
        }
    }
}

/// `i`, a click on the app, or `back to live`: the app takes the keys
/// (`INS`) while a view is open; with none, the screen stays in `NOR` and
/// the echo says why.
fn type_again(frame: rho_gui_frame::Frame, live: &Live, mut mode: Signal<Mode>) {
    match live.unreachable() {
        Some(why) => frame.echo(why),
        None => mode.set(Mode::Insert),
    }
}

/// How a view ended.
enum Ended {
    /// The screen cut it, hidden: it opens again when shown.
    Cut,
    /// It dropped, or never opened; `shown` once it showed a picture.
    Dropped { shown: bool },
}

/// Shows an opened desktop and takes in each picture the viewer decodes,
/// newest first, until the view ends. Opened again, it shows on the
/// screen and widget it had.
async fn attached(
    viewer: Viewer,
    mut state: Signal<State>,
    generation: Signal<u64>,
    mode: Signal<Mode>,
    runtime: tokio::runtime::Handle,
) -> Ended {
    let mut images = viewer.images.clone();
    let mut errors = viewer.errors.clone();
    let open = match &*state.peek() {
        State::Open { live, .. } => Some(live.clone()),
        State::Dialing | State::Failed(_) => None,
    };
    let live = match open {
        Some(live) => live,
        None => {
            let live = Rc::new(RefCell::new(Live::new()));
            let view = CustomWidgetAttr::new(view::View::new(live.clone(), generation, mode));
            state.set(State::Open {
                live: live.clone(),
                view,
            });
            live
        }
    };
    let mut ended = live
        .borrow_mut()
        .open(viewer.input.clone(), viewer.motion.clone());
    repaint(generation);
    let mut shown: Option<FrameId> = None;
    let cut = loop {
        let changed = {
            let image = std::pin::pin!(images.changed());
            let error = std::pin::pin!(errors.changed());
            let changed = futures::future::select(image, error);
            match futures::future::select(changed, &mut ended).await {
                futures::future::Either::Left((futures::future::Either::Left((changed, _)), _))
                | futures::future::Either::Left((
                    futures::future::Either::Right((changed, _)),
                    _,
                )) => changed.is_ok(),
                // Input overflowed: the view dropped.
                futures::future::Either::Right((Ok(Cut::Overflowed), _)) => break false,
                // Cut: dropping the viewer ends its task.
                futures::future::Either::Right(_) => break true,
            }
        };
        if !changed {
            break false;
        }
        let image = images.borrow_and_update().clone();
        let error = errors.borrow_and_update().clone();
        live.borrow_mut().error = error;
        if let Some(image) = image.filter(|image| shown != Some(image.id)) {
            shown = Some(image.id);
            // Pictures that arrive meanwhile wait in the viewer, which
            // keeps only the newest.
            let converted = runtime
                .spawn_blocking(move || {
                    let presented = image.clone();
                    Picture::convert(&image.planes, image.id, move || presented.presented())
                })
                .await;
            match converted {
                Ok(Ok(picture)) => live.borrow_mut().show(picture),
                Ok(Err(error)) => live.borrow_mut().error = Some(format!("{error:#}")),
                Err(_) => break false,
            }
        }
        repaint(generation);
    };
    drop(viewer);
    {
        let mut live = live.borrow_mut();
        live.viewing = None;
        if !cut && live.error.is_none() {
            live.error = Some(DISCONNECTED.to_owned());
        }
    }
    repaint(generation);
    match cut {
        true => Ended::Cut,
        false => Ended::Dropped {
            shown: shown.is_some(),
        },
    }
}

/// Puts the picture with its lines on the clipboard, as a PNG; the
/// bottom line then says so.
fn copy(
    frame: rho_gui_frame::Frame,
    live: Rc<RefCell<Live>>,
    shell: Option<Arc<dyn ShellProvider>>,
    generation: Signal<u64>,
) {
    let Some((pixels, size)) = live.borrow().drawing.as_ref().map(|drawing| {
        (
            drawing.burnt(),
            (drawing.frozen.width, drawing.frozen.height),
        )
    }) else {
        return;
    };
    let runtime = frame.runtime();
    spawn(async move {
        let png = runtime
            .spawn_blocking(move || draw::png(&pixels, size))
            .await;
        let copied = match png {
            Ok(Ok(png)) => shell
                .as_ref()
                .is_some_and(|shell| shell.set_clipboard_data("image/png", png).is_ok()),
            Ok(Err(error)) => {
                frame.echo(format!("copy: {error:#}"));
                return;
            }
            Err(_) => return,
        };
        if !copied {
            frame.echo("this window cannot copy a picture");
            return;
        }
        if let Some(drawing) = &mut live.borrow_mut().drawing {
            drawing.copied = true;
        }
        repaint(generation);
    });
}

/// Shows pictures made in this process; what the app would hear goes
/// nowhere.
async fn made(
    mut pictures: futures::channel::mpsc::Receiver<Picture>,
    mut state: Signal<State>,
    generation: Signal<u64>,
    mode: Signal<Mode>,
) {
    let (input, mut heard) = mpsc::channel(256);
    let (motion, _) = watch::channel(None);
    let live = Rc::new(RefCell::new(Live::new()));
    let _ended = live.borrow_mut().open(input, motion);
    let view = CustomWidgetAttr::new(view::View::new(live.clone(), generation, mode));
    state.set(State::Open {
        live: live.clone(),
        view,
    });
    loop {
        tokio::select! {
            picture = futures::StreamExt::next(&mut pictures) => match picture {
                Some(picture) => live.borrow_mut().show(picture),
                None => return,
            },
            _ = heard.recv() => continue,
        }
        repaint(generation);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Input the host does not take in time ends the view, which says
    /// `desktop disconnected` as a dropped one does, not why.
    #[test]
    fn input_that_overflows_ends_the_view_as_disconnected() {
        let mut live = Live::new();
        assert_eq!(
            live.unreachable().as_deref(),
            Some("desktop connecting"),
            "no view yet takes no keys"
        );
        let (input, _held) = mpsc::channel(1);
        let (motion, _) = watch::channel(None);
        let mut ended = live.open(input, motion);
        assert_eq!(live.unreachable(), None, "a view takes the keys");
        live.send(Input::ReleaseAll);
        assert_eq!(live.error, None, "taken");
        live.send(Input::ReleaseAll);
        assert_eq!(live.error.as_deref(), Some("desktop disconnected"));
        assert_eq!(
            ended.try_recv(),
            Ok(Some(Cut::Overflowed)),
            "the view drops"
        );
    }
}
