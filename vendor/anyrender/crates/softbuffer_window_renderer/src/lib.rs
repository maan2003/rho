//! An AnyRender WindowRenderer for rendering pixel buffers using the softbuffer crate

#![cfg_attr(docsrs, feature(doc_cfg))]

use anyrender::damage::{PixelRect, RetainedImage};
use anyrender::{
    AntiAliasing, ImageRenderer, PaintScene, PaintTiming, RenderContext, Scene, ShownTiming,
    WindowHandle, WindowRenderer,
};
use debug_timer::debug_timer;
use kurbo::{Affine, Rect};
use softbuffer::{Context, Surface};
use std::collections::VecDeque;
use std::time::Instant;
use std::{num::NonZero, sync::Arc};

/// How many presented frames' damage is kept, for buffers this many frames old
const DAMAGE_HISTORY: usize = 4;

/// Configuration options for the Softbuffer renderer.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SoftbufferRendererOptions {
    /// Background color used to clear the frame.
    pub base_color: peniko::Color,
}

impl Default for SoftbufferRendererOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl SoftbufferRendererOptions {
    pub const fn new() -> Self {
        Self {
            base_color: peniko::Color::WHITE,
        }
    }

    pub const fn base_color(self, base_color: peniko::Color) -> Self {
        Self { base_color, ..self }
    }
}

impl From<anyrender::RendererConfig> for SoftbufferRendererOptions {
    fn from(config: anyrender::RendererConfig) -> Self {
        let mut options = Self::default();
        if let Some(color) = config.base_color {
            options.base_color = color;
        }
        // `composite_alpha_mode` is intentionally ignored: softbuffer does not
        // support transparency, so any requested alpha mode degrades to opaque.
        options
    }
}

// Simple struct to hold the state of the renderer
pub struct ActiveRenderState {
    _context: Context<Arc<dyn WindowHandle>>,
    surface: Surface<Arc<dyn WindowHandle>, Arc<dyn WindowHandle>>,
}

#[allow(clippy::large_enum_variant)]
pub enum RenderState {
    Active(ActiveRenderState),
    Suspended,
}

pub struct SoftbufferWindowRenderer<Renderer: ImageRenderer> {
    // The fields MUST be in this order, so that the surface is dropped before the window
    // Window is cached even when suspended so that it can be reused when the app is resumed after being suspended
    render_state: RenderState,
    window_handle: Option<Arc<dyn WindowHandle>>,
    /// The frame, drawn by the renderer where it changes
    image: RetainedImage<Renderer>,
    /// The damage of each frame presented on the surface, newest first. A buffer `age`
    /// frames old lacks the damage of the newest `age` frames; it is empty when nothing has
    /// been presented on the surface at this size.
    presented: VecDeque<Vec<PixelRect>>,
    config: SoftbufferRendererOptions,
    width: u32,
    height: u32,
    /// What the last render took; `None` when it drew nothing.
    timing: Option<PaintTiming>,
    /// Called right before each frame is presented
    on_present: Option<Box<dyn Fn()>>,
}

impl<Renderer: ImageRenderer> SoftbufferWindowRenderer<Renderer> {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self::with_renderer(Renderer::new(0, 0))
    }

    pub fn with_renderer<R: ImageRenderer>(renderer: R) -> SoftbufferWindowRenderer<R> {
        SoftbufferWindowRenderer {
            render_state: RenderState::Suspended,
            window_handle: None,
            image: RetainedImage::new(renderer),
            presented: VecDeque::new(),
            config: SoftbufferRendererOptions::default(),
            width: 0,
            height: 0,
            timing: None,
            on_present: None,
        }
    }

    pub fn with_options(config: impl Into<SoftbufferRendererOptions>) -> Self {
        Self {
            render_state: RenderState::Suspended,
            window_handle: None,
            image: RetainedImage::new(Renderer::new(0, 0)),
            presented: VecDeque::new(),
            config: config.into(),
            width: 0,
            height: 0,
            timing: None,
            on_present: None,
        }
    }

    pub fn try_with_options<E: std::error::Error>(
        config: impl TryInto<SoftbufferRendererOptions, Error = E>,
    ) -> Result<Self, E> {
        Ok(Self {
            render_state: RenderState::Suspended,
            window_handle: None,
            image: RetainedImage::new(Renderer::new(0, 0)),
            presented: VecDeque::new(),
            config: config.try_into()?,
            width: 0,
            height: 0,
            timing: None,
            on_present: None,
        })
    }

    pub fn with_options_and_renderer<R: ImageRenderer>(
        renderer: R,
        config: impl TryInto<SoftbufferRendererOptions, Error = impl std::error::Error>,
    ) -> SoftbufferWindowRenderer<R> {
        SoftbufferWindowRenderer {
            render_state: RenderState::Suspended,
            window_handle: None,
            image: RetainedImage::new(renderer),
            presented: VecDeque::new(),
            config: config
                .try_into()
                .expect("Invalid Softbuffer renderer configuration"),
            width: 0,
            height: 0,
            timing: None,
            on_present: None,
        }
    }
}

