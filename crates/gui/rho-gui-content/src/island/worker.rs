//! An island's document on a thread of its own.
//!
//! The window never runs island code. It sends the worker what happened
//! (a resize, an input event, a picked target) and draws the last
//! [`IslandFrame`] the worker sent back. A watchdog stops the island when
//! one job of the worker (running the island's scripts, handling an event,
//! running due timers) takes longer than [`ISLAND_TIME_LIMIT`]: it sets the
//! script engine's interrupt flag, so the script throws at its next loop
//! iteration or call and the worker ends. A worker that panics ends the
//! island with [`FAILED`]. The worker ends as soon as the window lets go of
//! the island's [`IslandControl`], and its document and script engine with
//! it.

use std::collections::VecDeque;
use std::panic::AssertUnwindSafe;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, Weak};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use anyrender::Scene;
use blitz_dom::{Document as _, DocumentConfig};
use blitz_traits::events::UiEvent;
use blitz_traits::shell::Viewport;
use blitz_vibey_script::ScriptDocument;
use futures::channel::mpsc::{TryRecvError, UnboundedReceiver, UnboundedSender, unbounded};
use futures::{Stream, StreamExt as _};
use rho_chat::protocol::MockCause;

use super::{
    IslandLook, IslandTarget, MockBlock, MockPayload, TargetAction, activate_target,
    focused_target, island_document, island_targets,
};
use crate::images::Images;

/// The longest one job of an island's worker may take before the island is
/// stopped.
pub const ISLAND_TIME_LIMIT: Duration = Duration::from_secs(2);

/// How many events an island may send at once, and how many a second after
/// that (`chat.Mock`: a runaway island cannot flood its agent). Past that,
/// the worker keeps the newest event to send when the rate allows and drops
/// the older ones, so a slider dragged fast still reports where it stopped.
pub const TALK_BURST: u32 = 16;
pub const TALK_PER_SECOND: u32 = 4;

/// How often the watchdog looks at a busy worker.
const WATCH_INTERVAL: Duration = Duration::from_millis(50);

/// What the island looked like after the worker's last job.
#[derive(Clone)]
pub struct IslandFrame {
    /// Counts frames; [`IslandControl::activate`] names the frame whose
    /// targets it means.
    pub generation: u64,
    /// The island painted at the size it was last given, in device px:
    /// shared, so the window draws it on every paint without copying it.
    pub scene: Arc<Scene>,
    /// The island's content height in CSS px: how tall its element is,
    /// unless it fills a box ([`IslandControl::resize`]).
    pub height: f32,
    pub targets: Vec<IslandTarget>,
    /// The control that holds the island's focus, by what activating it
    /// does: a field types, anything else is pressed.
    pub focused: Option<TargetAction>,
    /// The reader pressed in the island since the window took the last
    /// frame.
    pub pressed: bool,
}

/// What the worker and the watchdog tell the window.
pub enum IslandUpdate {
    /// The newest frame. One the window had not taken yet when the worker
    /// drew the next is never sent: a script that redraws without pause
    /// cannot queue frames faster than the window takes them.
    Frame(IslandFrame),
    /// The island's script sent this to its agent (`rho.send`).
    Said(MockPayload, MockCause),
    /// The island is gone; the reason reads as a sentence.
    Stopped(String),
}

/// What goes down the channel: a frame stays in [`Latest`] until taken.
enum Sent {
    Frame,
    Said(MockPayload, MockCause),
    Stopped(String),
}

/// The newest frame the window has not taken.
type Latest = Arc<Mutex<Option<IslandFrame>>>;

/// The window's side of what an island tells it, in order; it ends when
/// the worker and its watchdog have.
pub struct IslandUpdates {
    sent: UnboundedReceiver<Sent>,
    latest: Latest,
}

