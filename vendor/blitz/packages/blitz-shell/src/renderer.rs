//! What a [`View`](crate::View) draws with.
//!
//! anyrender's [`WindowRenderer`] names one painter type, so a renderer that
//! picks its backend once the window exists (a GPU one that falls back to
//! the CPU when the window's surface cannot be presented to) cannot be one.
//! The view asks for [`ShellRenderer`] instead and hands each frame over as
//! a [`ScenePaint`], which paints into whichever scene it is given. Every
//! [`WindowRenderer`] is a [`ShellRenderer`].

use std::sync::Arc;

use anyrender::{PaintScene, PaintTiming, RenderContext, WindowHandle, WindowRenderer};

/// A frame's painting, into any scene.
pub trait ScenePaint {
    fn paint<S: PaintScene>(self, scene: &mut S);
}

/// The renderer a [`View`](crate::View) draws with. The methods are
/// [`WindowRenderer`]'s, but for `render`, which is [`ShellRenderer::paint`].
pub trait ShellRenderer: RenderContext {
    fn resume<F: FnOnce() + 'static>(
        &mut self,
        window: Arc<dyn WindowHandle>,
        width: u32,
        height: u32,
        on_ready: F,
    );
    fn complete_resume(&mut self) -> bool;
    fn suspend(&mut self);
    fn is_active(&self) -> bool;
    fn is_pending(&self) -> bool;
    fn set_size(&mut self, width: u32, height: u32);
    fn paint(&mut self, paint: impl ScenePaint);
    fn paint_timing(&self) -> Option<PaintTiming>;
    fn on_present(&mut self, notify: Box<dyn Fn()>);
}

impl<R: WindowRenderer> ShellRenderer for R {
    fn resume<F: FnOnce() + 'static>(
        &mut self,
        window: Arc<dyn WindowHandle>,
        width: u32,
        height: u32,
        on_ready: F,
    ) {
        WindowRenderer::resume(self, window, width, height, on_ready)
    }

    fn complete_resume(&mut self) -> bool {
        WindowRenderer::complete_resume(self)
    }

    fn suspend(&mut self) {
        WindowRenderer::suspend(self)
    }

    fn is_active(&self) -> bool {
        WindowRenderer::is_active(self)
    }

    fn is_pending(&self) -> bool {
        WindowRenderer::is_pending(self)
    }

    fn set_size(&mut self, width: u32, height: u32) {
        WindowRenderer::set_size(self, width, height)
    }

    fn paint(&mut self, paint: impl ScenePaint) {
        self.render(|scene| paint.paint(scene))
    }

    fn paint_timing(&self) -> Option<PaintTiming> {
        WindowRenderer::paint_timing(self)
    }

    fn on_present(&mut self, notify: Box<dyn Fn()>) {
        WindowRenderer::on_present(self, notify)
    }
}