impl<Renderer: ImageRenderer> RenderContext for SoftbufferWindowRenderer<Renderer> {
    fn try_register_custom_resource(
        &mut self,
        resource: Box<dyn std::any::Any>,
    ) -> Result<anyrender::ResourceId, anyrender::RegisterResourceError> {
        self.image
            .renderer_mut()
            .try_register_custom_resource(resource)
    }

    fn unregister_resource(&mut self, resource_id: anyrender::ResourceId) {
        self.image.renderer_mut().unregister_resource(resource_id);
    }
}
impl<Renderer: ImageRenderer> WindowRenderer for SoftbufferWindowRenderer<Renderer> {
    type ScenePainter<'a>
        = Scene
    where
        Self: 'a;

    fn is_active(&self) -> bool {
        matches!(self.render_state, RenderState::Active(_))
    }

    fn resume<F: FnOnce() + 'static>(
        &mut self,
        window_handle: Arc<dyn WindowHandle>,
        width: u32,
        height: u32,
        on_ready: F,
    ) {
        let context = Context::new(window_handle.clone()).unwrap();
        let surface = Surface::new(&context, window_handle.clone()).unwrap();
        self.render_state = RenderState::Active(ActiveRenderState {
            _context: context,
            surface,
        });
        self.window_handle = Some(window_handle);
        self.presented.clear();

        self.set_size(width, height);
        on_ready();
    }

    fn complete_resume(&mut self) -> bool {
        true
    }

    fn suspend(&mut self) {
        self.render_state = RenderState::Suspended;
    }

    fn set_size(&mut self, physical_width: u32, physical_height: u32) {
        if (self.width, self.height) != (physical_width, physical_height) {
            self.presented.clear();
        }
        self.width = physical_width;
        self.height = physical_height;
        if let RenderState::Active(state) = &mut self.render_state {
            state
                .surface
                .resize(
                    NonZero::new(physical_width.max(1)).unwrap(),
                    NonZero::new(physical_height.max(1)).unwrap(),
                )
                .unwrap();
        };
    }

    fn render<F: FnOnce(&mut Scene)>(&mut self, draw_fn: F) {
        self.timing = None;
        let RenderState::Active(state) = &mut self.render_state else {
            return;
        };

        debug_timer!(timer, feature = "log_frame_times");

        let started = Instant::now();
        let (width, height) = (self.width, self.height);
        let mut scene = Scene::new();
        scene.fill(
            peniko::Fill::NonZero,
            Affine::IDENTITY,
            self.config.base_color,
            None,
            &Rect::new(0.0, 0.0, f64::from(width), f64::from(height)),
            AntiAliasing::Enabled,
        );
        draw_fn(&mut scene);
        timer.record_time("record");
        let recorded = Instant::now();

        let damage = self.image.update(scene, width, height);
        timer.record_time("render");
        let rasterized = Instant::now();
        let mut timing = PaintTiming {
            record: recorded - started,
            raster: rasterized - recorded,
            shown: None,
        };
        // A surface with nothing presented at this size is drawn whole; another already shows
        // the frame where it has no damage
        let damage = match (self.presented.is_empty(), damage.is_empty()) {
            (true, _) => vec![PixelRect::frame(width, height)],
            (false, true) => {
                self.timing = Some(timing);
                return;
            }
            (false, false) => damage,
        };

        let Ok(mut surface_buffer) = state.surface.buffer_mut() else {
            return;
        };
        timer.record_time("buffer_mut");
        let buffered = Instant::now();

        // The buffer is brought up to date where it is older than this frame: everywhere if it
        // is new or older than the damage kept
        self.presented.push_front(damage);
        self.presented.truncate(DAMAGE_HISTORY);
        let stale = stale(&self.presented, surface_buffer.age(), width, height);
        let pixels = self.image.pixels();
        let out = surface_buffer.as_mut();
        assert_eq!(pixels.len(), out.len() * 4);
        for rect in &stale {
            let row = width as usize;
            for y in rect.y0 as usize..rect.y1 as usize {
                let span = y * row + rect.x0 as usize..y * row + rect.x1 as usize;
                let (src, _) = pixels[span.start * 4..span.end * 4].as_chunks::<4>();
                for (&src, dest) in src.iter().zip(&mut out[span]) {
                    *dest = rgba_to_xrgb(src);
                }
            }
        }
        timer.record_time("swizel");
        let copied = Instant::now();

        if let Some(notify) = &self.on_present {
            notify();
        }
        surface_buffer
            .present_with_damage(
                &self.presented[0]
                    .iter()
                    .map(to_softbuffer)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        timer.record_time("present");
        timer.print_times("softbuffer: ");
        timing.shown = Some(ShownTiming {
            buffer: buffered - rasterized,
            copy: copied - buffered,
            present: copied.elapsed(),
            damage_rects: self.presented[0].len() as u32,
            damage_pixels: self.presented[0]
                .iter()
                .map(|rect| u64::from(rect.width()) * u64::from(rect.height()))
                .sum(),
        });
        self.timing = Some(timing);
    }

    fn paint_timing(&self) -> Option<PaintTiming> {
        self.timing
    }

    fn on_present(&mut self, notify: Box<dyn Fn()>) {
        self.on_present = Some(notify);
    }
}