impl IslandUpdates {
    /// `sent` as the window reads it; `None` for a frame already taken.
    fn read(&self, sent: Sent) -> Option<IslandUpdate> {
        Some(match sent {
            Sent::Frame => IslandUpdate::Frame(self.latest.lock().expect("poison").take()?),
            Sent::Said(payload, cause) => IslandUpdate::Said(payload, cause),
            Sent::Stopped(reason) => IslandUpdate::Stopped(reason),
        })
    }

    /// The next update if one is waiting, without waiting for one.
    pub fn try_recv(&mut self) -> Result<IslandUpdate, TryRecvError> {
        loop {
            let sent = self.sent.try_recv()?;
            if let Some(update) = self.read(sent) {
                return Ok(update);
            }
        }
    }
}

impl Stream for IslandUpdates {
    type Item = IslandUpdate;

    fn poll_next(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            let Some(sent) = std::task::ready!(self.sent.poll_next_unpin(context)) else {
                return Poll::Ready(None);
            };
            if let Some(update) = self.read(sent) {
                return Poll::Ready(Some(update));
            }
        }
    }
}

/// The worker's and the watchdog's side of the channel.
#[derive(Clone)]
struct Updates {
    sent: UnboundedSender<Sent>,
    latest: Latest,
}

impl Updates {
    fn new() -> (Self, IslandUpdates) {
        let (sent, receiver) = unbounded();
        let latest = Latest::default();
        (
            Self {
                sent,
                latest: latest.clone(),
            },
            IslandUpdates {
                sent: receiver,
                latest,
            },
        )
    }

    fn send(&self, sent: Sent) -> bool {
        self.sent.unbounded_send(sent).is_ok()
    }

    /// Puts `frame` in place of any the window has not taken, keeping a
    /// press that one held. False once the window has gone.
    fn frame(&self, mut frame: IslandFrame) -> bool {
        let waiting = {
            let mut latest = self.latest.lock().expect("poison");
            let waiting = latest.take();
            frame.pressed |= waiting.as_ref().is_some_and(|waiting| waiting.pressed);
            *latest = Some(frame);
            waiting.is_some()
        };
        match waiting {
            // Its notice is already on its way.
            true => !self.sent.is_closed(),
            false => self.send(Sent::Frame),
        }
    }
}

enum Request {
    /// The element's size and scale changed.
    Resize {
        width: u32,
        fills: Option<u32>,
        scale: f32,
    },
    Event(UiEvent),
    Activate {
        generation: u64,
        index: usize,
    },
    /// The reader leaves the island: nothing in it holds the focus.
    Blur,
    /// Presses the control that holds the focus.
    Press,
    /// An image the document asked for arrived: it takes it in as it lays
    /// out again.
    Loaded,
}

/// The window's side of a running island: where it sends what happened.
/// The island runs while this is held; dropping it ends the worker.
pub struct IslandControl {
    /// The one strong hold on the channel: the document's net holds it
    /// weakly, to say an image arrived ([`Request::Loaded`]), so dropping
    /// this ends the worker.
    requests: Arc<mpsc::Sender<Request>>,
}

impl IslandControl {
    /// The island's element is now `width` device px wide at `scale`. An
    /// island that `fills` a box that many device px high is laid out in
    /// it, as a window is (`vh` is its height), scrolls itself with the
    /// wheel, and is painted that high; otherwise it is as tall as its
    /// content.
    pub fn resize(&self, width: u32, fills: Option<u32>, scale: f32) {
        let _ = self.requests.send(Request::Resize {
            width,
            fills,
            scale,
        });
    }

    /// An input event on the island's element, in its coordinates.
    pub fn event(&self, event: UiEvent) {
        let _ = self.requests.send(Request::Event(event));
    }

    /// Activates target `index` of frame `generation`; ignored when the
    /// island has drawn a newer frame since, whose targets may differ.
    pub fn activate(&self, generation: u64, index: usize) {
        let _ = self.requests.send(Request::Activate { generation, index });
    }

    /// The reader left the island, so nothing in it holds the focus: no
    /// focus ring stays drawn there, and its scripts see the blur, as in a
    /// frame a browser's window stopped focusing.
    pub fn blur(&self) {
        let _ = self.requests.send(Request::Blur);
    }

