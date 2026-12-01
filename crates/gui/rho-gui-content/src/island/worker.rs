//! An island's document on a thread of its own.
//!
//! The window never runs island code. It sends the worker what happened
//! (a resize, an input event, a picked target) and draws the last
//! [`IslandFrame`] the worker sent back. A watchdog drops the island when
//! one job of the worker (running the island's scripts, handling an event,
//! running due timers) takes longer than [`ISLAND_TIME_LIMIT`]; a worker
//! that panics ends the island with [`FAILED`]. The worker ends as soon as
//! the window lets go of the island's [`IslandControl`], and its document
//! and script engine with it.

use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use anyrender::Scene;
use blitz_dom::{Document as _, DocumentConfig};
use blitz_traits::events::UiEvent;
use blitz_traits::shell::Viewport;
use blitz_vibey_script::ScriptDocument;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};

use super::{
    HtmlBlock, IslandLook, IslandTarget, MockPayload, TargetAction, activate_target,
    focused_target, island_document, island_targets,
};

/// The longest one job of an island's worker may take before the island is
/// dropped.
pub const ISLAND_TIME_LIMIT: Duration = Duration::from_secs(2);

/// How many events an island may send at once, and how many a second after
/// that (`chat.Mock`: a runaway island cannot flood its agent).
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
    /// The island's content height in CSS px: how tall its element is.
    pub height: f32,
    pub targets: Vec<IslandTarget>,
    /// The control that holds the island's focus, by what activating it
    /// does: a field types, anything else is pressed.
    pub focused: Option<TargetAction>,
    /// The reader pressed in the island (a click, a pick) during the job
    /// this frame ends.
    pub pressed: bool,
}

/// What the worker and the watchdog tell the window.
pub enum IslandUpdate {
    Frame(IslandFrame),
    /// The island's script sent this to its agent (`rho.send`).
    Said(MockPayload),
    /// The island is gone; the reason reads as a sentence.
    Stopped(String),
}