/// Where a buffer `age` frames old differs from the newest frame in `presented`, the damage of
/// presented frames, newest first. A buffer of age 0 is new, and one older than the damage kept
/// may differ anywhere.
fn stale(presented: &VecDeque<Vec<PixelRect>>, age: u8, width: u32, height: u32) -> Vec<PixelRect> {
    let age = usize::from(age);
    if age == 0 || age > presented.len() {
        return vec![PixelRect::frame(width, height)];
    }
    presented.iter().take(age).flatten().copied().collect()
}

/// A damage rect as softbuffer takes it, which is never empty
fn to_softbuffer(rect: &PixelRect) -> softbuffer::Rect {
    softbuffer::Rect {
        x: rect.x0,
        y: rect.y0,
        width: NonZero::new(rect.width()).unwrap(),
        height: NonZero::new(rect.height()).unwrap(),
    }
}

/// One pixel of Vello's RGBA8 as softbuffer's `0RGB` word. Done as one
/// little-endian word rather than four bytes, which compilers vectorize: a
/// frame is millions of pixels, and the byte form took several ms of each.
#[inline]
fn rgba_to_xrgb(rgba: [u8; 4]) -> u32 {
    let word = u32::from_le_bytes(rgba);
    ((word & 0xff) << 16) | (word & 0xff00) | ((word >> 16) & 0xff)
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use anyrender::damage::PixelRect;

    use super::{rgba_to_xrgb, stale};

    #[test]
    fn a_buffer_is_brought_up_to_date_where_the_frames_since_it_was_shown_drew() {
        let rect = |x0| PixelRect {
            x0,
            y0: 0,
            x1: x0 + 1,
            y1: 1,
        };
        // Newest first
        let presented = VecDeque::from([vec![rect(1)], vec![rect(2), rect(3)], vec![rect(4)]]);
        let frame = vec![PixelRect::frame(10, 10)];
        assert_eq!(stale(&presented, 0, 10, 10), frame);
        assert_eq!(stale(&presented, 1, 10, 10), [rect(1)]);
        assert_eq!(stale(&presented, 2, 10, 10), [rect(1), rect(2), rect(3)]);
        assert_eq!(
            stale(&presented, 3, 10, 10),
            [rect(1), rect(2), rect(3), rect(4)]
        );
        assert_eq!(stale(&presented, 4, 10, 10), frame);
    }

    #[test]
    fn a_pixel_keeps_its_channels_and_drops_alpha() {
        assert_eq!(rgba_to_xrgb([0x12, 0x34, 0x56, 0x78]), 0x0012_3456);
        assert_eq!(rgba_to_xrgb([0xff, 0, 0, 0xff]), 0x00ff_0000);
        assert_eq!(rgba_to_xrgb([0, 0, 0xff, 0]), 0x0000_00ff);
    }
}
