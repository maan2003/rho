//! The browser without a UI toolkit: one Chrome, launched when a page is
//! first wanted and again if it died, and the one window it draws into,
//! handed from page to page as screens show them (`crate::handoff`).
//!
//! Whoever owns a [`Browser`] runs its [`Work`]: the browser's events, the
//! focus requests that block on the extension, and the watch that
//! re-drives a stalled handoff. Each answers back into the browser on the
//! owner's thread, so the browser itself is plain state.
//!
//! The pages draw in software: Chrome runs without its GPU and hands over
//! shared-memory frames, which the owner paints as images.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result};
use rho_browser_wayland::{
    BrowserCursor, BrowserEvent, BrowserEventReceiver, BrowserRenderConfig, BrowserSession,
    BufferImport, Composed, PointerAxisFrame, SceneNode,
};

use crate::bookmarks::BookmarkId;
use crate::handoff::{
    CloseTransition, HandoffPhase, InputReplayState, PageHandoff, close_transition,
    complete_frame_handoff, frame_is_eligible, input_replay_state, matching_handoff,
    record_handoff_event,
};
use crate::runtime::{BrowserRuntime, BrowserWindow};
use crate::{PageId, PageRecord};

/// How long a handoff may wait on the extension or Chrome before it is
/// driven again from the start, and how many times.
pub const HANDOFF_PATIENCE: Duration = Duration::from_secs(2);
pub const HANDOFF_ATTEMPTS: u32 = 5;

/// A future that blocks on the extension: run it off the window's thread.
pub type Blocking<T> = Pin<Box<dyn Future<Output = Result<T>> + Send>>;

/// What the owner of a [`Browser`] runs for it.
pub enum Work {
    /// A browser was launched: hand each of its events to
    /// [`Browser::heard`] with this `run`, until they end.
    Hear {
        run: u64,
        events: BrowserEventReceiver,
    },
    /// Ask the extension to bring a tab to the window, then answer
    /// [`Browser::focused`] with `done`.
    Focus {
        request: Blocking<()>,
        done: Focused,
    },
    /// A handoff started: every [`HANDOFF_PATIENCE`], up to
    /// [`HANDOFF_ATTEMPTS`] times, ask [`Browser::stalled`] until it says
    /// the handoff is over.
    Watch { run: u64, generation: u64 },
}

/// Which focus request finished, for [`Browser::focused`].
#[derive(Clone, Copy, Debug)]
pub struct Focused {
    run: u64,
    target: PageId,
    generation: u64,
    input_generation: u64,
}

/// One frame of Chrome's, as it arrived: straight-alpha BGRA.
#[derive(Clone, Debug)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub bgra: Arc<Vec<u8>>,
}

pub struct Browser {
    state_dir: PathBuf,
    socket_path: PathBuf,
    work: async_channel::Sender<Work>,
    running: Option<Running>,
    /// Counts launches, so the events and answers of a browser that died
    /// are not taken for its successor's.
    runs: u64,
}

struct Running {
    run: u64,
    runtime: Arc<BrowserRuntime>,
    session: Option<BrowserSession<BrowserWindow>>,
    terminal: bool,
    buffers: HashMap<u64, Pixels>,
    scene: Vec<SceneNode>,
    scene_id: Option<u64>,
    painted_scene_id: Option<u64>,
    invalidated_through: u64,
    presented_barrier: u64,
    status: Option<String>,
    sent_size: (u32, u32, u32),
    cursor: BrowserCursor,
    handoff: Option<PageHandoff>,
    active_focus: Option<PageId>,
    next_handoff_generation: u64,
    next_frame_barrier: u64,
    next_input_freeze: u64,
    input_freeze: Option<u64>,
    /// The page whose screen holds the window: the one screen that paints
    /// Chrome's frames and tells Chrome they were shown.
    owner: Option<PageId>,
    /// The newest scene the owner was asked to paint.
    scheduled_scene: Option<u64>,
    /// The text Chrome's clipboard holds, as last copied in Chrome or
    /// offered to it: a paste of the same text keeps Chrome's own copy,
    /// which may say more than its text.
    clipboard: Option<Arc<str>>,
}

impl Browser {
    /// A browser keeping its state under `state_dir`, its extension talking
    /// to it over `socket_path`. Nothing launches yet. The receiver is the
    /// work to run for it.
    pub fn new(state_dir: PathBuf, socket_path: PathBuf) -> (Self, async_channel::Receiver<Work>) {
        let (work, to_run) = async_channel::unbounded();
        let browser = Self {
            state_dir,
            socket_path,
            work,
            running: None,
            runs: 0,
        };
        (browser, to_run)
    }