enum Request {
    /// The element's width and scale changed.
    Resize {
        width: u32,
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
}

/// The window's side of a running island: where it sends what happened.
/// The island runs while this is held; dropping it ends the worker.
pub struct IslandControl {
    requests: mpsc::Sender<Request>,
}

impl IslandControl {
    /// The island's element is now `width` device px wide at `scale`.
    pub fn resize(&self, width: u32, scale: f32) {
        let _ = self.requests.send(Request::Resize { width, scale });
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

/// Starts `block` on a worker thread. `viewport` is the first size (the
/// element's width; the window's height, which `vh` units refer to) and
/// `look` the window's fonts and the look the document starts from.
/// Updates arrive on the receiver; it ends when the worker ends.
pub fn spawn_island(
    block: HtmlBlock,
    viewport: Viewport,
    look: IslandLook,
) -> (IslandControl, UnboundedReceiver<IslandUpdate>) {
    let (requests, incoming) = mpsc::channel();
    let (updates, receiver) = unbounded();
    let busy = Arc::new(Busy::new());

    let watched = Arc::downgrade(&busy);
    let watchdog_updates = updates.clone();
    std::thread::Builder::new()
        .name("rho-island-watchdog".into())
        .spawn(move || watch(watched, watchdog_updates))
        .expect("the OS starts a thread");

    std::thread::Builder::new()
        .name("rho-island".into())
        // Layout and the script engine recurse; give them a main thread's
        // stack.
        .stack_size(8 << 20)
        .spawn(move || {
            run_caught(updates, move |updates| {
                run(block, viewport, look, incoming, updates, busy)
            })
        })
        .expect("the OS starts a thread");

    (IslandControl { requests }, receiver)
}

/// When the worker's current job started, as ms since `epoch`, or
/// `IDLE`. `stopped` is set once the watchdog gives up on the worker.
struct Busy {
    epoch: Instant,
    since: AtomicU64,
    stopped: AtomicBool,
}

const IDLE: u64 = u64::MAX;

impl Busy {
    fn new() -> Self {
        Self {
            epoch: Instant::now(),
            since: AtomicU64::new(IDLE),
            stopped: AtomicBool::new(false),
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
}

/// Ends when the worker does (the last strong `Busy` goes with it) or
/// when it gives up on the worker.
fn watch(busy: Weak<Busy>, updates: UnboundedSender<IslandUpdate>) {
    loop {
        std::thread::sleep(WATCH_INTERVAL);
        let Some(busy) = busy.upgrade() else {
            return;
        };
        if busy.overdue() {
            busy.stopped.store(true, Ordering::SeqCst);
            let _ = updates.unbounded_send(IslandUpdate::Stopped(format!(
                "mock stopped: busy for more than {} s",
                ISLAND_TIME_LIMIT.as_secs()
            )));
            updates.close_channel();
            return;
        }
    }
}

struct Worker {
    document: ScriptDocument,
    width: u32,
    scale: f32,
    generation: u64,
    targets: Vec<IslandTarget>,
    /// The reader pressed in the island since the last frame.
    pressed: bool,
    talk: Talk,
    updates: UnboundedSender<IslandUpdate>,
    busy: Arc<Busy>,
}

/// What the island says when its worker failed.
pub const FAILED: &str = "mock stopped: it failed";

/// Runs a worker; when it panics, the island says it stopped instead of
/// keeping a frame that nothing behind it answers for.
fn run_caught(
    updates: UnboundedSender<IslandUpdate>,
    run: impl FnOnce(UnboundedSender<IslandUpdate>),
) {
    let stopped = updates.clone();
    if std::panic::catch_unwind(AssertUnwindSafe(|| run(updates))).is_err() {
        let _ = stopped.unbounded_send(IslandUpdate::Stopped(FAILED.to_owned()));
    }
}

/// How many workers run now, for the tests that see one end.
#[cfg(test)]
pub(super) static RUNNING: AtomicU64 = AtomicU64::new(0);

fn run(
    block: HtmlBlock,
    viewport: Viewport,
    look: IslandLook,
    requests: mpsc::Receiver<Request>,
    updates: UnboundedSender<IslandUpdate>,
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
    let mut document = island_document(&block, &look, config).without_timer_thread();
    document.execute_scripts();
    let mut worker = Worker {
        document,
        width: viewport.window_size.0,
        scale: viewport.hidpi_scale,
        generation: 0,
        targets: Vec::new(),
        pressed: false,
        talk: Talk::new(Instant::now()),
        updates,
        busy,
    };
    if !worker.finish_job() {
        return;
    }

    loop {
        let request = match worker.document.next_timer_deadline() {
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

impl Worker {
    fn handle(&mut self, request: Request) {
        match request {
            Request::Resize { width, scale } => {
                self.width = width;
                self.scale = scale;
                let mut doc = self.document.inner_mut();
                let mut viewport = doc.viewport_mut();
                viewport.window_size.0 = width;
                viewport.hidpi_scale = scale;
            }
            Request::Event(event) => {
                self.pressed |= matches!(event, UiEvent::PointerDown(_));
                self.document.handle_ui_event(event);
            }
            Request::Activate { generation, index } => {
                if generation != self.generation {
                    return;
                }
                if let Some(target) = self.targets.get(index).copied() {
                    self.pressed = true;
                    activate_target(&mut self.document, &target);
                }
            }
            Request::Blur => self.document.inner_mut().clear_focus(),
            Request::Press => {
                if let Some(target) = focused_target(&mut self.document)
                    && target.action == TargetAction::Click
                {
                    self.pressed = true;
                    activate_target(&mut self.document, &target);
                }
            }
        }
    }

    /// Lays out, paints and sends the frame. False when the window has
    /// gone or the watchdog gave up meanwhile: the worker then ends.
    fn finish_job(&mut self) -> bool {
        let (scene, height) = {
            let mut doc = self.document.inner_mut();
            doc.resolve(0.0);
            let height = doc.root_element().final_layout().size.height;
            let device_height = (height * self.scale).ceil() as u32;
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
            (Arc::new(scene), height)
        };
        self.targets = island_targets(&mut self.document);
        let focused = focused_target(&mut self.document).map(|target| target.action);
        let pressed = std::mem::take(&mut self.pressed);
        let said = self
            .talk
            .allowed(self.document.take_messages(), Instant::now());
        self.generation += 1;
        self.busy.finish();
        if self.busy.stopped.load(Ordering::SeqCst) {
            return false;
        }
        for payload in said {
            if self
                .updates
                .unbounded_send(IslandUpdate::Said(payload))
                .is_err()
            {
                return false;
            }
        }
        let frame = IslandFrame {
            generation: self.generation,
            scene,
            height,
            targets: self.targets.clone(),
            focused,
            pressed,
        };
        self.updates
            .unbounded_send(IslandUpdate::Frame(frame))
            .is_ok()
    }
}

/// What an island may still send: a bucket of [`TALK_BURST`] events that
/// fills at [`TALK_PER_SECOND`].
struct Talk {
    tokens: f64,
    at: Instant,
}

impl Talk {
    fn new(now: Instant) -> Self {
        Self {
            tokens: f64::from(TALK_BURST),
            at: now,
        }
    }

    /// Of what the script sent since the last job, in order, the events
    /// that are one bounded JSON value and fit the bucket.
    fn allowed(&mut self, sent: Vec<String>, now: Instant) -> Vec<MockPayload> {
        let refill = now.saturating_duration_since(self.at).as_secs_f64();
        self.tokens =
            (self.tokens + refill * f64::from(TALK_PER_SECOND)).min(f64::from(TALK_BURST));
        self.at = now;
        let mut allowed = Vec::new();
        for text in sent {
            if self.tokens < 1.0 {
                break;
            }
            if let Ok(payload) = MockPayload::parse(&text) {
                self.tokens -= 1.0;
                allowed.push(payload);
            }
        }
        allowed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_island_sends_a_burst_then_its_rate_and_never_a_bad_payload() {
        let start = Instant::now();
        let mut talk = Talk::new(start);
        let sent = |n: usize| (0..n).map(|i| i.to_string()).collect::<Vec<_>>();
        // A bad payload costs nothing and goes nowhere.
        let mut first = vec!["not json".to_owned(), "x".repeat(5000)];
        first.extend(sent(100));
        let allowed = talk.allowed(first, start);
        assert_eq!(allowed.len(), TALK_BURST as usize);
        assert_eq!(allowed[0].as_str(), "0", "in the order sent");
        // Spent: nothing more goes in the same instant.
        assert!(talk.allowed(sent(5), start).is_empty());
        // A second later, the rate's worth goes.
        let later = start + Duration::from_secs(1);
        assert_eq!(
            talk.allowed(sent(100), later).len(),
            TALK_PER_SECOND as usize
        );
        // A quiet minute fills the bucket to its burst, no more.
        let quiet = later + Duration::from_secs(60);
        assert_eq!(talk.allowed(sent(100), quiet).len(), TALK_BURST as usize);
    }

    #[test]
    fn a_worker_that_panics_says_the_island_stopped() {
        let (updates, mut receiver) = unbounded();
        let worker = std::thread::spawn(move || {
            run_caught(updates, |updates| {
                let _ = updates.unbounded_send(IslandUpdate::Stopped("first".to_owned()));
                panic!("a bug under the island");
            })
        });
        worker.join().expect("the panic stays inside the worker");
        let reasons: Vec<String> = std::iter::from_fn(|| receiver.try_recv().ok())
            .map(|update| match update {
                IslandUpdate::Stopped(reason) => reason,
                IslandUpdate::Frame(_) | IslandUpdate::Said(_) => panic!("only stops expected"),
            })
            .collect();
        assert_eq!(reasons, ["first", FAILED]);
    }
}