    /// Presses the control that holds the island's focus, as a click on
    /// it would; nothing when none does.
    pub fn press(&self) {
        let _ = self.requests.send(Request::Press);
    }
}

/// `event` with its page coordinates on the scrolled page. The window
/// places it on the island's box, which a filling island scrolls inside
/// ([`IslandControl::resize`]), so its client point is on the box and only
/// the worker knows how far the page under it has scrolled.
fn on_page(mut event: UiEvent, scroll: blitz_dom::Point<f64>) -> UiEvent {
    let coords = match &mut event {
        UiEvent::PointerMove(event)
        | UiEvent::PointerUp(event)
        | UiEvent::PointerDown(event)
        | UiEvent::PointerCancel(event)
        | UiEvent::PointerLeave(event) => &mut event.coords,
        UiEvent::DragOver(event) | UiEvent::DragLeave(event) | UiEvent::Drop(event) => {
            &mut event.coords
        }
        _ => return event,
    };
    coords.page_x = coords.client_x + scroll.x as f32;
    coords.page_y = coords.client_y + scroll.y as f32;
    event
}

/// Starts `block` on a worker thread. `viewport` is the first size (the
/// element's width; the window's height, which `vh` units refer to) and
/// `look` the window's fonts and the look the document starts from. Its
/// `<img>`s draw from `images` ([`MockBlock::images`]).
pub fn spawn_island(
    block: MockBlock,
    viewport: Viewport,
    look: IslandLook,
    images: Images,
) -> (IslandControl, IslandUpdates) {
    let (control, updates, _) = spawn_watched(block, viewport, look, images);
    (control, updates)
}

/// [`spawn_island`], and what the worker holds while it runs: it can no
/// longer be upgraded once the worker has ended.
fn spawn_watched(
    block: MockBlock,
    viewport: Viewport,
    look: IslandLook,
    images: Images,
) -> (IslandControl, IslandUpdates, Weak<Busy>) {
    let (requests, incoming) = mpsc::channel();
    let requests = Arc::new(requests);
    let wake = Arc::downgrade(&requests);
    let loaded = move || {
        if let Some(requests) = wake.upgrade() {
            let _ = requests.send(Request::Loaded);
        }
    };
    let (updates, receiver) = Updates::new();
    let busy = Arc::new(Busy::new());

    let watched = Arc::downgrade(&busy);
    let watchdog_updates = updates.clone();
    std::thread::Builder::new()
        .name("rho-island-watchdog".into())
        .spawn({
            let watched = watched.clone();
            move || watch(watched, watchdog_updates)
        })
        .expect("the OS starts a thread");

    std::thread::Builder::new()
        .name("rho-island".into())
        // Layout and the script engine recurse; give them a main thread's
        // stack.
        .stack_size(8 << 20)
        .spawn(move || {
            run_caught(updates, move |updates| {
                run(
                    block, viewport, look, images, loaded, incoming, updates, busy,
                )
            })
        })
        .expect("the OS starts a thread");

    (IslandControl { requests }, receiver, watched)
}

/// When the worker's current job started, as ms since `epoch`, or
/// `IDLE`. `stopped` is set once the watchdog gives up on the worker; it
/// is the script engine's interrupt flag too, so setting it stops the
/// script running.
struct Busy {
    epoch: Instant,
    since: AtomicU64,
    stopped: Arc<AtomicBool>,
}

const IDLE: u64 = u64::MAX;

impl Busy {
    fn new() -> Self {
        Self {
            epoch: Instant::now(),
            since: AtomicU64::new(IDLE),
            stopped: Arc::default(),
        }
    }

    fn start(&self) {
        let now = self.epoch.elapsed().as_millis() as u64;
        self.since.store(now, Ordering::SeqCst);
    }

    fn finish(&self) {
        self.since.store(IDLE, Ordering::SeqCst);
    }