    /// The running browser, launching one when none runs or the last died.
    fn running(&mut self) -> Result<&mut Running> {
        if let Some(running) = &self.running
            && running.runtime.chrome_exited()
        {
            tracing::warn!("browser process died without a compositor event; relaunching");
            running.runtime.shutdown_background();
            self.running = None;
        }
        if self.running.is_none() {
            let (runtime, session) = BrowserRuntime::launch(
                &self.state_dir,
                &self.socket_path,
                BrowserRenderConfig::SoftwareShm,
            )?;
            self.runs += 1;
            let run = self.runs;
            let _ = self.work.try_send(Work::Hear {
                run,
                events: session.events(),
            });
            self.running = Some(Running::new(run, Arc::new(runtime), session));
        }
        Ok(self.running.as_mut().expect("launched above"))
    }

    fn current(&mut self, run: u64) -> Option<&mut Running> {
        self.running.as_mut().filter(|running| running.run == run)
    }

    /// Opens a new tab at `url`, launching the browser when none runs; the
    /// job blocks until the extension says the page's id. A tab `bookmark`
    /// opens remembers it.
    pub fn create_page(
        &mut self,
        url: String,
        bookmark: Option<BookmarkId>,
    ) -> Result<impl FnOnce() -> Result<PageRecord> + Send + 'static> {
        let runtime = self.running()?.runtime.clone();
        Ok(move || runtime.create_page(&url, bookmark))
    }

    /// Closes `page`'s tab; `None` when no browser runs, so there is no tab.
    pub fn close_page(&mut self, page: PageId) -> Option<Blocking<()>> {
        let running = self.running.as_mut()?;
        let runtime = running.runtime.clone();
        let barrier = running.prepare_close(page);
        Some(Box::pin(async move {
            if let Some(barrier) = barrier? {
                barrier.await?;
            }
            runtime.close_page(page)
        }))
    }

    /// A screen shows `page`: it takes the window, launching the browser
    /// when none runs.
    pub fn show(&mut self, page: PageId) -> Result<()> {
        let work = self.work.clone();
        let running = self.running()?;
        if !running.owns_page(page) {
            running.claim(page, &work);
        }
        Ok(())
    }

    /// The screen of `page` went: no screen paints the window for it.
    pub fn hide(&mut self, page: PageId) {
        if let Some(running) = &mut self.running
            && running.owner == Some(page)
        {
            running.owner = None;
            running.painted_scene_id = None;
        }
    }

    /// Input reached `page` while it does not present: it takes the window
    /// again. The handoff's generation is what input waits for.
    pub fn claim_for_input(&mut self, page: PageId) -> Option<u64> {
        let work = self.work.clone();
        let running = self.running.as_mut()?;
        if !running.owns_page(page) {
            running.claim(page, &work);
        }
        running
            .handoff
            .filter(|handoff| running.owner == Some(page) && handoff.target == page)
            .map(|handoff| handoff.generation)
    }

    /// Whether input queued for `generation` replays now, waits, or goes.
    pub fn replay(&self, page: PageId, generation: u64) -> InputReplayState {
        let Some(running) = &self.running else {
            return InputReplayState::Cancel;
        };
        input_replay_state(
            generation,
            page,
            page,
            running.owner,
            running.handoff,
            running.painted_scene_id,
        )
    }

    /// Whether `page` holds the window and Chrome shows its tab.
    pub fn presents(&self, page: PageId) -> bool {
        self.running
            .as_ref()
            .is_some_and(|running| running.presents(page))
    }

    /// An event from the browser launched as `run`. Answers whether the
    /// browser's events have ended.
    pub fn heard(&mut self, run: u64, event: BrowserEvent) -> bool {
        let Some(running) = self.current(run) else {
            return true;
        };
        running.heard(event)
    }

    /// The extension answered a focus request.
    pub fn focused(&mut self, done: Focused, result: Result<()>) {
        let work = self.work.clone();
        if let Some(running) = self.current(done.run) {
            running.focused(done, result, &work);
        }
    }

    /// Asked every [`HANDOFF_PATIENCE`]: answers whether the handoff of
    /// `generation` is over; one stalled is driven again from the start.
    pub fn stalled(&mut self, run: u64, generation: u64, attempt: u32) -> bool {
        let work = self.work.clone();
        let Some(running) = self.current(run) else {
            return true;
        };
        running.stalled(generation, attempt, &work)
    }

    /// What `page`'s screen paints at `size` logical pixels and `scale`:
    /// Chrome's surfaces bottom to top, none unless it holds the window.
    /// The screen that holds the window also sizes it, and Chrome hears
    /// that the newest scene was shown.
    pub fn paint(
        &mut self,
        page: PageId,
        size: (u32, u32),
        scale: f32,
    ) -> Vec<(SceneNode, Pixels)> {
        let Some(running) = &mut self.running else {
            return Vec::new();
        };
        running.paint(page, size, scale)
    }

    /// The line over `page` that says why it shows nothing yet, or what
    /// went wrong.
    pub fn status(&self, page: PageId) -> Option<String> {
        self.running.as_ref()?.status(page)
    }

    /// The pointer Chrome shows over `page`.
    pub fn cursor(&self, page: PageId) -> BrowserCursor {
        self.presenting(page)
            .map_or(BrowserCursor::Arrow, |running| running.cursor)
    }

    pub fn pointer_motion(&self, page: PageId, x: f64, y: f64) {
        if let Some(running) = self.presenting(page)
            && let (Some(session), Some(scene_id)) = (&running.session, running.painted_scene_id)
        {
            session.pointer_motion(scene_id, x, y);
        }
    }

    pub fn pointer_leave(&self, page: PageId) {
        if let Some(session) = self
            .presenting(page)
            .and_then(|running| running.session.as_ref())
        {
            session.pointer_leave();
        }
    }

    /// Answers whether Chrome heard it.
    pub fn pointer_button(&self, page: PageId, button: u32, pressed: bool) -> bool {
        let Some(running) = self.presenting(page) else {
            return false;
        };
        if pressed && running.painted_scene_id.is_none() {
            return false;
        }
        let Some(session) = &running.session else {
            return false;
        };
        session.pointer_button(button, pressed);
        true
    }

    pub fn pointer_axis(&self, page: PageId, frame: PointerAxisFrame) {
        let Some(running) = self.presenting(page) else {
            return;
        };
        if running.painted_scene_id.is_none() && frame.stop == (false, false) {
            return;
        }
        if let Some(session) = &running.session {
            session.pointer_axis(frame);
        }
    }

    /// The evdev `keycode`; answers whether Chrome heard it.
    pub fn key(&self, page: PageId, keycode: u32, pressed: bool) -> bool {
        let Some(running) = self.presenting(page) else {
            return false;
        };
        if pressed && running.painted_scene_id.is_none() {
            return false;
        }
        let Some(session) = &running.session else {
            return false;
        };
        session.key(keycode, pressed);
        true
    }

    /// Just before a paste chord reaches `page`: `text`, the window's
    /// clipboard, becomes what Chrome pastes, unless Chrome holds it.
    pub fn offer_clipboard(&mut self, page: PageId, text: &str) {
        let Some(running) = self
            .running
            .as_mut()
            .filter(|running| running.presents(page))
        else {
            return;
        };
        if running.clipboard.as_deref() == Some(text) {
            return;
        }
        let Some(session) = &running.session else {
            return;
        };
        let text: Arc<str> = text.into();
        session.offer_clipboard(text.clone());
        running.clipboard = Some(text);
    }

    /// What the window's input method composed, for the text field the
    /// page has the focus in.
    pub fn compose(&self, page: PageId, composed: Composed) {
        if let Some(session) = self
            .presenting(page)
            .and_then(|running| running.session.as_ref())
        {
            session.compose(composed);
        }
    }

    fn presenting(&self, page: PageId) -> Option<&Running> {
        self.running
            .as_ref()
            .filter(|running| running.presents(page))
    }
}

