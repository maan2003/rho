//! What the shell's work on a window took, for an embedder that keeps a
//! record of it, such as a performance report. Nothing is measured until
//! an embedder [`observe`]s.

use std::sync::OnceLock;

pub use anyrender::{PaintTiming, ShownTiming};
pub use blitz_dom::ResolveTiming;
use web_time::Instant;

/// One frame: from what asked for it, through resolving the document
/// (styles, layout) to painting it.
#[derive(Clone, Copy, Debug)]
pub struct FrameTiming {
    /// When the first event or document change since the previous frame
    /// that asked for a frame began; `None` for a frame the windowing
    /// system asked for alone (an expose, a resize) and for an
    /// animation's next frame.
    pub requested: Option<Instant>,
    pub start: Instant,
    pub resolved: Instant,
    /// What resolving took by stage, between `start` and `resolved`.
    pub resolve: ResolveTiming,
    /// When painting returned: the scene is built and handed to the
    /// renderer, which for a GPU is submitted, not yet on screen.
    pub end: Instant,
    /// Whether it was painted: a hidden window, or a document waiting on a
    /// stylesheet or font, only resolves.
    pub painted: bool,
    /// What painting took by stage, between `resolved` and `end`, from a
    /// renderer that measures it.
    pub paint: Option<PaintTiming>,
}

/// Work the shell does on its thread between frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkKind {
    /// A window event: input, focus, a resize. The document's handlers run
    /// in it.
    Event,
    /// Polling the document, which runs what woke it (for Dioxus, the
    /// components it marked dirty and the tasks that woke).
    Poll,
}

#[derive(Clone, Copy, Debug)]
pub struct WorkTiming {
    pub kind: WorkKind,
    pub start: Instant,
    pub end: Instant,
}

/// Is told what each frame and each piece of work took, on the thread
/// that did it, as soon as it is done; it should only record.
pub trait Observer: Send + Sync + 'static {
    fn frame(&self, frame: &FrameTiming);
    fn work(&self, work: &WorkTiming);
}

static OBSERVER: OnceLock<Box<dyn Observer>> = OnceLock::new();

/// Starts measuring, for the rest of the process. There is one observer;
/// `false` when there already was one, which keeps observing.
pub fn observe(observer: impl Observer) -> bool {
    OBSERVER.set(Box::new(observer)).is_ok()
}

pub(crate) fn observer() -> Option<&'static dyn Observer> {
    OBSERVER.get().map(|observer| &**observer)
}