    fn overdue(&self) -> bool {
        let since = self.since.load(Ordering::SeqCst);
        since != IDLE
            && self.epoch.elapsed().as_millis() as u64 - since
                > ISLAND_TIME_LIMIT.as_millis() as u64
    }

    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }
}

/// Ends when the worker does (the last strong `Busy` goes with it) or
/// when it stops the worker.
fn watch(busy: Weak<Busy>, updates: Updates) {
    loop {
        std::thread::sleep(WATCH_INTERVAL);
        let Some(busy) = busy.upgrade() else {
            return;
        };
        if busy.overdue() {
            busy.stopped.store(true, Ordering::SeqCst);
            updates.send(Sent::Stopped(format!(
                "mock stopped: busy for more than {} s",
                ISLAND_TIME_LIMIT.as_secs()
            )));
            updates.sent.close_channel();
            return;
        }
    }
}

struct Worker {
    document: ScriptDocument,
    width: u32,
    /// The height of the box it fills, in device px, if it fills one.
    fills: Option<u32>,
    scale: f32,
    generation: u64,
    targets: Vec<IslandTarget>,
    /// The reader pressed in the island since the last frame.
    pressed: bool,
    /// The reader pressed or typed in the island since it started: what
    /// its script sends from now on is the reader's doing
    /// ([`MockCause::Reader`]).
    acted: bool,
    /// How many events the script sent before the reader acted.
    unprompted: u32,
    talk: Talk,
    updates: Updates,
    busy: Arc<Busy>,
    /// When the document wants drawing again though no job changes it, as
    /// the window's shell would draw it: soon while something moves, such as
    /// a smooth scroll, or when a strip of columns settles.
    next_frame: Option<Instant>,
}

/// What the island says when its worker failed.
pub const FAILED: &str = "mock stopped: it failed";

/// Runs a worker; when it panics, the island says it stopped instead of
/// keeping a frame that nothing behind it answers for.
fn run_caught(updates: Updates, run: impl FnOnce(Updates)) {
    let stopped = updates.clone();
    if std::panic::catch_unwind(AssertUnwindSafe(|| run(updates))).is_err() {
        stopped.send(Sent::Stopped(FAILED.to_owned()));
    }
}

/// How many workers run now, for the tests that see one end.
#[cfg(test)]
pub(super) static RUNNING: AtomicU64 = AtomicU64::new(0);

/// Held by each test that starts workers, so that [`RUNNING`] counts only
/// its own.
#[cfg(test)]
pub(super) static ONE_TEST_AT_A_TIME: Mutex<()> = Mutex::new(());