impl Running {
    fn new(run: u64, runtime: Arc<BrowserRuntime>, session: BrowserSession<BrowserWindow>) -> Self {
        Self {
            run,
            runtime,
            session: Some(session),
            terminal: false,
            buffers: HashMap::new(),
            scene: Vec::new(),
            scene_id: None,
            painted_scene_id: None,
            invalidated_through: 0,
            presented_barrier: 0,
            status: Some("waiting for Chrome".into()),
            sent_size: (1280, 720, 1.0_f32.to_bits()),
            cursor: BrowserCursor::Arrow,
            handoff: None,
            active_focus: None,
            next_handoff_generation: 1,
            next_frame_barrier: 1,
            next_input_freeze: 1,
            input_freeze: None,
            owner: None,
            scheduled_scene: None,
            clipboard: None,
        }
    }

    fn live(&self) -> bool {
        !self.terminal && self.session.is_some()
    }

    fn owns_page(&self, page: PageId) -> bool {
        self.owner == Some(page) && self.handoff.is_some_and(|handoff| handoff.target == page)
    }

    fn presents(&self, page: PageId) -> bool {
        self.owns_page(page)
            && self
                .handoff
                .is_some_and(|handoff| handoff.phase == HandoffPhase::Ready)
    }

    fn awaiting_barrier(&self) -> Option<u64> {
        match self.handoff?.phase {
            HandoffPhase::AwaitingFrame { barrier } => Some(barrier),
            _ => None,
        }
    }

