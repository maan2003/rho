//! A workset's desktop as a raw place (`agents.Desktop`): the live
//! picture of a Wayland desktop the host runs, fitted into the window
//! below the top row, with the user's keys, clicks and wheel sent back.
//!
//! It opens live (`INS`): every key the frame passes goes to the app by
//! its physical position ([`keys`]), and the physical `escape` reaches the
//! app as its `escape`. In `NOR` the window's keys work, the app goes on
//! live but hears no keys, and `i` gives it the keys again; a click on
//! the app does too.
//!
//! The picture comes over the host's media transport, so only a host
//! reached over the network shows one. The screen dials when it mounts
//! and drops the view when the frame lets the place go.

mod draw;
mod keys;
mod view;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use blitz_traits::shell::ShellProvider;
use dioxus_native::CustomWidgetAttr;
use dioxus_native::prelude::*;
use futures::channel::oneshot;
use keyboard_types::NamedKey;
use rho_desktop_client::viewer::{self, Viewer};
use rho_desktop_media::codec::RetainedFrame;
use rho_desktop_proto::{FrameId, Input};
use rho_gui_frame::{
    Behaviour, CardHere, Command, Keyed, Mode, ScreenProps, Spelling, Target, use_frame, use_here,
    use_screen,
};
use tokio::sync::{mpsc, watch};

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

/// Every command the raw system spells, for a test that ranks all systems'
/// together.
pub static SPELLINGS: &[&Spelling] = &[&DRAW_ON_DESKTOP, &BACK_TO_LIVE];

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

/// A desktop being viewed: what it shows and the way back to the app.
/// The screen component and its view widget share it.
pub(crate) struct Live {
    input: mpsc::Sender<Input>,
    motion: watch::Sender<Option<(u32, u32)>>,
    /// Ends the view, when the app can no longer be reached.
    cut: Option<oneshot::Sender<()>>,
    pub(crate) picture: Option<Picture>,
    /// What went wrong with the view, over the picture.
    pub(crate) error: Option<String>,
    /// The keys the app holds from this view.
    pub(crate) held: keys::Held,
    /// A picture held still to draw on, instead of the live one.
    pub(crate) drawing: Option<draw::Drawing>,
}

impl Live {
    /// A view whose input goes to `input`, and the pointer to `motion`;
    /// the receiver hears when the view should end.
    pub(crate) fn new(
        input: mpsc::Sender<Input>,
        motion: watch::Sender<Option<(u32, u32)>>,
    ) -> (Self, oneshot::Receiver<()>) {
        let (cut, ended) = oneshot::channel();
        let live = Self {
            input,
            motion,
            cut: Some(cut),
            picture: None,
            error: None,
            held: keys::Held::default(),
            drawing: None,
        };
        (live, ended)
    }

    pub(crate) fn show(&mut self, picture: Picture) {
        self.picture = Some(picture);
    }

    pub(crate) fn send(&mut self, input: Input) {
        if self.input.try_send(input).is_err() {
            if let Some(cut) = self.cut.take() {
                let _ = cut.send(());
            }
            self.error = Some("Viewer disconnected because input could not be delivered".into());
        }
    }

    /// The pointer is at `position` on the app, in its pixels.
    pub(crate) fn hover(&self, position: Option<(u32, u32)>) {
        self.motion.send_replace(position);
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
    /// Waiting for the host to be known and the view to open.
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

/// Compared by nothing, as [`LinkHandle`]: the feed is taken once.
impl PartialEq for Feed {
    fn eq(&self, _: &Self) -> bool {
        true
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
    let mut mode = use_here().mode;
    let heading = title.unwrap_or_else(|| format!("{agent} · desktop {name}"));
    // The clipboard, for a drawing's picture.
    let shell = use_hook(|| try_consume_context::<Arc<dyn ShellProvider>>());

    let here = use_screen({
        let heading = heading.clone();
        let shell = shell.clone();
        move || {
            Behaviour::new()
                .card(|| CardHere::Inspected)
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
                        Mode::Normal => {
                            let plain = !event.modifiers().ctrl() && !event.modifiers().alt();
                            let ctrl = event.modifiers().ctrl() && !event.modifiers().alt();
                            let character = |c: &str| key == Key::Character(c.into());
                            let drawing = live.borrow().drawing.is_some();
                            let escape = key == Key::Named(NamedKey::Escape);
                            if (plain && character("i"))
                                || (drawing && ((ctrl && character("g")) || escape))
                            {
                                let mut mode = mode;
                                mode.set(Mode::Insert);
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
                        Command::new(&BACK_TO_LIVE, move |_, _, _| {
                            let mut mode = mode;
                            mode.set(Mode::Insert);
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

    // Dial once, when the host is known; unmounting drops the view.
    let dialed = use_hook(|| Rc::new(std::cell::Cell::new(false)));
    match &feed {
        Feed::Host(Some(LinkHandle(link))) if !dialed.replace(true) => {
            let dial = viewer::open(link, agent.clone(), name.clone());
            let runtime = frame.runtime();
            spawn(async move {
                match dial.await {
                    Ok(viewer) => attached(viewer, state, generation, mode, runtime).await,
                    Err(error) => state.set(State::Failed(format!("{error:#}"))),
                }
            });
        }
        Feed::Made(pictures) if !dialed.replace(true) => {
            let pictures = pictures.borrow_mut().take().expect("a feed is taken once");
            spawn(made(pictures, state, generation, mode));
        }
        Feed::Host(_) | Feed::Made(_) => {}
    }

    // An explicit open is to use the app: live once the view is open.
    let open = use_memo(move || matches!(*state.read(), State::Open { .. }));
    use_effect(move || {
        if here.shown() && open() {
            mode.set(Mode::Insert);
        }
    });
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
            div { class: "raw-note", "connecting to desktop {name} of {agent}…" }
        },
        State::Failed(error) => rsx! {
            div { class: "raw-note", "desktop {name} of {agent}: {error}" }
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
                        span { "esc live" }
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
            div { class: "raw-title", "{heading}" }
            div { class: "raw-surface", {body} }
        }
    }
}

/// Shows an opened desktop and takes in each picture the viewer decodes,
/// newest first, until the view ends.
async fn attached(
    viewer: Viewer,
    mut state: Signal<State>,
    generation: Signal<u64>,
    mode: Signal<Mode>,
    runtime: tokio::runtime::Handle,
) {
    let mut images = viewer.images.clone();
    let mut errors = viewer.errors.clone();
    let (live, mut ended) = Live::new(viewer.input.clone(), viewer.motion.clone());
    let live = Rc::new(RefCell::new(live));
    let view = CustomWidgetAttr::new(view::View::new(live.clone(), generation, mode));
    state.set(State::Open {
        live: live.clone(),
        view,
    });
    let mut shown: Option<FrameId> = None;
    loop {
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
                // Cut: dropping the viewer ends its task.
                futures::future::Either::Right(_) => false,
            }
        };
        if !changed {
            break;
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
                Err(_) => break,
            }
        }
        repaint(generation);
    }
    drop(viewer);
    repaint(generation);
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
    let (live, _ended) = Live::new(input, motion);
    let live = Rc::new(RefCell::new(live));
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