#[allow(clippy::too_many_arguments)]
fn run(
    block: MockBlock,
    viewport: Viewport,
    look: IslandLook,
    images: Images,
    loaded: impl Fn() + Send + Sync + 'static,
    requests: mpsc::Receiver<Request>,
    updates: Updates,
    busy: Arc<Busy>,
) {
    #[cfg(test)]
    let _running = {
        struct Running;
        impl Drop for Running {
            fn drop(&mut self) {
                RUNNING.fetch_sub(1, Ordering::SeqCst);
            }
        }
        RUNNING.fetch_add(1, Ordering::SeqCst);
        Running
    };
    busy.start();
    let config = DocumentConfig {
        viewport: Some(viewport.clone()),
        ..Default::default()
    };
    // Timers are driven from here: no thread of the engine's own.
    let document = match island_document(&block, &look, images, loaded, config) {
        Ok(document) => document,
        Err(error) => {
            updates.send(Sent::Stopped(format!("mock stopped: {error}")));
            return;
        }
    };
    let mut document = document.without_timer_thread();
    document.set_interrupt_flag(Some(busy.stopped.clone()));
    document.execute_scripts();
    let mut worker = Worker {
        document,
        width: viewport.window_size.0,
        fills: None,
        scale: viewport.hidpi_scale,
        generation: 0,
        targets: Vec::new(),
        pressed: false,
        acted: false,
        unprompted: 0,
        talk: Talk::new(Instant::now()),
        updates,
        busy,
        next_frame: None,
    };
    if !worker.finish_job() {
        return;
    }

    loop {
        let timer = worker
            .document
            .next_timer_deadline()
            .into_iter()
            .chain(worker.next_frame)
            .min();
        let request = match timer.into_iter().chain(worker.talk.due()).min() {
            Some(deadline) => {
                // On native targets the engine's clock is `std::time`'s.
                let wait = deadline.saturating_duration_since(Instant::now());
                match requests.recv_timeout(wait) {
                    Ok(request) => Some(request),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
            None => match requests.recv() {
                Ok(request) => Some(request),
                Err(_) => return,
            },
        };
        // Only an event held back for the rate is due: it goes, and the
        // island is not drawn again for it.
        if request.is_none() && timer.is_none_or(|timer| timer > Instant::now()) {
            if !worker.say() {
                return;
            }
            continue;
        }
        worker.busy.start();
        if let Some(request) = request {
            worker.handle(request);
            // Whatever else is waiting goes into the same frame.
            while let Ok(request) = requests.try_recv() {
                worker.handle(request);
            }
        }
        worker.document.poll(None);
        if !worker.finish_job() {
            return;
        }
    }
}

/// How long the worker waits between frames while something moves.
const FRAME: Duration = Duration::from_millis(16);

impl Worker {
    fn handle(&mut self, request: Request) {
        match request {
            Request::Resize {
                width,
                fills,
                scale,
            } => {
                self.width = width;
                self.fills = fills;
                self.scale = scale;
                let mut doc = self.document.inner_mut();
                let mut viewport = doc.viewport_mut();
                viewport.window_size.0 = width;
                if let Some(height) = fills {
                    viewport.window_size.1 = height;
                }
                viewport.hidpi_scale = scale;
            }
            Request::Event(event) => {
                let pressed = matches!(event, UiEvent::PointerDown(_));
                self.pressed |= pressed;
                self.acted |= pressed || matches!(event, UiEvent::KeyDown(_));
                let scroll = self.document.inner().viewport_scroll();
                self.document.handle_ui_event(on_page(event, scroll));
            }
            Request::Activate { generation, index } => {
                if generation != self.generation {
                    return;
                }
                if let Some(target) = self.targets.get(index).copied() {
                    self.pressed = true;
                    self.acted = true;
                    activate_target(&mut self.document, &target);
                }
            }
            Request::Blur => self.document.inner_mut().clear_focus(),
            // The next resolve takes it in.
            Request::Loaded => {}
            Request::Press => {
                if let Some(target) = focused_target(&mut self.document)
                    && target.action == TargetAction::Click
                {
                    self.pressed = true;
                    self.acted = true;
                    activate_target(&mut self.document, &target);
                }
            }
        }
    }

    /// Lays out, paints and sends the frame, and what the script said. False
    /// when the window has gone or the watchdog stopped the island
    /// meanwhile: the worker then ends.
    fn finish_job(&mut self) -> bool {
        if self.busy.stopped() {
            return false;
        }
        let (scene, height) = {
            let mut doc = self.document.inner_mut();
            doc.resolve(0.0);
            let height = doc.root_element().final_layout().size.height;
            let device_height = self
                .fills
                .unwrap_or_else(|| (height * self.scale).ceil() as u32);
            let mut scene = Scene::new();
            blitz_paint::paint_scene(
                &mut scene,
                &mut doc,
                f64::from(self.scale),
                self.width,
                device_height,
                0,
                0,
            );
            self.next_frame = match doc.is_animating() {
                true => Some(Instant::now() + FRAME),
                false => doc.wakes_at(),
            };
            (Arc::new(scene), height)
        };
        self.targets = island_targets(&mut self.document);
        let focused = focused_target(&mut self.document).map(|target| target.action);
        let pressed = std::mem::take(&mut self.pressed);
        let sent = self.document.take_messages();
        let heard = sent
            .iter()
            .filter_map(|text| MockPayload::parse(text).ok())
            .map(|payload| {
                let cause = match self.acted {
                    true => MockCause::Reader,
                    false => {
                        let nth = self.unprompted;
                        self.unprompted += 1;
                        MockCause::Script { nth }
                    }
                };
                (payload, cause)
            });
        self.talk.hear(heard);
        self.generation += 1;
        self.busy.finish();
        if self.busy.stopped() || !self.say() {
            return false;
        }
        self.updates.frame(IslandFrame {
            generation: self.generation,
            scene,
            height,
            targets: self.targets.clone(),
            focused,
            pressed,
        })
    }

    /// Sends what the rate lets go now. False once the window has gone.
    fn say(&mut self) -> bool {
        self.talk
            .release(Instant::now())
            .into_iter()
            .all(|(payload, cause)| self.updates.send(Sent::Said(payload, cause)))
    }
}

/// What an island may still send: a bucket of [`TALK_BURST`] events that
/// fills at [`TALK_PER_SECOND`], and what the script sent that has not
/// gone yet. Of that, all the bucket holds goes, and the newest past it
/// waits for the bucket to fill; anything older is dropped.
struct Talk {
    tokens: f64,
    at: Instant,
    waiting: VecDeque<(MockPayload, MockCause)>,
}

impl Talk {
    fn new(now: Instant) -> Self {
        Self {
            tokens: f64::from(TALK_BURST),
            at: now,
            waiting: VecDeque::new(),
        }
    }

    /// What the script sent since the last job, in order.
    fn hear(&mut self, sent: impl IntoIterator<Item = (MockPayload, MockCause)>) {
        self.waiting.extend(sent);
    }

    fn refill(&mut self, now: Instant) {
        let refill = now.saturating_duration_since(self.at).as_secs_f64();
        self.tokens =
            (self.tokens + refill * f64::from(TALK_PER_SECOND)).min(f64::from(TALK_BURST));
        self.at = now;
    }

    /// The events that go now, oldest first; past what the bucket holds,
    /// the newest stays to go later and the rest are dropped.
    fn release(&mut self, now: Instant) -> Vec<(MockPayload, MockCause)> {
        self.refill(now);
        let going = (self.tokens.floor() as usize).min(self.waiting.len());
        let dropped = self.waiting.len().saturating_sub(going + 1);
        self.waiting.drain(..dropped);
        self.tokens -= going as f64;
        self.waiting.drain(..going).collect()
    }

    /// When the event waiting can go.
    fn due(&self) -> Option<Instant> {
        if self.waiting.is_empty() {
            return None;
        }
        let short = (1.0 - self.tokens).max(0.0);
        Some(self.at + Duration::from_secs_f64(short / f64::from(TALK_PER_SECOND)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(n: std::ops::Range<u32>) -> Vec<(MockPayload, MockCause)> {
        n.map(|i| {
            (
                MockPayload::parse(&i.to_string()).unwrap(),
                MockCause::Script { nth: i },
            )
        })
        .collect()
    }

    fn texts(going: &[(MockPayload, MockCause)]) -> Vec<String> {
        going
            .iter()
            .map(|(payload, _)| payload.as_str().to_owned())
            .collect()
    }

    /// A burst goes at once; past it, the newest event waits for the rate
    /// and the older ones are dropped, so the last word is the one that
    /// arrives.
    #[test]
    fn past_its_burst_an_island_drops_its_oldest_words_and_keeps_its_newest() {
        let start = Instant::now();
        let mut talk = Talk::new(start);
        talk.hear(said(0..100));
        let going = talk.release(start);
        let expected: Vec<String> = (83..99).map(|i| i.to_string()).collect();
        assert_eq!(texts(&going), expected, "the newest burst, oldest first");
        // 99 waits for a token: a quarter of a second at four a second.
        assert_eq!(talk.due(), Some(start + Duration::from_millis(250)));
        assert!(talk.release(start).is_empty());
        let later = start + Duration::from_millis(250);
        assert_eq!(texts(&talk.release(later)), ["99"]);
        assert_eq!(talk.due(), None);
        // A slider dragged with the bucket empty: each value replaces the
        // one waiting, and the last one goes when the rate allows.
        for value in 0..5 {
            talk.hear(said(value..value + 1));
            assert!(talk.release(later).is_empty());
        }
        let next = later + Duration::from_millis(250);
        assert_eq!(talk.due(), Some(next));
        assert_eq!(texts(&talk.release(next)), ["4"]);
        // A quiet minute fills the bucket to its burst, no more.
        let quiet = next + Duration::from_secs(60);
        talk.hear(said(0..100));
        assert_eq!(talk.release(quiet).len(), TALK_BURST as usize);
    }

    #[test]
    fn a_worker_that_panics_says_the_island_stopped() {
        let (updates, mut receiver) = Updates::new();
        let worker = std::thread::spawn(move || {
            run_caught(updates, |updates| {
                updates.send(Sent::Stopped("first".to_owned()));
                panic!("a bug under the island");
            })
        });
        worker.join().expect("the panic stays inside the worker");
        let reasons: Vec<String> = std::iter::from_fn(|| receiver.try_recv().ok())
            .map(|update| match update {
                IslandUpdate::Stopped(reason) => reason,
                IslandUpdate::Frame(_) | IslandUpdate::Said(..) => panic!("only stops expected"),
            })
            .collect();
        assert_eq!(reasons, ["first", FAILED]);
    }

    fn look() -> IslandLook {
        IslandLook::new(
            blitz_dom::FontContext::default(),
            "Rho Font",
            400,
            ":root {}",
        )
    }

    fn viewport() -> Viewport {
        Viewport::new(600, 800, 1.0, blitz_traits::shell::ColorScheme::Light)
    }

    /// The watchdog stops a script that no runtime limit stops, and its
    /// worker ends: its thread does not run on, so islands the reader
    /// shows again and again do not pile up.
    #[test]
    fn a_runaway_island_s_worker_ends_when_the_watchdog_stops_it() {
        let _alone = ONE_TEST_AT_A_TIME
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (_control, mut updates, worker) = spawn_watched(
            MockBlock {
                source: "function f() { for (let i = 0; i < 999999; i++) {} }\n\
                         for (;;) { f() }"
                    .into(),
                images: Default::default(),
            },
            viewport(),
            look(),
            Images::default(),
        );
        let started = Instant::now();
        let stopped = loop {
            match updates.try_recv() {
                Ok(IslandUpdate::Stopped(reason)) => break reason,
                Ok(_) | Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Closed) => panic!("closed without a reason"),
            }
            assert!(started.elapsed() < ISLAND_TIME_LIMIT * 3, "never stopped");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(stopped.contains("busy"), "{stopped}");
        let stopped_at = Instant::now();
        while worker.upgrade().is_some() {
            assert!(
                stopped_at.elapsed() < Duration::from_secs(1),
                "the worker still runs"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// A script that redraws without pause leaves the window one frame to
    /// take, the newest, however many it drew meanwhile.
    #[test]
    fn frames_the_window_has_not_taken_are_replaced_not_queued() {
        let _alone = ONE_TEST_AT_A_TIME
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (control, mut updates, worker) = spawn_watched(
            MockBlock {
                source: "export default function N() {\n\
                         const [n, setN] = useState(0);\n\
                         useEffect(() => { const t = setInterval(() => setN(n => n + 1), 0); \
                         return () => clearInterval(t) }, []);\n\
                         return <p>{n}</p>;\n}"
                    .into(),
                images: Default::default(),
            },
            viewport(),
            look(),
            Images::default(),
        );
        // The window is busy elsewhere while the island draws.
        std::thread::sleep(Duration::from_millis(500));
        let mut frames = Vec::new();
        while let Ok(update) = updates.try_recv() {
            if let IslandUpdate::Frame(frame) = update {
                frames.push(frame.generation);
            }
        }
        assert_eq!(frames.len(), 1, "{frames:?}");
        assert!(frames[0] > 5, "the newest of many: {frames:?}");
        drop(control);
        while worker.upgrade().is_some() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