    /// `page` takes the window. A fresh claim refocuses Chrome even if the
    /// last confirmed handoff named this page: the user can switch tabs in
    /// Chrome itself.
    fn claim(&mut self, page: PageId, work: &async_channel::Sender<Work>) {
        if !self.live() {
            return;
        }
        self.request_handoff(page);
        self.painted_scene_id = None;
        self.status = Some("switching browser page".into());
        self.owner = Some(page);
        self.start_focus(work);
        if let Some(handoff) = self.handoff {
            let _ = work.try_send(Work::Watch {
                run: self.run,
                generation: handoff.generation,
            });
        }
    }

    fn request_handoff(&mut self, target: PageId) {
        let generation = self.next_handoff_generation;
        self.next_handoff_generation = self.next_handoff_generation.wrapping_add(1).max(1);
        self.handoff = Some(PageHandoff {
            generation,
            target,
            phase: HandoffPhase::Requested,
            input_generation: None,
        });
        record_handoff_event(generation, "requested", 0);
    }

    fn start_focus(&mut self, work: &async_channel::Sender<Work>) {
        if !self.live() || self.active_focus.is_some() {
            return;
        }
        let Some(mut handoff) = self.handoff else {
            return;
        };
        if handoff.phase != HandoffPhase::Requested {
            return;
        }
        let (input_generation, input_barrier) = match self.input_barrier() {
            Ok(transition) => transition,
            Err(error) => {
                self.status = Some(format!("browser: {error:#}"));
                self.handoff = None;
                return;
            }
        };
        let target = handoff.target;
        handoff.input_generation = Some(input_generation);
        handoff.phase = HandoffPhase::Focusing;
        self.handoff = Some(handoff);
        self.active_focus = Some(target);
        record_handoff_event(handoff.generation, "focusing", 0);
        let runtime = self.runtime.clone();
        let _ = work.try_send(Work::Focus {
            request: Box::pin(async move {
                input_barrier.await?;
                runtime.focus_page(target)
            }),
            done: Focused {
                run: self.run,
                target,
                generation: handoff.generation,
                input_generation,
            },
        });
    }

    fn focused(&mut self, done: Focused, result: Result<()>, work: &async_channel::Sender<Work>) {
        self.active_focus = None;
        if !self.live() {
            return;
        }
        let current = matching_handoff(self.handoff, done.generation);
        match result {
            Ok(()) => match current {
                Some(handoff) => {
                    record_handoff_event(done.generation, "focus-ok", 0);
                    self.begin_frame_barrier(handoff);
                }
                None => {
                    record_handoff_event(done.generation, "focus-orphaned", 0);
                    self.unfreeze_input(done.input_generation);
                }
            },
            Err(error) => {
                record_handoff_event(done.generation, "focus-error", 0);
                tracing::warn!(page = %done.target, error = format!("{error:#}"), "the extension did not focus a page");
                self.unfreeze_input(done.input_generation);
                if let Some(handoff) = current {
                    self.status = Some(format!("browser: {error:#}"));
                    self.handoff = Some(PageHandoff {
                        phase: HandoffPhase::Failed,
                        ..handoff
                    });
                }
            }
        }
        self.start_focus(work);
    }

    fn stalled(
        &mut self,
        generation: u64,
        attempt: u32,
        work: &async_channel::Sender<Work>,
    ) -> bool {
        let Some(handoff) = self
            .handoff
            .filter(|handoff| handoff.generation == generation)
        else {
            return true;
        };
        if matches!(handoff.phase, HandoffPhase::Ready | HandoffPhase::Failed) || !self.live() {
            return true;
        }
        if self.active_focus.is_some() {
            return false;
        }
        tracing::warn!(generation, attempt, phase = ?handoff.phase, "browser handoff stalled; re-driving focus and barrier");
        record_handoff_event(generation, "re-drive", u64::from(attempt));
        self.handoff = Some(PageHandoff {
            phase: HandoffPhase::Requested,
            input_generation: None,
            ..handoff
        });
        self.start_focus(work);
        false
    }

    fn input_barrier(
        &mut self,
    ) -> Result<(
        u64,
        impl Future<Output = Result<()>> + Send + 'static + use<>,
    )> {
        let generation = self.next_input_freeze;
        self.next_input_freeze = self.next_input_freeze.wrapping_add(1).max(1);
        let barrier = self
            .session
            .as_ref()
            .context("browser compositor session is unavailable")?
            .input_barrier(generation)?;
        self.input_freeze = Some(generation);
        Ok((generation, barrier))
    }

    fn unfreeze_input(&mut self, generation: u64) {
        if self.input_freeze != Some(generation) {
            return;
        }
        if let Some(session) = &self.session {
            session.unfreeze_input(generation);
        }
        self.input_freeze = None;
    }

    /// Chrome's window, about to close `page`'s tab: input freezes while
    /// the tab shown changes under it.
    fn prepare_close(
        &mut self,
        page: PageId,
    ) -> Result<Option<impl Future<Output = Result<()>> + Send + 'static + use<>>> {
        match close_transition(self.handoff, page) {
            CloseTransition::Inactive => return Ok(None),
            CloseTransition::CancelRequested => {
                self.owner = None;
                self.painted_scene_id = None;
                self.handoff = None;
                return Ok(None);
            }
            CloseTransition::FreezeActive => {}
        }
        self.owner = None;
        self.painted_scene_id = None;
        self.handoff = None;
        let (_, barrier) = self.input_barrier()?;
        Ok(Some(barrier))
    }

    fn begin_frame_barrier(&mut self, handoff: PageHandoff) {
        let barrier = self.next_frame_barrier;
        self.next_frame_barrier = self.next_frame_barrier.wrapping_add(1).max(1);
        let (width, height, scale) = self.sent_size;
        let probe_width = if width == u32::MAX {
            width - 1
        } else {
            width + 1
        };
        self.sent_size = (probe_width, height, scale);
        let Some(session) = &self.session else {
            return;
        };
        session.frame_barrier(barrier, probe_width, height, f32::from_bits(scale));
        record_handoff_event(handoff.generation, "barrier-sent", barrier);
        if self
            .handoff
            .is_some_and(|current| current.generation == handoff.generation)
        {
            self.handoff = Some(PageHandoff {
                phase: HandoffPhase::AwaitingFrame { barrier },
                ..handoff
            });
        }
    }

    fn resize(&mut self, width: u32, height: u32, scale: f32) {
        let scale = (scale * 120.0).round() / 120.0;
        let requested = (width, height, scale.to_bits());
        if std::mem::replace(&mut self.sent_size, requested) != requested
            && let Some(session) = &self.session
        {
            record_handoff_event(0, "resize", u64::from(width) << 32 | u64::from(height));
            session.resize(width, height, scale);
        }
    }

    /// Answers whether the browser's events have ended.
    fn heard(&mut self, event: BrowserEvent) -> bool {
        match event {
            BrowserEvent::Scene(scene) => {
                self.scene(scene);
                false
            }
            BrowserEvent::FrameRetired(buffer_id) => {
                let was_visible = self.scene.iter().any(|node| node.buffer_id == buffer_id);
                self.buffers.remove(&buffer_id);
                if was_visible {
                    if let Some(scene_id) = self.scene_id {
                        self.invalidated_through = self.invalidated_through.max(scene_id);
                    }
                    self.scene.clear();
                    self.scene_id = None;
                    self.painted_scene_id = None;
                    self.status = Some("Chrome surface import was retired".into());
                }
                false
            }
            BrowserEvent::Cursor(cursor) => {
                self.cursor = cursor;
                false
            }
            // The window's clipboard takes it too, where the events are
            // heard.
            BrowserEvent::Copied(text) => {
                self.clipboard = Some(text);
                false
            }
            BrowserEvent::ToplevelReady => {
                self.status = Some("Chrome is starting".into());
                false
            }
            BrowserEvent::Closed => {
                self.terminal("browser closed".into());
                true
            }
            BrowserEvent::Failed(error) => {
                tracing::error!(%error, "browser compositor reported a terminal failure");
                self.terminal(format!("browser failed: {error}"));
                true
            }
        }
    }

    fn scene(&mut self, mut scene: rho_browser_wayland::SceneUpdate) {
        if self.session.is_none() {
            return;
        }
        let awaiting_barrier = self.awaiting_barrier();
        // Imports are leases independent of whether this scene is eligible
        // for the current handoff: a later scene may still use them.
        let mut import_failed = false;
        for import in scene.imports.drain(..) {
            match import {
                BufferImport::Shm(frame) => {
                    let expected = frame.width as usize * frame.height as usize * 4;
                    if frame.pixels.len() != expected {
                        self.status = Some("invalid Chrome SHM surface".into());
                        import_failed = true;
                        continue;
                    }
                    self.buffers.insert(
                        frame.id,
                        Pixels {
                            width: frame.width,
                            height: frame.height,
                            bgra: Arc::new(frame.pixels),
                        },
                    );
                }
                // Launched to draw in software, Chrome never sends one.
                BufferImport::DmaBuf(_) => {
                    self.status = Some("Chrome sent a GPU surface this window cannot draw".into());
                    import_failed = true;
                }
            }
        }
        let missing_buffer = scene
            .attached
            .iter()
            .any(|buffer_id| !self.buffers.contains_key(buffer_id));
        if import_failed || missing_buffer {
            if missing_buffer && !import_failed {
                self.status = Some("Chrome scene referenced a missing buffer".into());
            }
            let mut retained: HashSet<u64> = scene.attached.iter().copied().collect();
            retained.extend(self.scene.iter().map(|node| node.buffer_id));
            self.buffers
                .retain(|buffer_id, _| retained.contains(buffer_id));
            return;
        }
        let referenced: HashSet<u64> = scene.attached.iter().copied().collect();
        self.buffers
            .retain(|buffer_id, _| referenced.contains(buffer_id));
        if frame_is_eligible(self.handoff, scene.barrier) {
            let input_generation = self.handoff.and_then(|handoff| handoff.input_generation);
            complete_frame_handoff(&mut self.handoff, scene.barrier);
            if awaiting_barrier.is_some()
                && self
                    .handoff
                    .is_some_and(|handoff| handoff.phase == HandoffPhase::Ready)
                && let Some(generation) = input_generation
            {
                self.unfreeze_input(generation);
            }
            self.status = None;
        }
        self.presented_barrier = scene.barrier;
        self.scene_id = Some(scene.id);
        self.scene = scene.nodes;
        // No screen paints this scene, so it is acknowledged here; otherwise
        // Chrome's frame callbacks would starve while no page is shown.
        if self.owner.is_none()
            && let Some(session) = &self.session
        {
            (session.presentation_callback(scene.id, scene.barrier))();
        }
    }

    fn terminal(&mut self, status: String) {
        if self.terminal {
            return;
        }
        self.terminal = true;
        self.session = None;
        self.handoff = None;
        self.active_focus = None;
        self.scene.clear();
        self.scene_id = None;
        self.painted_scene_id = None;
        self.presented_barrier = 0;
        self.buffers.clear();
        self.status = Some(status);
        // The runtime reads as exited from here, so the next page wanted
        // launches a fresh one.
        self.runtime.shutdown_background();
    }

    fn status(&self, page: PageId) -> Option<String> {
        let failed = self
            .handoff
            .is_some_and(|handoff| handoff.phase == HandoffPhase::Failed);
        if !self.live() || self.presents(page) || failed {
            self.status.clone()
        } else if self.owner == Some(page) {
            Some("switching browser page".to_owned())
        } else {
            Some("browser is active in another pane".to_owned())
        }
    }

    fn paint(&mut self, page: PageId, size: (u32, u32), scale: f32) -> Vec<(SceneNode, Pixels)> {
        if self.owner != Some(page) {
            return Vec::new();
        }
        self.resize(size.0.max(1), size.1.max(1), scale);
        // Painted from here, so input lands on what the user sees.
        self.painted_scene_id = self.presents(page).then_some(self.scene_id).flatten();
        if self.scheduled_scene != self.scene_id
            && let (Some(scene_id), Some(session)) = (self.scene_id, &self.session)
        {
            self.scheduled_scene = Some(scene_id);
            if scene_id > self.invalidated_through {
                (session.presentation_callback(scene_id, self.presented_barrier))();
            }
        }
        self.scene
            .iter()
            .filter_map(|node| Some((node.clone(), self.buffers.get(&node.buffer_id)?.clone())))
            .collect()
    }
}
